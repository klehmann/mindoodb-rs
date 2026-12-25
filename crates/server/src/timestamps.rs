//! Time stamps (RFC 3161) of services that web pages cannot ask themselves (reference:
//! `timestampProxy.ts`). The server passes the question and the answer on as they are.
//! The client checks the answer, so the worst a server can do here is not to help.
//!
//! Clients name a service, they never give an address: otherwise they could make this
//! server call whatever it can reach.
use crate::http::{bearer, blocking, Fail, Meter, Server, R, S};
use crate::peer_url;
use axum::body::{to_bytes, Body};
use axum::extract::{Extension, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use mindoodb_core::log;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const QUERY: &str = "application/timestamp-query";
const REPLY: &str = "application/timestamp-reply";
/// A question is a hash and little more.
pub const MAX_QUERY: usize = 8 * 1024;
/// The answer has the certificates of the service, a few kilobytes.
const MAX_ANSWER: u64 = 128 * 1024;
pub const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub id: String,
    pub name: String,
    /// Not for clients.
    #[serde(skip)]
    pub url: String,
    /// In the sense of eIDAS or a similar scheme.
    pub qualified: bool,
    /// Otherwise whoever verifies a stamp needs the root certificate from elsewhere.
    pub root_in_public_trust_stores: bool,
}
/// Known by name. None is used unless the operator says so: they decide whether they
/// accept the terms. DigiCert and Sectigo are meant for their own customers.
const KNOWN: [(&str, &str, &str, bool, bool); 6] = [
    ("aimoda", "ai.moda RFC 3161 proxy", "https://rfc3161.ai.moda", false, true),
    ("opentsa", "Open TSA (open-tsa.eu)", "https://tsr.open-tsa.eu", false, false),
    ("freetsa", "FreeTSA", "https://freetsa.org/tsr", false, false),
    ("digicert", "DigiCert", "http://timestamp.digicert.com", false, true),
    ("sectigo", "Sectigo", "http://timestamp.sectigo.com", false, true),
    ("sectigo-qualified", "Sectigo Qualified", "http://timestamp.sectigo.com/qualified", true, true),
];

/// Reads `aimoda,own=https://tsa.example.com/tsr!+`: known names and own addresses. `!`
/// says that a service is qualified, `+` that its root is trusted publicly. What makes no
/// sense is left out with a warning.
pub fn providers(text: &str, insecure: bool) -> Vec<Provider> {
    let mut all: Vec<Provider> = vec![];
    for entry in text.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        match provider(entry, insecure) {
            Ok(p) if all.iter().any(|a| a.id == p.id) => log!(Warn, "time stamp service {} is there twice", p.id),
            Ok(p) => all.push(p),
            Err(why) => log!(Warn, "time stamp service \"{entry}\" is ignored: {why}"),
        }
    }
    all
}
fn provider(entry: &str, insecure: bool) -> anyhow::Result<Provider> {
    let spec = entry.trim_end_matches(['!', '+']);
    let flags = &entry[spec.len()..];
    let (id, url) = spec.split_once('=').map_or((spec, None), |(id, url)| (id, Some(url.trim())));
    let id = id.trim().to_lowercase();
    let plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-';
    anyhow::ensure!((1..=32).contains(&id.len()) && id.bytes().all(plain) && !id.starts_with('-'), "invalid id \"{id}\"");
    let mut p = match url {
        Some(url) => Provider { name: id.clone(), id, url: url.into(), qualified: false, root_in_public_trust_stores: false },
        None => {
            let known = KNOWN.iter().find(|k| k.0 == id);
            let k = known.ok_or_else(|| anyhow::anyhow!("not a known service, and no address (use \"{id}=https://...\")"))?;
            Provider { id, name: k.1.into(), url: k.2.into(), qualified: k.3, root_in_public_trust_stores: k.4 }
        }
    };
    p.qualified |= flags.contains('!');
    p.root_in_public_trust_stores |= flags.contains('+');
    // Without TLS is fine: the answer is signed, and most qualified services have none.
    peer_url::check_host(&p.url, insecure)?;
    Ok(p)
}

/// How asking a service went.
#[derive(Clone, Debug, PartialEq)]
pub struct Attempt {
    pub id: String,
    pub status: Option<u16>,
    /// None if it answered.
    pub error: Option<String>,
}
#[derive(Debug)]
pub struct Stamp {
    pub by: String,
    pub answer: Vec<u8>,
    pub attempts: Vec<Attempt>,
}
#[derive(Debug)]
pub struct NoStamp {
    pub status: u16,
    pub message: String,
    pub attempts: Vec<Attempt>,
}

/// Asks one after the other, `first` before all others, until one answers.
pub fn stamp(all: &[Provider], first: Option<&str>, query: &[u8], patience: Duration) -> Result<Stamp, NoStamp> {
    let no = |status, message: &str| Err(NoStamp { status, message: message.into(), attempts: vec![] });
    if all.is_empty() {
        return no(503, "Timestamping is not enabled on this server");
    }
    if query.len() > MAX_QUERY {
        return no(413, &format!("Timestamp request too large (max {MAX_QUERY} bytes)"));
    }
    // Everything in this protocol is a DER sequence.
    if query.first() != Some(&0x30) {
        return no(400, "Timestamp request is not DER-encoded");
    }
    if let Some(id) = first.filter(|f| !all.iter().any(|p| p.id == *f)) {
        return no(400, &format!("Unknown timestamp provider \"{id}\""));
    }
    let mut order: Vec<&Provider> = all.iter().collect();
    order.sort_by_key(|p| first != Some(&p.id));
    let agent = ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).timeout_global(Some(patience)).build();
    let agent: ureq::Agent = agent.into();
    let mut attempts = vec![];
    for p in order {
        let mut status = None;
        let answer = ask(&agent, &p.url, query, &mut status);
        attempts.push(Attempt { id: p.id.clone(), status, error: answer.as_ref().err().map(|e| format!("{e:#}")) });
        if let Ok(answer) = answer {
            return Ok(Stamp { by: p.id.clone(), answer, attempts });
        }
    }
    Err(NoStamp { status: 502, message: "No timestamp provider could be reached".into(), attempts })
}
fn ask(agent: &ureq::Agent, url: &str, query: &[u8], status: &mut Option<u16>) -> anyhow::Result<Vec<u8>> {
    let mut r = agent.post(url).header("content-type", QUERY).header("accept", REPLY).send(query)?;
    *status = Some(r.status().as_u16());
    // A redirect is not followed either: it could lead into this server's own network.
    anyhow::ensure!(r.status().is_success(), "HTTP {}", r.status().as_u16());
    let kind = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_lowercase();
    let kind = kind.split(';').next().unwrap_or_default().trim();
    // Such as the sign-in page of a guest network.
    anyhow::ensure!(!kind.starts_with("text/") && kind != "application/json", "unexpected content type \"{kind}\"");
    let answer = r.body_mut().with_config().limit(MAX_ANSWER).read_to_vec()?;
    anyhow::ensure!(answer.len() >= 2 && answer[0] == 0x30, "the answer is not DER");
    Ok(answer)
}

pub(crate) fn router() -> Router<Arc<Server>> {
    Router::new().route("/{tenant}/timestamps/rfc3161", post(request))
}
async fn request(
    State(app): S,
    Path(tenant): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    Extension(meter): Extension<Meter>,
    headers: HeaderMap,
    body: Body,
) -> R<Response> {
    let token = bearer(&headers)?;
    let server = app.clone();
    blocking(move || {
        // Only for members: it must not be a way for just anybody to call other servers.
        let who = server.host(&tenant)?.validate(&token).filter(|t| !t.is_guest());
        let who = who.ok_or_else(|| Fail::token("Invalid or expired token"))?;
        // Before the body is read. All members share what a service allows this server.
        let key = format!("{}:{}:{}", who.tenant_id, who.device_signing_key, meter.key());
        meter.spend(&server.limits.stamps, &key, "Too many timestamp requests, please try again shortly")?;
        meter.spend(&server.limits.stamps_of_day, &key, "Daily timestamp quota exhausted for this server")
    })
    .await?;
    let kind = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !app.stamps.is_empty() && !kind.to_lowercase().starts_with(QUERY) {
        return Err(Fail(StatusCode::UNSUPPORTED_MEDIA_TYPE, None, format!("Timestamp requests must be sent as {QUERY}")));
    }
    let query = to_bytes(body, MAX_QUERY).await.map_err(|_| Fail(StatusCode::PAYLOAD_TOO_LARGE, None, "Request body too large".into()))?;
    blocking(move || {
        let first = q.get("provider").map(|p| p.to_lowercase()).filter(|p| !p.is_empty());
        let s = stamp(&app.stamps, first.as_deref(), &query, PATIENCE).map_err(|e| {
            e.attempts.iter().for_each(|a| log!(Warn, "time stamp service {}: {}", a.id, a.error.as_deref().unwrap_or("ok")));
            Fail(StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_GATEWAY), None, e.message)
        })?;
        Ok(([(header::CONTENT_TYPE.as_str(), REPLY), ("x-mindoodb-tsa-provider", s.by.as_str())], s.answer).into_response())
    })
    .await
}
