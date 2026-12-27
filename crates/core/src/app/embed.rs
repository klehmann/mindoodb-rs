//! For a program that looks after tenants, their administrators and what is synced when itself, such as
//! the client for Java and Kotlin on servers and desktops.
use super::host::{kind, Part};
use super::App;
use crate::crypto::{unlock_key, EncryptedPrivateKey, Identity};
use crate::files::Attachment;
use crate::rights::USER_DIRECTORY_DB;
use crate::store::{FileStores, Store, Stores};
use crate::sync::HttpClient;
use crate::tenant::Kind;
use crate::transfer::{Options, Outcome, Peer, Progress};
use crate::Tenant;
use anyhow::{ensure, Result};
use std::path::Path;
use std::sync::atomic::Ordering;

/// Of a file, in one request.
const CHUNKS: usize = 16;

impl Tenant {
    /// Copies what the TypeScript variant kept in `from` as single files, before any database of this
    /// tenant is opened. `from` stays as it is; for a while there is a copy of one store at a time in
    /// `beside`. Says how many entries came. After an interruption it can start again.
    pub fn take_over_files(&self, from: &Path, beside: &Path) -> Result<usize> {
        fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
            std::fs::create_dir_all(to)?;
            for e in std::fs::read_dir(from)? {
                let (e, to) = (e?, |name| to.join(name));
                if e.file_type()?.is_dir() {
                    copy(&e.path(), &to(e.file_name()))?;
                } else {
                    std::fs::copy(e.path(), to(e.file_name()))?;
                }
            }
            Ok(())
        }
        let (old, own, mut n) = (FileStores::new(from), FileStores::new(beside), 0);
        for db in old.db_ids()? {
            for kind in [Kind::Docs, Kind::Attachments] {
                if !old.has(&db, kind) {
                    continue;
                }
                crate::disk::delete_dir(beside)?;
                // Reading makes an index beside the files.
                let part = Path::new(&db).join(kind.name());
                copy(&from.join(&part), &beside.join(&part))?;
                let source = Store::new(own.open(&db, kind)?)?;
                n += self.store(&db, kind)?.lock().unwrap().copy_from(&source, None, 500, |_| Ok(()))?;
            }
        }
        crate::disk::delete_dir(beside)?;
        Ok(n)
    }
    /// For signing as an administrator of whom only this key is at hand.
    pub fn admin_with_key(&self, key: &EncryptedPrivateKey, password: &str) -> Result<Identity> {
        self.who.signing_with(&unlock_key(key, password, crate::user::SIGNING)?)
    }
}

impl App {
    /// Keeps a tenant that was made or joined with `App::location` in this directory. This device does
    /// not get the administrator's keys. The keys that the tenant has now are saved.
    pub fn adopt(dir: &Path, tenant: Tenant, password: &str, server: Option<&str>) -> Result<Self> {
        ensure!(!Self::is_in(dir), "there is a tenant in {} already", dir.display());
        Self::keep(tenant, dir, password, None, server.map(Into::into))
    }
    pub fn is_password(&self, password: &str) -> bool {
        self.account.lock().unwrap().user.unlock(password).is_ok()
    }
    /// A key for documents that not everybody in the tenant can read.
    pub fn create_key(&self, id: &str) -> Result<()> {
        self.tenant.keys().create(self.tenant.id(), id, Some(crate::clock::now()))?;
        self.save_keys()
    }
    /// One of the four parts of syncing a database, right now. The directories bring keys, which are taken
    /// over and saved. `admin` signs in instead of the person.
    pub fn sync_one(
        &self,
        url: &str,
        db: &str,
        part: Part,
        admin: Option<&Identity>,
        tell: &(dyn Fn(&Progress) + Sync),
    ) -> Result<Outcome> {
        let _one = self.syncing.lock().unwrap();
        self.wipe_if_requested()?;
        let here = self.db(db)?;
        let server = match admin {
            Some(admin) => HttpClient::connect_as_admin(url, self.tenant.id(), db, admin),
            None => HttpClient::connect(url, self.tenant.id(), db, &self.tenant.who),
        }
        .of(kind(part.files));
        let o = Options { progress: Some(tell), ..Default::default() };
        if part.sending {
            return here.push_to(&server, &o);
        }
        let done = here.pull_from(&server, &o)?;
        if here.is_admin_only() {
            self.wipe_if_requested()?;
        }
        if !part.files && (db == USER_DIRECTORY_DB || here.is_admin_only() && done.transferred > 0) {
            self.unsettled.store(true, Ordering::Relaxed);
            self.settle_if_needed()?;
        }
        Ok(done)
    }
    /// Brings the content of one file from the server, for a database whose files are not synced.
    pub fn fetch_file(&self, url: &str, db: &str, file: &Attachment) -> Result<()> {
        if file.size == 0 {
            return Ok(());
        }
        let here = self.db(db)?;
        let server = HttpClient::connect(url, self.tenant.id(), db, &self.tenant.who).of(Kind::Attachments);
        let plan = server.plan_attachment(&file.last_chunk_id, file.size, 0, file.size)?;
        let ids: Vec<String> = plan.chunk_plans.into_iter().map(|c| c.id).collect();
        let missing = here.peer(Kind::Attachments)?.lock().unwrap().missing(&ids)?;
        for ids in missing.chunks(CHUNKS) {
            here.take_entries(Kind::Attachments, server.by_id(ids)?)?;
        }
        Ok(())
    }
}
