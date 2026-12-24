//! Small blocking facade that the Swift and Dart probes share.
use crate::crypto::unb64;
use crate::{doc::Document, HttpClient, Identity, KeyRing, Store};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::sync::Mutex;

pub struct Session {
    who: Identity,
    keys: KeyRing,
    store: Mutex<Store>,
    server: String,
    tenant: String,
    db: String,
}

impl Session {
    /// `config_json` is the spike's fixture format (TEST keys in clear text). A
    /// real API would take keys from the platform's key store.
    pub fn open(config_json: &str, store_path: &str) -> Result<Self> {
        let c: Value = serde_json::from_str(config_json)?;
        let s = |k: &str| c[k].as_str().with_context(|| format!("{k} is missing"));
        let mut keys = KeyRing::default();
        keys.add("default", unb64(s("defaultKey")?)?);
        Ok(Self {
            who: Identity::from_pkcs8(
                s("username")?,
                s("signingPublicKeyPem")?,
                &unb64(s("signingPrivateKeyPkcs8")?)?,
                &unb64(s("encryptionPrivateKeyPkcs8")?)?,
            )?,
            keys,
            store: Mutex::new(Store::open(store_path)?),
            server: s("serverUrl")?.into(),
            tenant: s("tenantId")?.into(),
            db: s("dbId")?.into(),
        })
    }
    fn client(&self) -> Result<HttpClient> {
        HttpClient::login(&self.server, &self.tenant, &self.db, &self.who)
    }
    /// Pull, then push. Returns (received, sent).
    pub fn sync(&self) -> Result<(u32, u32)> {
        let c = self.client()?;
        let mut store = self.store.lock().unwrap();
        let got = c.pull(&mut store, &self.who)?.transferred;
        Ok((got as u32, c.push(&store)?.transferred as u32))
    }
    pub fn doc_ids(&self, after: &str, limit: u32) -> Result<Vec<String>> {
        self.store.lock().unwrap().doc_ids(after, limit as usize)
    }
    pub fn doc_json(&self, id: &str) -> Result<String> {
        Ok(Document::load(&self.store.lock().unwrap(), &self.keys, id)?.to_json()?.to_string())
    }
    pub fn create_doc(&self, title: &str) -> Result<String> {
        let (doc, entry) = Document::create(&self.keys, &self.who, &[("title", json!(title))])?;
        self.store.lock().unwrap().put(&[entry])?;
        Ok(doc.id)
    }
    pub fn set_title(&self, id: &str, title: &str) -> Result<()> {
        let mut store = self.store.lock().unwrap();
        let entry = Document::load(&store, &self.keys, id)?.change(&self.keys, &self.who, &[("title", json!(title))])?;
        store.put(&[entry])?;
        Ok(())
    }
}
