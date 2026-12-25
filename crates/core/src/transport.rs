//! Blocking HTTP POST. Native code uses ureq; in the browser the core runs in a
//! dedicated worker, where synchronous XMLHttpRequest is allowed. That keeps one
//! blocking sync implementation for all platforms.
use anyhow::Result;

#[cfg(not(target_family = "wasm"))]
#[derive(Clone)]
pub struct Transport(ureq::Agent);

#[cfg(not(target_family = "wasm"))]
impl Default for Transport {
    fn default() -> Self {
        Self(ureq::Agent::config_builder().http_status_as_error(false).build().into())
    }
}

#[cfg(not(target_family = "wasm"))]
impl Transport {
    pub fn post(&self, url: &str, content_type: &str, auth: Option<&str>, body: &[u8]) -> Result<(u16, Vec<u8>)> {
        const MAX_BODY: u64 = 256 << 20;
        let mut req = self.0.post(url).header("content-type", content_type);
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        let mut res = req.send(body)?;
        let bytes = res.body_mut().with_config().limit(MAX_BODY).read_to_vec()?;
        Ok((res.status().as_u16(), bytes))
    }
    /// An answer that arrives bit by bit.
    pub fn stream(&self, url: &str, query: &[(&str, String)], auth: &str) -> Result<(u16, ureq::BodyReader<'static>)> {
        let req = self.0.get(url).header("accept", "text/event-stream").header("authorization", auth);
        let res = query.iter().fold(req, |r, (k, v)| r.query(k, v)).call()?;
        Ok((res.status().as_u16(), res.into_body().into_reader()))
    }
}

#[cfg(target_family = "wasm")]
#[derive(Clone, Default)]
pub struct Transport;

#[cfg(target_family = "wasm")]
impl Transport {
    pub fn post(&self, url: &str, content_type: &str, auth: Option<&str>, body: &[u8]) -> Result<(u16, Vec<u8>)> {
        use web_sys::{XmlHttpRequest, XmlHttpRequestResponseType::Arraybuffer};
        let run = || {
            let x = XmlHttpRequest::new()?;
            x.open_with_async("POST", url, false)?;
            x.set_response_type(Arraybuffer);
            x.set_request_header("content-type", content_type)?;
            if let Some(a) = auth {
                x.set_request_header("authorization", a)?;
            }
            x.send_with_opt_u8_array(Some(body))?;
            Ok((x.status()?, js_sys::Uint8Array::new(&x.response()?).to_vec()))
        };
        run().map_err(|e: wasm_bindgen::JsValue| anyhow::anyhow!("request failed: {e:?}"))
    }
}
