//! Direct connections for a browser, as `crates/iroh` for native programs. A module of its own: it is as large as the core,
//! and most pages never need it. `bindings/web/src/direct.ts` brings both together.
//!
//! A browser only reaches others through a relay, which sees who talks to whom, but not what.
#![cfg(target_family = "wasm")]
use anyhow::{anyhow, Context, Result};
use iroh::address_lookup::{self, AddressLookup, AddressLookupBuilder, AddressLookupBuilderError, Item, PkarrPublisher, PkarrResolver};
use iroh::endpoint::{presets, Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr};
use iroh_tickets::endpoint::EndpointTicket;
use js_sys::{Function, Promise, Uint8Array};
use n0_future::{boxed::BoxStream, time::timeout, StreamExt};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;
use url::Url;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{spawn_local, JsFuture};

#[path = "../../iroh/src/frames.rs"]
mod frames;

// As in `core::rpc`.
const PROTOCOL: &[u8] = b"mindoodb/sync-v5";
const MAX_FRAME: usize = 32 << 20;
const CONNECT: Duration = Duration::from_secs(30);
/// How long the other side may take for an answer.
const PATIENCE: Duration = Duration::from_secs(120);
/// A server says that often that it is alive.
const SILENCE: Duration = Duration::from_secs(90);
/// How long a stream may stay open without a call.
const IDLE: Duration = Duration::from_secs(300);
/// Streams at a time that others opened here, of all and of one connection.
const AT_ONCE: (u32, u32) = (64, 16);

fn broken(why: impl Into<String>) -> anyhow::Error {
    std::io::Error::new(std::io::ErrorKind::ConnectionReset, why.into()).into()
}
fn err(e: anyhow::Error) -> JsValue {
    let js = js_sys::Error::new(&format!("{e:#}"));
    // As in `crates/wasm`. The rest has the kind "other".
    if e.chain().any(|c| c.is::<std::io::Error>()) {
        _ = js_sys::Reflect::set(&js, &"kind".into(), &"network".into());
    }
    js.into()
}

/// Native programs call the relays of n0 by names with a dot at the end. WebKit cannot connect to such a name.
fn undotted(addr: EndpointAddr) -> EndpointAddr {
    let addrs = addr.addrs.into_iter().map(|a| match a {
        TransportAddr::Relay(url) => {
            let mut plain = Url::from(url.clone());
            let host = plain.host_str().and_then(|h| h.strip_suffix('.')).map(str::to_owned);
            TransportAddr::Relay(if host.is_some_and(|h| plain.set_host(Some(&h)).is_ok()) { plain.into() } else { url })
        }
        other => other,
    });
    EndpointAddr::from_parts(addr.id, addrs)
}
/// Where others are, from the name server of n0.
#[derive(Debug)]
struct Names;
#[derive(Debug)]
struct Found<T>(T);
impl AddressLookupBuilder for Names {
    fn into_address_lookup(self, endpoint: &Endpoint) -> Result<impl AddressLookup, AddressLookupBuilderError> {
        Ok(Found(PkarrResolver::n0_dns().into_address_lookup(endpoint)?))
    }
}
impl<T: AddressLookup> AddressLookup for Found<T> {
    fn resolve(&self, id: EndpointId) -> Option<BoxStream<Result<Item, address_lookup::Error>>> {
        let plain = |i: Item| Item::new(undotted(i.to_endpoint_addr()).into(), i.provenance(), i.last_updated());
        Some(Box::pin(self.0.resolve(id)?.map(move |found| found.map(plain))))
    }
}
/// Those of n0.
fn usual_relays() -> Result<RelayMap> {
    let all = ["use1-1", "usw1-1", "euc1-1", "aps1-1"].map(|name| format!("https://{name}.relay.n0.iroh.link/"));
    RelayMap::try_from_iter(all.iter().map(String::as_str)).map_err(|e| anyhow!("{e}"))
}

#[wasm_bindgen]
pub struct WebEndpoint {
    endpoint: Endpoint,
    relay: Option<RelayUrl>,
    /// By address.
    open: Rc<RefCell<HashMap<String, Connection>>>,
}
/// With `relay` nobody else is asked for anything, and all that connect with each other have to use it.
#[wasm_bindgen]
pub async fn bind(key: &[u8], relay: Option<String>) -> Result<WebEndpoint, JsValue> {
    let run = async {
        let key: [u8; 32] = key.try_into().context("a key has 32 bytes")?;
        let relay: Option<RelayUrl> = relay.map(|r| r.parse().with_context(|| format!("{r} is not the address of a relay"))).transpose()?;
        let b = match &relay {
            Some(url) => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Custom(url.clone().into())),
            None => {
                let b = Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Custom(usual_relays()?));
                b.address_lookup(PkarrPublisher::n0_dns()).address_lookup(Names)
            }
        };
        let bound = b.secret_key(SecretKey::from_bytes(&key)).alpns(vec![PROTOCOL.into()]).bind().await;
        let endpoint = bound.map_err(|e| anyhow!("Iroh cannot start: {e:#}"))?;
        // Without a relay nobody is reached.
        timeout(CONNECT, endpoint.online()).await.map_err(|_| broken("no relay can be reached"))?;
        anyhow::Ok(WebEndpoint { endpoint, relay, open: Rc::default() })
    };
    run.await.map_err(err)
}
#[wasm_bindgen]
impl WebEndpoint {
    pub fn id(&self) -> String {
        self.endpoint.id().to_string()
    }
    pub fn ticket(&self) -> String {
        EndpointTicket::new(self.endpoint.addr()).to_string()
    }
    /// The frame that comes back for this one, on a stream of its own.
    pub async fn ask(&self, address: String, frame: Vec<u8>) -> Result<Vec<u8>, JsValue> {
        let run = async {
            let (_send, mut recv) = self.call(&address, &frame).await?;
            timeout(PATIENCE, frames::read(&mut recv)).await.map_err(|_| broken("no answer in time"))??.context("Iroh stream closed")
        };
        run.await.map_err(err)
    }
    /// Each frame that comes back, until the stream ends or `each` returns true.
    pub async fn listen(&self, address: String, frame: Vec<u8>, each: Function) -> Result<(), JsValue> {
        let run = async {
            let (_send, mut recv) = self.call(&address, &frame).await?;
            while let Some(f) = timeout(SILENCE, frames::read(&mut recv)).await.map_err(|_| broken("nothing in time"))?? {
                if each.call1(&JsValue::NULL, &Uint8Array::from(&f[..])).map_err(|e| anyhow!("{e:?}"))?.is_truthy() {
                    break;
                }
            }
            anyhow::Ok(())
        };
        run.await.map_err(err)
    }
    /// From now on others can connect. `answer` gets who asks and the frame, and promises one. It is asked again for each.
    pub fn serve(&self, answer: Function) {
        let (endpoint, streams) = (self.endpoint.clone(), Rc::new(Cell::new(0)));
        spawn_local(async move {
            while let Some(incoming) = endpoint.accept().await {
                let (answer, all) = (answer.clone(), streams.clone());
                spawn_local(async move {
                    let Ok(Ok(c)) = timeout(CONNECT, incoming).await else { return };
                    let (peer, mine) = (JsValue::from(c.remote_id().to_string()), Rc::new(Cell::new(0)));
                    while let Ok((send, recv)) = c.accept_bi().await {
                        let places = [(&all, AT_ONCE.0), (&mine, AT_ONCE.1)];
                        if places.iter().any(|(n, most)| n.get() >= *most) {
                            continue;
                        }
                        let taken = Taken([all.clone(), mine.clone()]);
                        taken.0.iter().for_each(|n| n.set(n.get() + 1));
                        let (answer, peer) = (answer.clone(), peer.clone());
                        spawn_local(async move {
                            _ = reply(send, recv, &answer, &peer).await;
                            drop(taken);
                        });
                    }
                });
            }
        });
    }
    /// Nobody can connect any more, and what is running breaks off.
    pub async fn close(self) {
        self.open.borrow_mut().clear();
        self.endpoint.close().await;
    }
}
struct Taken([Rc<Cell<u32>>; 2]);
impl Drop for Taken {
    fn drop(&mut self) {
        self.0.iter().for_each(|n| n.set(n.get() - 1));
    }
}
async fn reply(mut send: SendStream, mut recv: RecvStream, answer: &Function, peer: &JsValue) -> Result<()> {
    while let Some(frame) = timeout(IDLE, frames::read(&mut recv)).await.map_err(|_| broken("nothing in time"))?? {
        let failed = |e: JsValue| anyhow!("{e:?}");
        let promised: Promise = answer.call2(&JsValue::NULL, peer, &Uint8Array::from(&frame[..])).map_err(failed)?.unchecked_into();
        let out = Uint8Array::new(&JsFuture::from(promised).await.map_err(failed)?).to_vec();
        timeout(PATIENCE, frames::write(&mut send, &out)).await.map_err(|_| broken("the other side takes nothing"))??;
    }
    _ = send.finish();
    Ok(())
}
impl WebEndpoint {
    async fn call(&self, address: &str, frame: &[u8]) -> Result<(SendStream, RecvStream)> {
        let (mut send, recv) = self.stream(address).await?;
        timeout(PATIENCE, frames::write(&mut send, frame)).await.map_err(|_| broken("the other side takes nothing"))??;
        Ok((send, recv))
    }
    /// All to the same address share a connection. After it broke there is a new one.
    async fn stream(&self, address: &str) -> Result<(SendStream, RecvStream)> {
        let known = self.open.borrow().get(address).filter(|c| c.close_reason().is_none()).cloned();
        if let Some(c) = known {
            if let Ok(Ok(s)) = timeout(CONNECT, c.open_bi()).await {
                return Ok(s);
            }
        }
        let c = timeout(CONNECT, self.endpoint.connect(self.find(address)?, PROTOCOL)).await;
        let c = c.map_err(|_| broken("no connection in time"))?.map_err(|e| anyhow!("no connection: {e:#}"))?;
        self.open.borrow_mut().insert(address.into(), c.clone());
        c.open_bi().await.map_err(|e| anyhow!("{e}"))
    }
    /// `iroh:` with a ticket or with an id, or a ticket.
    fn find(&self, address: &str) -> Result<EndpointAddr> {
        let at = address.trim();
        let at = at.strip_prefix("iroh:").unwrap_or(at);
        if let Ok(ticket) = at.parse::<EndpointTicket>() {
            return Ok(undotted(ticket.endpoint_addr().clone()));
        }
        let addr = EndpointAddr::new(at.parse().map_err(|_| anyhow!("{address} is not an address of an endpoint"))?);
        Ok(self.relay.iter().fold(addr, |a, relay| a.with_relay_url(relay.clone())))
    }
}
