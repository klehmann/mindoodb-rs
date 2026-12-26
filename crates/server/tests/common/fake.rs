//! A server that answers what a test wants, and remembers what it was asked.
#![allow(dead_code)]
use mindoodb_core::lock::Mutex;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Asked {
    /// With the query.
    pub path: String,
    pub auth: String,
    pub kind: String,
    pub accept: String,
    pub body: Vec<u8>,
}
impl Asked {
    pub fn is(&self, end: &str) -> bool {
        self.path.split('?').next().unwrap().ends_with(end)
    }
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_default()
    }
}
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// Sent one after the other, with a little time in between.
    pub parts: Vec<Vec<u8>>,
    /// Keeps the connection open until the client goes.
    pub hold: bool,
}
pub fn reply(status: u16, v: Value) -> Reply {
    Reply {
        status,
        headers: vec![("content-type".into(), "application/json".into())],
        parts: vec![v.to_string().into_bytes()],
        hold: false,
    }
}
pub fn events(parts: &[&str]) -> Reply {
    let headers = vec![("content-type".into(), "text/event-stream".into())];
    Reply { status: 200, headers, parts: parts.iter().map(|p| p.as_bytes().to_vec()).collect(), hold: false }
}
impl Reply {
    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

pub struct Fake {
    pub url: String,
    asked: Arc<Mutex<Vec<Asked>>>,
}
impl Fake {
    /// Where `answer` says nothing, signing in works and all else is not found.
    pub fn new(answer: impl Fn(&Asked) -> Option<Reply> + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (asked, answer) = (Arc::new(Mutex::new(vec![])), Arc::new(answer));
        let log = asked.clone();
        std::thread::spawn(move || {
            for c in listener.incoming() {
                let (log, answer) = (log.clone(), answer.clone());
                std::thread::spawn(move || _ = serve(c.unwrap(), &log, &*answer));
            }
        });
        Self { url, asked }
    }
    /// Passes on to a real server what `answer` does not take.
    pub fn before(real: &str, answer: impl Fn(&Asked) -> Option<Reply> + Send + Sync + 'static) -> Self {
        let real = real.to_string();
        Self::new(move |a| answer(a).or_else(|| Some(forward(&real, a))))
    }
    pub fn asked(&self, end: &str) -> Vec<Asked> {
        self.asked.lock().unwrap().iter().filter(|a| a.is(end)).cloned().collect()
    }
    pub fn count(&self, end: &str) -> usize {
        self.asked(end).len()
    }
    pub fn forget(&self) {
        self.asked.lock().unwrap().clear();
    }
}
fn serve(c: TcpStream, log: &Mutex<Vec<Asked>>, answer: &dyn Fn(&Asked) -> Option<Reply>) -> std::io::Result<()> {
    let mut r = BufReader::new(c.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let path = line.split(' ').nth(1).unwrap_or_default().to_string();
    let mut a = Asked { path, auth: String::new(), kind: String::new(), accept: String::new(), body: vec![] };
    loop {
        let mut h = String::new();
        r.read_line(&mut h)?;
        let Some((name, value)) = h.trim_end().split_once(": ") else { break };
        match name.to_lowercase().as_str() {
            "authorization" => a.auth = value.into(),
            "content-type" => a.kind = value.into(),
            "accept" => a.accept = value.into(),
            "content-length" => a.body = vec![0; value.parse().unwrap()],
            _ => {}
        }
    }
    r.read_exact(&mut a.body)?;
    log.lock().unwrap().push(a.clone());
    let res = answer(&a).or_else(|| usual(&a)).unwrap_or_else(|| reply(404, json!({ "error": "Not found" })));
    let mut c = c;
    write!(c, "HTTP/1.1 {} X\r\nconnection: close\r\n", res.status)?;
    for (name, value) in &res.headers {
        write!(c, "{name}: {value}\r\n")?;
    }
    c.write_all(b"\r\n")?;
    for (i, p) in res.parts.iter().enumerate() {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
        c.write_all(p)?;
        c.flush()?;
    }
    if res.hold {
        _ = r.read(&mut [0]);
    }
    Ok(())
}
fn usual(a: &Asked) -> Option<Reply> {
    if a.is("auth/challenge") {
        return Some(reply(200, json!({ "challenge": "mindoodb-auth-challenge/v2:7f0c4e52-91f5-4bd0-a55e-0c9b2f4d8a11" })));
    }
    a.is("auth/authenticate").then(|| reply(200, json!({ "success": true, "token": "token" })))
}
fn forward(real: &str, a: &Asked) -> Reply {
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let url = format!("{real}{}", a.path);
    let mut res = match a.kind.is_empty() {
        true => agent.get(&url).header("authorization", &a.auth).call().unwrap(),
        false => agent.post(&url).header("authorization", &a.auth).header("content-type", &a.kind).send(&a.body[..]).unwrap(),
    };
    let kind = res.headers().get("content-type").map(|k| k.to_str().unwrap().to_string()).unwrap_or_default();
    let status = res.status().as_u16();
    Reply { status, headers: vec![("content-type".into(), kind)], parts: vec![res.body_mut().read_to_vec().unwrap()], hold: false }
}
