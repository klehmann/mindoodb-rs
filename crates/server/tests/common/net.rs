//! A tenant on a real server over HTTP, with people who joined it.
#![allow(dead_code)]
use crate::common::*;
use crate::crew::{identity, settle};
use mdb_server::{http, hub::Hub};
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::files::NewFile;
use mindoodb_core::join::{discover, Approval};
use mindoodb_core::keys::{DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::personal::PersonalRights;
use mindoodb_core::rights::Rule;
use mindoodb_core::sealed::Reader;
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::{AccessDenied, Outcome, Peer};
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{HttpClient, Identity, Tenant};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

pub const UD: &str = "userdirectory";

pub struct Net {
    pub dir: Dir,
    pub url: String,
    /// Writes the directory for the administrator.
    pub host: Tenant,
    pub server: Arc<http::Server>,
    next: std::cell::Cell<usize>,
    rt: tokio::runtime::Runtime,
}
/// A person or service on one device.
pub struct Member {
    pub t: Tenant,
    pub key: Identity,
    pub name: String,
    pub grant: String,
    url: String,
}
pub fn admin() -> &'static Identity {
    &people().admin_key
}
pub fn name(who: &str) -> String {
    format!("CN={who}/O=testtenant")
}
pub fn denied<T>(r: anyhow::Result<T>) -> bool {
    r.err().is_some_and(|e| e.is::<AccessDenied>())
}
pub fn reasons(o: &Outcome) -> Vec<&str> {
    o.rejected.iter().map(|r| r.reason.as_str()).collect()
}
pub fn values(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().cloned().unwrap()
}
/// For others only.
pub fn sealed_for(readers: &[&str], prefix: &'static str, v: Value) -> NewDoc<'static> {
    let readers = Some(readers.iter().map(|r| Reader::from(*r)).collect());
    NewDoc { readers, without_me: true, strict: true, id_prefix: Some(prefix), values: values(v), ..Default::default() }
}
pub fn mail(to: &str, subject: &str) -> NewDoc<'static> {
    let attachments = vec![NewFile { name: "invoice.pdf", mime_type: "application/pdf", data: b"PDF bytes" }];
    NewDoc { attachments, ..sealed_for(&[to], "memo", json!({ "type": "message", "subject": subject })) }
}
pub fn purge_request(docs: &[&str]) -> NewDoc<'static> {
    let v = json!({ "form": "purgerequest", "docIds": docs, "requestedAt": 1 });
    NewDoc { id_prefix: Some("purgereq"), key_id: Some(PUBLIC_INFOS_KEY), values: values(v), ..Default::default() }
}

impl Net {
    pub fn new() -> Self {
        Self::with(Default::default())
    }
    pub fn with(options: http::Options) -> Self {
        let dir = Dir::new("personal");
        std::fs::create_dir_all(&dir.0).unwrap();
        std::fs::write(dir.0.join("server.identity.json"), json!(people().other).to_string()).unwrap();
        let server = Arc::new(http::Server::new(Hub::open(&dir.0, PW).unwrap(), options).unwrap());
        let root = people().admin.to_public();
        let config = json!({ "adminUsername": root.username, "adminSigningPublicKey": root.user_signing_public_key,
            "adminEncryptionPublicKey": root.user_encryption_public_key });
        server.hub.register(T, &serde_json::from_value(config).unwrap(), vec![2; 32]).unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = http::router(server.clone());
        rt.spawn(async move { axum::serve(listener, app).await.unwrap() });
        let host = tenant();
        // Otherwise its receipts count for nothing once access control is on.
        host.trust_witness(admin(), &people().other.user_signing_key_pair.public_key, None).unwrap();
        let net = Self { dir, url, host, server, next: Default::default(), rt };
        net.push_directory();
        net
    }
    pub fn runtime(&self) -> tokio::runtime::Handle {
        self.rt.handle().clone()
    }
    pub fn at(&self, who: &Identity, db: &str) -> HttpClient {
        HttpClient::login(&self.url, T, db, who).unwrap()
    }
    pub fn push_directory(&self) {
        let out = self.host.open_db("directory").unwrap().push_to(&self.at(admin(), "directory"), &Default::default()).unwrap();
        assert_eq!(out.rejected, []);
        let ud = self.host.open_db(UD).unwrap();
        let me = people().me.unlock(PW).unwrap();
        ud.pull_from(&self.at(&me, UD), &Default::default()).unwrap();
        ud.push_to(&self.at(&me, UD), &Default::default()).unwrap();
    }
    pub fn device_id(&self, name: String) -> PrivateUserId {
        self.next.set(self.next.get() + 1);
        PrivateUserId { username: name, ..identity(self.next.get() - 1) }
    }
    pub fn member_of(&self, id: &PrivateUserId, public_only: bool) -> Member {
        let mut keys = bag();
        if public_only {
            keys.delete(T, DEFAULT_KEY);
        }
        let t = Tenant::open(T, admin_pem(), id, PW, keys, None).unwrap();
        let name = id.username.clone();
        let grant = self.host.grants(&name).unwrap().remove(0).0;
        let m = Member { t, key: id.unlock(PW).unwrap(), name, grant, url: self.url.clone() };
        m.pull("directory").unwrap();
        m.pull(UD).unwrap();
        settle(&m.t);
        // Others need the key of this person to write for them.
        m.push(UD);
        m
    }
    /// Without keys of the person.
    pub fn fresh_id(&self, name: &str) -> PrivateUserId {
        PrivateUserId { user_key_pair: None, device_self_grant_key_pair: None, ..self.device_id(name.into()) }
    }
    /// A device that finds the tenant on the server.
    pub fn arrive(&self, id: &PrivateUserId) -> Option<Member> {
        let key = id.unlock(PW).unwrap();
        let d = discover(&self.url, &key).unwrap().into_iter().find(|d| d.tenant_id == T)?;
        let (t, _) = Tenant::enter(&self.url, &d, id, PW, id.new_key_bag(PW).unwrap(), None).unwrap();
        let grant = t.grants(&id.username).unwrap().remove(0).0;
        Some(Member { t, key, name: id.username.clone(), grant, url: self.url.clone() })
    }
    pub fn join(&self, who: &str) -> Member {
        self.join_with(who, false, PersonalRights::default())
    }
    /// A service that has only `$publicinfos`.
    pub fn service(&self, who: &str, personal_rights: PersonalRights) -> Member {
        self.join_with(who, true, personal_rights)
    }
    fn join_with(&self, who: &str, public_only: bool, personal_rights: PersonalRights) -> Member {
        let id = self.device_id(name(who));
        let keys = public_only.then_some(&[PUBLIC_INFOS_KEY][..]);
        let a = Approval { username: Some(&id.username), label: Some(who), keys, personal_rights, ..Default::default() };
        self.host.approve_join(admin(), &id.join_request(Some(who)), &a).unwrap();
        self.push_directory();
        self.member_of(&id, public_only)
    }
    pub fn policy(&self, v: Value) {
        let v = values(v);
        let fields: Vec<(&str, Value)> = v.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        self.host.set_policy(admin(), None, &fields).unwrap();
    }
    pub fn rule(&self, id: &str, op: &str, db: &str, deny: bool, who: &Member) {
        self.host.set_rule(admin(), &Rule { id, op, db, deny, users: &[&who.name], ..Default::default() }).unwrap();
    }
    /// The server and these know what the administrator wrote.
    pub fn tell(&self, all: &[&Member]) {
        self.push_directory();
        for m in all {
            m.pull("directory").unwrap();
            m.pull(UD).unwrap();
        }
    }
    /// Whether a text is in any file of the server.
    pub fn has_text(&self, text: &str) -> bool {
        fn any(dir: &Path, text: &[u8]) -> bool {
            std::fs::read_dir(dir).unwrap().any(|f| {
                let p = f.unwrap().path();
                match p.is_dir() {
                    true => any(&p, text),
                    false => std::fs::read(p).unwrap_or_default().windows(text.len()).any(|w| w == text),
                }
            })
        }
        any(&self.dir.0, text.as_bytes())
    }
}
impl Member {
    pub fn at(&self, db: &str) -> HttpClient {
        HttpClient::login(&self.url, T, db, &self.key).unwrap()
    }
    pub fn files_at(&self, db: &str) -> HttpClient {
        self.at(db).of(Kind::Attachments)
    }
    pub fn db(&self, db: &str) -> Db<'_> {
        self.t.open_db(db).unwrap()
    }
    pub fn make(&self, db: &str, new: NewDoc) -> String {
        self.db(db).create_doc(new).unwrap().id
    }
    pub fn pull(&self, db: &str) -> anyhow::Result<Outcome> {
        self.t.open_db(db)?.pull_from(&HttpClient::login(&self.url, T, db, &self.key)?, &Default::default())
    }
    pub fn pull_all(&self, db: &str) {
        self.pull(db).unwrap();
        self.db(db).pull_from(&self.files_at(db), &Default::default()).unwrap();
    }
    pub fn push(&self, db: &str) -> Outcome {
        self.db(db).push_to(&self.at(db), &Default::default()).unwrap()
    }
    pub fn push_files(&self, db: &str) -> Outcome {
        self.db(db).push_to(&self.files_at(db), &Default::default()).unwrap()
    }
    /// Documents and attachments, and nothing refused.
    pub fn send(&self, db: &str) {
        assert_eq!((reasons(&self.push(db)), reasons(&self.push_files(db))), (vec![], vec![]));
    }
    pub fn shut_out(&self, db: &str) -> bool {
        denied(self.at(db).scan(None, 10))
    }
    pub fn ids(&self, db: &str) -> Vec<String> {
        let mut ids = self.db(db).doc_ids(&[]).unwrap();
        ids.sort();
        ids
    }
    pub fn read(&self, db: &str, id: &str) -> Value {
        self.db(db).get(id).unwrap().to_json().unwrap()
    }
    pub fn entries(&self, db: &str, id: &str) -> usize {
        self.db(db).store().doc_entries(id).unwrap().len()
    }
    /// How many entries of a document the server shows.
    pub fn on_server(&self, db: &str, id: &str) -> usize {
        self.at(db).scan(None, 10_000).unwrap().entries.iter().filter(|m| m.doc_id == id).count()
    }
}
