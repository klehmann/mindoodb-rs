//! Smaller answers for clients that want them (reference: `compressionMiddleware.ts`).
//! Only JSON: the lists of entries repeat themselves a lot. Binary answers are encrypted,
//! they do not shrink, and they are sent while they are read.
use axum::body::{to_bytes, Body, HttpBody};
use axum::http::{header, HeaderValue};
use axum::response::Response;
use std::io::Write;

/// Less is not worth it.
const MIN: u64 = 1024;
/// The window of brotli as a power of two. The usual 22 costs megabytes per answer.
const WINDOW: u32 = 18;
/// From a first piece of 1 MB on, brotli takes tables of several megabytes.
const PIECE: usize = 64 * 1024;

/// The best one that `Accept-Encoding` allows.
pub fn choose(accept: &str) -> Option<&'static str> {
    let accept = accept.to_ascii_lowercase();
    let allowed = |name: &str| {
        accept.split(',').any(|part| {
            let mut words = part.split(';').map(str::trim);
            let q = |w: &str| w.strip_prefix("q=").and_then(|q| q.trim().parse::<f32>().ok());
            words.next() == Some(name) && words.find_map(q).is_none_or(|q| q > 0.0)
        })
    };
    ["br", "gzip"].into_iter().find(|name| allowed(name))
}
fn pack(raw: &[u8], how: &str) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(raw.len() / 4);
    if how == "br" {
        let mut w = brotli::CompressorWriter::new(&mut out, 4096, 4, WINDOW);
        raw.chunks(PIECE).try_for_each(|piece| w.write_all(piece))?;
    } else {
        let mut w = flate2::write::GzEncoder::new(&mut out, Default::default());
        w.write_all(raw)?;
        w.finish()?;
    }
    Ok(out)
}

pub(crate) async fn answer(accept: Option<HeaderValue>, r: Response) -> Response {
    let how = accept.as_ref().and_then(|a| a.to_str().ok()).and_then(choose);
    let is_json = r.headers().get(header::CONTENT_TYPE).is_some_and(|t| t.as_bytes().starts_with(b"application/json"));
    // Without a known length it is a stream.
    let is_long = r.body().size_hint().exact().is_some_and(|n| n >= MIN);
    let Some(how) = how.filter(|_| is_json && is_long) else { return r };
    let (mut head, body) = r.into_parts();
    let Ok(raw) = to_bytes(body, usize::MAX).await else { return Response::from_parts(head, Body::empty()) };
    let plain = raw.clone();
    match tokio::task::spawn_blocking(move || pack(&raw, how)).await {
        Ok(Ok(packed)) => {
            head.headers.remove(header::CONTENT_LENGTH);
            head.headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(how));
            Response::from_parts(head, packed.into())
        }
        _ => Response::from_parts(head, plain.into()),
    }
}
