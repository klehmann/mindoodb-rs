//! The same server for whoever connects directly instead of over HTTP (reference:
//! `IrohServerRpc.ts`, `IrohServerEndpoint.ts`). Each call becomes a request to the
//! router, so all rules and limits apply as they do there.
use crate::http::{self, Server};
use anyhow::{Context, Result};
use axum::body::{to_bytes, Body};
use axum::http::Request;
use mindoodb_core::rpc::{self, feed_event, Feed, Handler, Listening, Refused, Reply};
use std::sync::mpsc::sync_channel;
use std::sync::Arc;
use tokio::runtime::Handle;
use tokio_stream::StreamExt;
use tower::ServiceExt;

/// Changes that wait for a slow listener. With more it has to connect again.
const WAITING: usize = 256;

/// Who makes a request that did not come over HTTP: the id of the endpoint. Limits count
/// under it, as they do under an address.
#[derive(Clone)]
pub(crate) struct Endpoint(pub String);

/// Answers calls with the router. `rt` is where the server runs.
pub fn handler(server: &Arc<Server>, rt: Handle) -> Arc<Handler> {
    let router = http::router(server.clone());
    Arc::new(move |call| {
        let asked = rpc::Request::of(call)?;
        let mut q = Request::builder().method(asked.verb).uri(&asked.path).header("content-type", "application/json");
        if let Some(t) = &asked.token {
            q = q.header("authorization", format!("Bearer {t}"));
        }
        let body = if asked.body.is_null() { String::new() } else { asked.body.to_string() };
        let invalid = |_| Refused { message: "Invalid request".into(), kind: None, status: Some(400) };
        let q = q
            .header("content-length", body.len())
            .extension(Endpoint(call.peer.unwrap_or("unknown").into()))
            .body(Body::from(body))
            .map_err(invalid)?;
        let answer = rt.block_on(router.clone().oneshot(q))?;
        let status = answer.status().as_u16();
        if asked.is_feed && status == 200 {
            return Ok(Reply::Feed(feed(answer.into_body(), &rt)));
        }
        let body = rt.block_on(to_bytes(answer.into_body(), usize::MAX))?;
        asked.result(status, &body).map(Reply::Value)
    })
}
fn feed(body: Body, rt: &Handle) -> Feed {
    let (tx, frames) = sync_channel(WAITING);
    let task = rt.spawn(async move {
        let (mut body, mut text) = (body.into_data_stream(), vec![]);
        while let Some(Ok(chunk)) = body.next().await {
            text.extend_from_slice(&chunk);
            while let Some(end) = text.windows(2).position(|w| w == b"\n\n") {
                let event: Vec<u8> = text.drain(..end + 2).collect();
                if feed_event(&String::from_utf8_lossy(&event)).is_some_and(|v| tx.try_send(v).is_err()) {
                    return;
                }
            }
        }
    });
    let task = task.abort_handle();
    Feed { frames, stop: Box::new(move || task.abort()) }
}

/// Lets others connect until the endpoint is closed. Other servers are reached with it, too,
/// unless there is another one for that.
pub fn start(server: &Arc<Server>, endpoint: Arc<dyn rpc::Endpoint>, rt: Handle) -> Result<()> {
    let handler = handler(server, rt);
    if !rpc::has_endpoint() {
        rpc::use_endpoint(Some(endpoint.clone()));
    }
    let run = move || rpc::listen(&*endpoint, handler, Listening::default());
    std::thread::Builder::new().name("direct".into()).stack_size(256 * 1024).spawn(run).context("no thread for direct connections")?;
    Ok(())
}
