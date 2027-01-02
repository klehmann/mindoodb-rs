//! A tenant as a server keeps it: who may read what, and which entries it takes
//! (reference: `ServerNetworkContentAddressedStore.ts`). Knows nothing of HTTP.
use crate::guests::{Credentials, Desk, Reception, Status};
use crate::join_requests::Inbox;
use crate::mail::Counters;
use crate::purges::Purges;
use anyhow::Result;
use mindoodb_core::admissions::{AdmissionInfo, GuestRight};
use mindoodb_core::builtin::{self, is_personal_doc};
use mindoodb_core::crypto::{b64, rsa_wrap, sha256_hex, Witness};
use mindoodb_core::guests::{deposit_prefix, Limits, TicketMode};
use mindoodb_core::join::Delivery;
use mindoodb_core::keys::{Version, PUBLIC_INFOS_KEY};
use mindoodb_core::lock::Mutex;
use mindoodb_core::login::{same_key, Denied, Logins, Token};
use mindoodb_core::peer_devices::refuse_peer_device;
use mindoodb_core::personal::{asked_to_purge, refuse_purge, Access, Deposit, Mode};
use mindoodb_core::rights::{JOIN_REQUESTS_DB, USER_DIRECTORY_DB};
use mindoodb_core::sealed::Block;
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::{Ack, Class, Rejected, PURGE_REQUEST_PREFIX};
use mindoodb_core::trust::{DIRECTORY_DB, HEAD};
use mindoodb_core::visible::{Creators, Visible};
use mindoodb_core::{now_ms, Entry, EntryMeta, Store, Tenant};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Why a whole request is refused.
#[derive(Debug)]
pub enum Refused {
    /// The request itself is wrong.
    Invalid(String),
    /// The device may not do this.
    Denied(String),
    /// As if it had not signed in: its token is good for other things only.
    Token(String),
    Failed(anyhow::Error),
}
impl From<anyhow::Error> for Refused {
    fn from(e: anyhow::Error) -> Self {
        Self::Failed(e)
    }
}

/// What a request does with a database. Guests may do little of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    /// Looks up or fetches entries.
    Read,
    /// Any other question about the store.
    Survey,
    /// Pushes entries or asks which ones are here already.
    Put,
    /// Asks what the server can do.
    Probe,
    /// Asks how much there is, to find out what is new.
    Compare,
    /// Waits for news or tells others something.
    Listen,
}

/// A chat guest writes as much as this into the chat.
const CHAT_LIMITS: Limits = Limits { docs: 2000, uses: 0, bytes: 200 << 20 };

/// The entries of a store that a device may see.
#[derive(Default)]
pub struct View {
    /// None for a device to be erased.
    access: Option<Access>,
    seen: Visible,
    /// A device to be erased sees at most the document that says so.
    only: Option<Option<String>>,
    guest: Option<Guest>,
}
enum Guest {
    /// Drops documents with this ticket.
    Deposit(String, Limits),
    Chat(Box<ChatView>),
}
/// The chat of a guest, from when it was let in.
struct ChatView {
    info: AdmissionInfo,
    creators: Creators,
}
impl ChatView {
    /// By when the document was created. A later change of an older one stays hidden.
    fn has(&self, store: &Store, doc: &str) -> Result<bool> {
        let a = &self.info.admission;
        let Some(chat) = &a.chat else { return Ok(false) };
        if doc == chat.group_doc_id {
            return Ok(true);
        }
        if !chat.may_read(None, doc, 0) {
            return Ok(false);
        }
        Ok(self.creators.of(store, doc)?.is_some_and(|(_, at)| chat.may_read(a.read_from, doc, at)))
    }
}
impl View {
    pub fn is_open(&self) -> bool {
        self.knows_all() && !self.seen.is_limited_to_own()
    }
    /// Without the limit to documents of one's own: for questions about ids the device has already. Would the answer
    /// be no, it would offer the entries again and again.
    pub fn knows_all(&self) -> bool {
        !self.seen.has_revoked() && self.only.is_none() && self.chat().is_none()
    }
    fn chat(&self) -> Option<&ChatView> {
        match &self.guest {
            Some(Guest::Chat(c)) => Some(c),
            _ => None,
        }
    }
    /// Whether the device may learn that an entry is here; see `knows_all`.
    pub fn knows(&self, store: &Store, m: &EntryMeta) -> Result<bool> {
        Ok(self.admits(m) && self.chat().map_or(Ok(true), |c| c.has(store, &m.doc_id))?)
    }
    fn admits(&self, m: &EntryMeta) -> bool {
        self.only.as_ref().is_none_or(|doc| doc.as_deref() == Some(&m.doc_id)) && !self.seen.is_revoked(m)
    }
    /// `store` is the one the entry is in.
    pub fn shows(&self, store: &Store, m: &EntryMeta) -> Result<bool> {
        Ok(self.knows(store, m)? && self.seen.shows(store, m)?)
    }
    /// Another one for a limited view. When the limit goes, clients start over instead
    /// of missing what they were not shown.
    pub fn epoch(&self, store: &Store) -> String {
        format!("{}{}", store.epoch, if self.seen.is_limited_to_own() { ":scope:own" } else { "" })
    }
}

/// Where a guest may publish and listen.
pub struct GuestChannels {
    pub db: String,
    /// Let in: the channels of calls. Else the guest knocks in the lobby.
    pub in_call: bool,
}

pub struct Host {
    pub tenant: Tenant,
    pub logins: Logins,
    pub guests: Reception,
    witness: Witness,
    /// Locked while entries are checked and written: then nothing that is being
    /// purged slips in again, and an entry gets one receipt only.
    purges: Mutex<Purges>,
    mail: Mutex<HashMap<(String, Kind), Counters>>,
    pub(crate) inbox: Inbox,
    /// How many bytes the tenant may store. None: as much as there is room for.
    pub max_bytes: Option<u64>,
    stored: Mutex<Option<Stored>>,
}

/// What a tenant with a limit stores.
#[derive(Clone, Copy)]
struct Stored {
    bytes: u64,
    /// Nothing came since it was counted. Otherwise it is at most this much: some of it may have been refused.
    is_exact: bool,
}

/// What is in no file, but must survive that a tenant is closed for a while: sign-ins
/// and what counts against limits.
pub(crate) struct Memory {
    logins: Logins,
    guests: Reception,
    mail: Mutex<HashMap<(String, Kind), Counters>>,
}

/// The first entry of a document, stored or on its way.
struct Origin {
    author: String,
    at: i64,
}

impl Host {
    pub fn new(tenant: Tenant, logins: Logins, witness: Witness, purges: Purges) -> Result<Self> {
        let guests = Reception::default();
        let (mail, inbox, stored) = Default::default();
        let host = Self { tenant, logins, guests, witness, purges: Mutex::new(purges), mail, inbox, max_bytes: None, stored };
        host.purge(&mut host.purges.lock().unwrap())?;
        Ok(host)
    }

    pub(crate) fn into_memory(self) -> Memory {
        Memory { logins: self.logins, guests: self.guests, mail: self.mail }
    }
    pub(crate) fn go_on_from(&mut self, old: Memory) {
        self.logins.go_on_from(old.logins);
        (self.guests, self.mail) = (old.guests, old.mail);
    }

    /// Where the use of guest tickets is written down. Without it: only in memory.
    pub fn with_desk(self, desk: Desk) -> Self {
        Self { guests: Reception::new(desk), ..self }
    }

    /// Where requests to join are written down.
    pub fn with_inbox(self, inbox: Inbox) -> Self {
        Self { inbox, ..self }
    }
    /// The key of this server.
    pub(crate) fn signing_key(&self) -> &str {
        &self.witness.public_pem
    }
    /// Nobody can bring these documents back.
    pub(crate) fn keep_out(&self, db: &str, docs: &[String]) -> Result<()> {
        self.purges.lock().unwrap().add(db, docs)
    }

    /// A challenge for a device: of a member, an administrator, a server or a guest.
    pub fn challenge_to_fetch(&self, certificate: Value) -> Result<String, Denied> {
        let c =
            serde_json::from_value(certificate).map_err(|_| Denied::Revoked("Fetch key refused: the certificate is malformed".into()))?;
        self.logins.challenge_to_fetch(&self.tenant, c)
    }
    pub fn challenge(&self, user: Option<&str>, device: Option<&str>) -> Result<String, Denied> {
        let device = device.filter(|d| !d.is_empty());
        if let Some(d) = device.filter(|_| user.is_none_or(str::is_empty)) {
            let known = self.logins.user_of(&self.tenant, d).map_err(|e| Denied::Failed(e.to_string()))?;
            if let Some(c) = known.is_none().then(|| self.guests.challenge(&self.tenant, d, self.logins.challenge_ms)).flatten() {
                return c;
            }
        }
        self.logins.challenge(&self.tenant, user, device)
    }
    /// The answer to a signed challenge, and whether it is a yes.
    pub fn authenticate(&self, challenge: &str, signature: &[u8], c: &Credentials) -> (bool, Value) {
        if self.guests.is_ours(challenge) {
            return self.guests.authenticate(&self.tenant, &self.logins, challenge, signature, c);
        }
        match self.logins.authenticate(&self.tenant, challenge, signature) {
            Ok(token) => (true, json!({ "success": true, "token": token })),
            Err(e) => (false, json!({ "success": false, "error": e.to_string() })),
        }
    }
    /// The token if its device may still work in the tenant now. That of a fetch key is as good as none: it is
    /// only for `validate_to_read`.
    pub fn validate(&self, token: &str) -> Option<Token> {
        self.validate_to_read(token).filter(|t| !t.only_fetches())
    }
    /// For what goes through `enter_for`, which looks at what the token is good for.
    pub fn validate_to_read(&self, token: &str) -> Option<Token> {
        let t = self.logins.read(&self.tenant, token)?;
        if t.is_guest() {
            return self.guests.is_active(&self.tenant, &t).then_some(t);
        }
        self.logins.validate(&self.tenant, token)
    }
    /// The same for who is connected already. A stream may outlast its token, but not the
    /// access of its device.
    pub fn still_valid(&self, who: &Token) -> Option<Token> {
        let t = who.clone();
        if t.is_guest() {
            return self.guests.is_active(&self.tenant, &t).then_some(t);
        }
        if t.is_server {
            return self.is_server(&t.device_signing_key).then_some(t);
        }
        self.logins.renew(&self.tenant, t).filter(|t| !t.only_fetches())
    }
    pub fn ticket_status(&self, who: &Token, tickets: &[String]) -> Result<Vec<Status>> {
        self.guests.desk.status(&self.tenant, &who.device_signing_key, tickets)
    }
    /// The key that payloads for a device are encrypted with.
    pub fn encryption_key(&self, who: &Token) -> Result<Option<String>> {
        if who.only_fetches() {
            return Ok(who.fetch_encryption_public_key.clone());
        }
        if who.guest_ticket_id.is_some() {
            return Ok(who.guest_encryption_public_key.clone());
        }
        if who.guest_admission_id.is_some() {
            return Ok(self.tenant.admission_of(&who.device_signing_key)?.map(|a| a.admission.guest_encryption_key));
        }
        self.logins.encryption_key(&self.tenant, &who.device_signing_key)
    }
    /// The channels of calls that a guest may use.
    pub fn guest_channels(&self, who: &Token) -> Result<Option<GuestChannels>> {
        if let Some(id) = &who.guest_ticket_id {
            let t = self.tenant.ticket(id)?.map(|t| t.ticket).filter(|t| t.mode == TicketMode::Knock);
            return Ok(t.map(|t| GuestChannels { db: t.db_id, in_call: false }));
        }
        let a = self.tenant.check_admission(&who.device_signing_key, now_ms())?;
        let a = a.admission.filter(|x| a.refused.is_none() && x.admission.may(GuestRight::Call));
        Ok(a.map(|a| GuestChannels { db: a.admission.db_id, in_call: true }))
    }

    /// Whether a device may read a database, and what it sees there.
    pub fn enter(&self, who: &Token, db: &str, kind: Kind) -> Result<View, Refused> {
        self.enter_for(who, db, kind, Op::Survey)
    }
    /// Makes no files of a database for someone who is refused.
    pub fn enter_for(&self, who: &Token, db: &str, kind: Kind, op: Op) -> Result<View, Refused> {
        mindoodb_core::validate::database_id(db).map_err(|e| Refused::Invalid(e.to_string()))?;
        if who.is_guest() {
            let view =
                if who.guest_ticket_id.is_some() { self.enter_with_ticket(who, db, op)? } else { self.enter_chat(who, db, kind, op)? };
            return view.map_err(|why| Refused::Denied(format!("Access denied to database \"{db}\": {why}")));
        }
        if who.only_fetches() && ![Op::Read, Op::Probe, Op::Compare].contains(&op) {
            return Err(Refused::Token("A fetch key may only read".into()));
        }
        let view = self.enter_as_member(who, db, kind)?;
        // Who may only drop documents there may push and ask about them.
        if ![Op::Put, Op::Probe].contains(&op) && view.access.as_ref().is_some_and(|a| a.deposit().is_some()) {
            return Err(Refused::Denied(format!("Database \"{db}\" allows this user to deposit sealed documents only, not to read")));
        }
        Ok(view)
    }
    fn enter_with_ticket(&self, who: &Token, db: &str, op: Op) -> Result<Result<View, String>> {
        let no = |why: &str| Ok(Err(why.to_string()));
        if op == Op::Listen {
            return no("not available to guest tickets");
        }
        if db == DIRECTORY_DB {
            return no("guest tickets cannot open this database");
        }
        let found = self.tenant.check_ticket(&who.device_signing_key, now_ms())?;
        let limits = match found.limits {
            Ok(l) => l,
            Err(why) => return Ok(Err(why)),
        };
        let ticket = found.ticket.map(|t| t.ticket).filter(|t| Some(&t.ticket_id) == who.guest_ticket_id.as_ref());
        let Some(t) = ticket else { return no("not the guest ticket's database") };
        if t.db_id != db {
            return no("a guest ticket opens one database only");
        }
        Ok(Ok(match t.mode {
            TicketMode::Knock => return no("a knock ticket opens no documents"),
            TicketMode::Deposit if ![Op::Put, Op::Probe].contains(&op) => {
                return no("a deposit guest ticket may only deposit sealed documents")
            }
            TicketMode::Deposit => {
                let may = Deposit { max_recipients: 1, doc_ids: vec![deposit_prefix(&t.ticket_id)], limits: None };
                let access = Access::new(Mode::Deposit(may), "guest ticket (deposit)");
                View { access: Some(access), guest: Some(Guest::Deposit(t.ticket_id, limits)), ..Default::default() }
            }
            TicketMode::Read if ![Op::Read, Op::Probe].contains(&op) => return no("a read guest ticket may only read its one document"),
            TicketMode::Read => {
                let access = Access::new(Mode::WriteOnly(vec![]), "guest ticket (read one document)");
                View { access: Some(access), only: Some(t.doc_id), ..Default::default() }
            }
        }))
    }
    fn enter_chat(&self, who: &Token, db: &str, kind: Kind, op: Op) -> Result<Result<View, String>> {
        let no = |why: &str| Ok(Err(why.to_string()));
        if [Op::Listen, Op::Survey, Op::Compare].contains(&op) {
            return no("not available to guests");
        }
        let found = self.tenant.check_admission(&who.device_signing_key, now_ms())?;
        let info = found.admission.filter(|a| {
            let a = &a.admission;
            found.refused.is_none() && a.db_id == db && db != DIRECTORY_DB && a.may(GuestRight::ChatRead) && a.chat.is_some()
        });
        let Some(info) = info else { return no("an admitted guest opens no documents here") };
        let mode = if info.admission.may(GuestRight::ChatWrite) { Mode::Read } else { Mode::WriteOnly(vec![]) };
        let guest = Guest::Chat(Box::new(ChatView { info, creators: Creators::new(&self.tenant, db, kind)? }));
        Ok(Ok(View { access: Some(Access::new(mode, "guest in a chat")), guest: Some(guest), ..Default::default() }))
    }
    fn enter_as_member(&self, who: &Token, db: &str, kind: Kind) -> Result<View, Refused> {
        let key = &who.device_signing_key;
        if who.wipe {
            let doc = if db == DIRECTORY_DB { self.tenant.wipe_doc(key)? } else { None };
            return Ok(View { only: Some(doc), ..Default::default() });
        }
        if who.is_server {
            // A copy with gaps would not be one, and it cannot read anything.
            return Ok(View::default());
        }
        let access = self.tenant.db_access(key, db)?;
        if let Some(why) = access.refusal(db) {
            return Err(Refused::Denied(why));
        }
        let mut seen = self.tenant.visible_to(key, db, kind)?;
        if !access.reads() {
            // Who only drops documents there sees none anyway.
            seen = seen.of_anybody();
        }
        Ok(View { access: Some(access), seen, ..Default::default() })
    }

    /// What a device on a grant needs to open the tenant.
    pub fn deliver(&self, signing_key: &str) -> Result<Option<Delivery>> {
        let Some(device) = self.tenant.device_by_signing_key(signing_key)? else { return Ok(None) };
        // Copied: what follows needs the keys as well.
        let versions: Vec<Version> = self.tenant.keys().versions(self.tenant.id(), PUBLIC_INFOS_KEY).into_iter().cloned().collect();
        let wrap = |v: &Version| Ok(b64(&rsa_wrap(&device.encryption_public_key, &v.key)?));
        let mut wrapped = versions.iter().map(wrap).collect::<Result<Vec<_>>>()?;
        let Some(newest) = wrapped.first().cloned() else { return Ok(None) };
        if wrapped.len() == 1 {
            wrapped.clear();
        }
        let user = self.tenant.user_of_device(signing_key)?.unwrap_or_default();
        let grants = self.tenant.grants(&user)?;
        let first = grants.first().map(|(_, g)| g);
        Ok(Some(Delivery {
            tenant_id: self.tenant.id().into(),
            admin_signing_public_key: self.tenant.root_admin().into(),
            admin_encryption_public_key: self.logins.known.first().map(|a| a.encryption_key.clone()).unwrap_or_default(),
            wrapped_public_infos_key: newest,
            wrapped_public_infos_keys: wrapped,
            wrapped_join_response: device.welcome().map(String::from),
            username_hash: first.and_then(|g| g["username_hash"].as_str()).map(String::from),
            identity_hashes: first.and_then(|g| serde_json::from_value(g["identity_hashes"].clone()).ok()).unwrap_or_default(),
        }))
    }

    pub fn store(&self, db: &str, kind: Kind) -> Result<Arc<Mutex<Store>>> {
        self.tenant.store(db, kind)
    }

    /// Refuses what is more than the tenant may store. The directories stay open: without them nobody could be removed
    /// and nothing purged.
    fn make_room(&self, db: &str, new: u64) -> Result<(), Refused> {
        let Some(max) = self.max_bytes.filter(|_| new > 0 && ![DIRECTORY_DB, USER_DIRECTORY_DB].contains(&db)) else { return Ok(()) };
        let mut stored = self.stored.lock().unwrap();
        let mut now = match *stored {
            Some(s) => s,
            None => self.count_stored()?,
        };
        if now.bytes.saturating_add(new) > max && !now.is_exact {
            now = self.count_stored()?;
        }
        let bytes = now.bytes.saturating_add(new);
        *stored = Some(if bytes > max { now } else { Stored { bytes, is_exact: false } });
        if bytes > max {
            return Err(Refused::Denied(format!("The tenant is full, it may store {} MB on this server", max / 1_000_000)));
        }
        Ok(())
    }
    fn count_stored(&self) -> Result<Stored> {
        let mut bytes = 0;
        for db in self.tenant.db_ids()? {
            for kind in [Kind::Docs, Kind::Attachments] {
                let sizes = self.store(&db, kind)?.lock().unwrap().sizes()?;
                bytes += sizes.contents + sizes.descriptions;
            }
        }
        Ok(Stored { bytes, is_exact: true })
    }

    /// Checks entries and stores the good ones. One bad entry does not stop the others.
    pub fn put(&self, who: &Token, db: &str, kind: Kind, entries: Vec<Entry>, now: i64) -> Result<Ack, Refused> {
        let view = self.enter_for(who, db, kind, Op::Put)?;
        if who.wipe {
            return Err(Refused::Denied("Device is targeted for remote wipe and may not push entries".into()));
        }
        let mut purges = self.purges.lock().unwrap();
        let store = self.store(db, kind)?;
        let ids: Vec<String> = entries.iter().map(|e| e.meta.id.clone()).collect();
        let known: HashMap<String, EntryMeta> = {
            let store = store.lock().unwrap();
            let present = store.present(&ids)?;
            let metas = present.iter().map(|id| store.get_meta(id));
            metas.filter_map(Result::transpose).map(|m| m.map(|m| (m.id.clone(), m))).collect::<Result<_>>()?
        };
        let mut entries = entries;
        // They refer to documents that may be deleted by the same request.
        entries.sort_by_key(|e| e.meta.doc_id.starts_with(PURGE_REQUEST_PREFIX));
        let is_personal = self.tenant.owner_of(db)?.is_some();
        // The owner of a personal database purges with documents in it.
        let is_order = |e: &Entry| is_personal && e.meta.doc_id.starts_with(PURGE_REQUEST_PREFIX);
        let new = entries.iter().filter(|e| !known.contains_key(&e.meta.id) && !is_order(e));
        self.make_room(db, new.map(|e| e.data.len() as u64).sum())?;
        let check = Check {
            host: self,
            who,
            db,
            kind,
            is_personal,
            now,
            view,
            rules: self.tenant.directory()?.rules_at(HEAD),
            batch: first_entries(&entries),
        };
        let is_peer = self.is_server(&who.device_signing_key);
        let (mut ack, mut good) = (Ack::default(), vec![]);
        for mut e in entries {
            if let Some((class, why)) = check.before_known(&e, &purges) {
                ack.rejected.push(rejected(e, class, &why));
                continue;
            }
            // A guest learns nothing about what others wrote.
            let tells = |m: &&EntryMeta| !who.is_guest() || same_key(&m.created_by_public_key, &who.device_signing_key);
            if let Some(stored) = known.get(&e.meta.id).filter(tells) {
                ack.receipts.push(stored.clone());
                continue;
            }
            let keeps = self.keeps_receipt(&e.meta, db);
            // A client's is replaced. That of a server says since when an entry counts.
            if is_peer && !keeps && e.meta.receipt_time().is_some() {
                let why = "carries a witness receipt that is not verifiable against a trusted server";
                ack.rejected.push(rejected(e, Class::Signature, why));
                continue;
            }
            let judged_at = e.meta.received_at.filter(|_| keeps).unwrap_or(now);
            if let Some((class, why)) = check.refuse(&e, judged_at, keeps, &good)? {
                ack.rejected.push(rejected(e, class, &why));
                continue;
            }
            if !keeps && e.meta.is_versioned() && !same_key(&e.meta.created_by_public_key, &self.witness.public_pem) {
                self.witness.stamp(&mut e.meta, db, now);
            }
            ack.receipts.push(e.meta.clone());
            good.push(e);
        }
        if check.view.guest.is_some() {
            self.guests.desk.save()?;
        }
        store.lock().unwrap().put(&good)?;
        if db == DIRECTORY_DB && !good.is_empty() {
            self.purge(&mut purges)?;
        }
        if is_personal && kind == Kind::Docs && !good.is_empty() {
            self.purge_personal(&mut purges, db)?;
        }
        Ok(ack)
    }

    /// Documents that must not come back.
    pub(crate) fn purged_docs(&self, db: &str) -> HashSet<String> {
        self.purges.lock().unwrap().of(db)
    }
    /// Another server's entries are in a store. They may ask to erase something.
    pub(crate) fn after_pull(&self, db: &str, kind: Kind) -> Result<()> {
        *self.stored.lock().unwrap() = None;
        if kind != Kind::Docs {
            return Ok(());
        }
        let mut purges = self.purges.lock().unwrap();
        if db == DIRECTORY_DB {
            self.purge(&mut purges)?;
        } else if self.tenant.owner_of(db)?.is_some() {
            self.purge_personal(&mut purges, db)?;
        }
        Ok(())
    }

    /// Another server that this one trusts; its receipts count here.
    fn is_server(&self, key: &str) -> bool {
        self.logins.servers.read().unwrap().iter().any(|s| same_key(&s.signing_key, key))
    }
    /// A receipt of this server or of one it trusts stays; any other is replaced.
    fn keeps_receipt(&self, m: &EntryMeta, db: &str) -> bool {
        let by = m.received_by_public_key.as_deref().unwrap_or_default();
        let trusted = same_key(by, &self.witness.public_pem) || self.is_server(by);
        trusted && m.verify_witness(db)
    }

    /// Carries out what administrators asked to erase.
    fn purge(&self, purges: &mut Purges) -> Result<()> {
        let mut did = false;
        for asked in self.tenant.purge_requests()? {
            let (request, db, docs) = (asked.doc, asked.request.db_id, asked.request.doc_ids);
            if purges.is_done(&request) || mindoodb_core::validate::database_id(&db).is_err() {
                continue;
            }
            // Written down first, so that nobody can bring the documents back.
            purges.add(&db, &docs)?;
            for doc in docs.iter().filter(|d| !Purges::is_request(&db, d)) {
                self.erase(&db, doc)?;
            }
            purges.finish(request)?;
            did = true;
        }
        if did {
            // Attachments another document used may be free now.
            for (db, doc) in purges.all() {
                self.erase(&db, &doc)?;
            }
        }
        Ok(())
    }
    /// Carries out what the owner of a personal database asked to erase there.
    fn purge_personal(&self, purges: &mut Purges, db: &str) -> Result<()> {
        let store = self.store(db, Kind::Docs)?;
        let mut asked = vec![];
        {
            let (store, mut after) = (store.lock().unwrap(), PURGE_REQUEST_PREFIX.to_string());
            loop {
                let ids = store.doc_ids(&after, 500)?;
                let Some(last) = ids.last() else { break };
                after.clone_from(last);
                let more = after.starts_with(PURGE_REQUEST_PREFIX);
                for id in ids.into_iter().filter(|id| id.starts_with(PURGE_REQUEST_PREFIX) && !purges.is_done(&format!("{db}/{id}"))) {
                    asked.extend(store.doc_entries(&id)?.into_iter().find(|e| e.meta.entry_type == "doc_create"));
                }
                if !more {
                    break;
                }
            }
        }
        for request in asked {
            let Some(docs) = self.asked_to_purge(&request) else { continue };
            let docs: Vec<String> = docs.into_iter().filter(|d| !d.starts_with(PURGE_REQUEST_PREFIX)).collect();
            purges.add(db, &docs)?;
            docs.iter().try_for_each(|d| self.erase(db, d))?;
            purges.finish(format!("{db}/{}", request.meta.doc_id))?;
        }
        Ok(())
    }
    fn asked_to_purge(&self, request: &Entry) -> Option<Vec<String>> {
        asked_to_purge(&self.tenant.decrypt(&request.data, &request.meta.decryption_key_id).ok()?)
    }
    /// How many documents and senders of internal mail are remembered for a store.
    pub fn mail_counters(&self, db: &str, kind: Kind) -> (usize, usize) {
        self.mail.lock().unwrap().get(&(db.to_string(), kind)).map_or((0, 0), Counters::sizes)
    }
    pub(crate) fn erase(&self, db: &str, doc: &str) -> Result<()> {
        let (docs, files) = (self.store(db, Kind::Docs)?, self.store(db, Kind::Attachments)?);
        {
            let mut files = files.lock().unwrap();
            let mut docs = docs.lock().unwrap();
            mindoodb_core::store::purge(&mut docs, &mut files, doc)?;
        }
        *self.stored.lock().unwrap() = None;
        Ok(())
    }
}

fn first_entries(entries: &[Entry]) -> HashMap<String, Entry> {
    let created = entries.iter().filter(|e| e.meta.entry_type == "doc_create");
    created.map(|e| (e.meta.doc_id.clone(), e.clone())).collect()
}

type Why = Option<(Class, String)>;

fn rejected(e: Entry, class: Class, why: &str) -> Rejected {
    let gap = if why.starts_with(':') { "" } else { " " };
    Rejected { reason: format!("Entry {}{gap}{why}", e.meta.id), id: e.meta.id, class }
}

struct Check<'a> {
    host: &'a Host,
    who: &'a Token,
    db: &'a str,
    kind: Kind,
    is_personal: bool,
    now: i64,
    view: View,
    rules: mindoodb_core::access::Rules,
    /// New documents of this request: their first entries are not stored yet.
    batch: HashMap<String, Entry>,
}

impl Check<'_> {
    /// Holds for entries the server has as well.
    fn before_known(&self, e: &Entry, purges: &Purges) -> Why {
        if self.view.seen.is_revoked(&e.meta) {
            return Some((Class::RevokedKey, "carries a revoked decryptionKeyId and may not be pushed".into()));
        }
        let purged = purges.has(self.db, &e.meta.doc_id);
        purged.then(|| (Class::Purged, "belongs to a purged document and may not be pushed".into()))
    }

    /// `keeps`: it has the receipt of a server that is trusted here. `good`: entries of
    /// this request that are accepted already.
    fn refuse(&self, e: &Entry, judged_at: i64, keeps: bool, good: &[Entry]) -> Result<Why> {
        let (m, tenant) = (&e.meta, &self.host.tenant);
        let author = m.created_by_public_key.as_str();
        let directory = tenant.directory()?;
        let no = |class, why: &str| Ok(Some((class, why.to_string())));
        let by_join_server = self.db == JOIN_REQUESTS_DB && directory.is_join_server(author);
        let mut write = builtin::Write {
            db: self.db,
            op: &m.entry_type,
            doc: &m.doc_id,
            signer: author,
            root_admin: tenant.root_admin(),
            is_admin: directory.is_admin_at(author, judged_at),
            by_join_server,
            ..Default::default()
        };
        if self.db == DIRECTORY_DB || self.db == JOIN_REQUESTS_DB {
            if let Some(why) = builtin::refuse(&write) {
                return no(Class::Policy, &format!("denied: {why}"));
            }
        }
        let own = same_key(author, &self.who.device_signing_key);
        let is_guests = if let Some(chat) = self.view.chat() {
            if let Some(why) = self.view.access.as_ref().and_then(|a| a.refuses_write(self.db, &m.doc_id)) {
                return no(Class::Policy, &format!(": {why}"));
            }
            if !own {
                return no(Class::Policy, ": a guest pushes only what it signed");
            }
            // Judged as of now, whatever time the entry claims.
            let now = EntryMeta { received_at: Some(self.now), ..m.clone() };
            if !chat.info.allows(&now, self.db) {
                let prefix = chat.info.admission.chat.as_ref().and_then(|c| c.write_prefix.as_deref()).unwrap_or("none");
                return no(Class::Policy, &format!(": a guest writes only its own documents ({prefix}) under the chat's key"));
            }
            true
        } else if by_join_server || tenant.is_trusted(author)? || self.host.is_server(author) {
            false
        } else {
            // The guest itself pushes it, or a member hands on what a server took from one.
            let dropped = own && self.view.guest.is_some();
            if !dropped && !(keeps && self.db != DIRECTORY_DB && tenant.is_guest_entry(m, self.db)?) {
                return no(Class::UntrustedKey, "was not signed by a trusted user");
            }
            true
        };
        if sha256_hex(&e.data) != m.content_hash {
            return no(Class::Signature, "content hash does not match its payload");
        }
        if self.db != DIRECTORY_DB && m.metadata_signature.is_none() && directory.needs_metadata_signature(self.now) {
            return no(Class::Signature, "must carry a v2 metadata signature (tenant requires v2 as of the configured cutoff)");
        }
        if e.verify().is_err() {
            return no(Class::Signature, "has an invalid author signature");
        }
        let deposit = self.view.access.as_ref().and_then(Access::deposit);
        if let Some(d) = deposit {
            if let Some((class, why)) = self.refuse_deposit(e, d, good)? {
                return Ok(Some((class, format!(": {why}"))));
            }
        }
        if let Some(why) = self.over_quota(e) {
            return no(Class::Policy, &format!(": {why}"));
        }
        if let Some(why) = self.view.access.as_ref().and_then(|a| a.refuses_write(self.db, &m.doc_id)) {
            return no(Class::Policy, &format!(": {why}"));
        }
        if self.is_personal && self.kind == Kind::Docs && m.doc_id.starts_with(PURGE_REQUEST_PREFIX) {
            let access = tenant.db_access(author, self.db)?;
            let asked = self.host.asked_to_purge(e);
            let docs = self.host.store(self.db, Kind::Docs)?;
            let history = |doc: &str| {
                let mut all = docs.lock().unwrap().doc_metas(doc)?;
                all.extend(good.iter().filter(|g| g.meta.doc_id == doc).map(|g| g.meta.clone()));
                Ok(all)
            };
            if let Some(why) = refuse_purge(m, &access, asked.as_deref(), history)? {
                return no(Class::Policy, &format!(": {why}"));
            }
        }
        if deposit.is_some() {
            // The right to drop documents is all it needs.
            return Ok(None);
        }
        let origin = self.origin(e)?;
        if self.db == USER_DIRECTORY_DB {
            // As in the reference, these rules count from now even with an older receipt.
            write.is_admin = directory.is_admin_at(author, self.now);
            write.signer_hash = directory.user_hash_at(author, self.now);
            write.creator_hash = origin.as_ref().and_then(|o| directory.creator_hash_at(&o.author, self.now));
            let doc_hash = if is_personal_doc(&m.doc_id) { None } else { self.named_in(e)? };
            write.doc_hash = doc_hash.as_deref();
            if let Some(why) = builtin::refuse(&write).or_else(|| refuse_peer_device(m)) {
                return no(Class::Policy, &format!("denied by userdirectory invariant: {why}"));
            }
        }
        if is_guests || by_join_server {
            // The ticket or the admission takes the place of the rules. For the server that
            // takes join requests the fixed ones do.
            return Ok(None);
        }
        let created = origin.as_ref().map(|o| (o.author.as_str(), o.at));
        let may = tenant.may_write(&self.rules, e, self.db, created)?;
        if !may.allowed {
            return no(Class::Policy, &format!("denied by Tier 1 policy: {}", may.reason));
        }
        // A file may arrive before its document: then its own author decides.
        let creator = if m.entry_type == "doc_create" { None } else { created };
        if !self.view.seen.is_mine(creator.unwrap_or((author, judged_at))) {
            return no(Class::Policy, "writes into a document outside the principal's read scope");
        }
        Ok(None)
    }

    /// Counts what a guest writes. For everything else that must be fine already.
    fn over_quota(&self, e: &Entry) -> Option<String> {
        let desk = &self.host.guests.desk;
        let (is_new, bytes) = (e.meta.entry_type == "doc_create", e.data.len() as u64);
        match self.view.guest.as_ref()? {
            Guest::Deposit(ticket, limits) => desk.count(ticket, is_new, bytes, limits),
            Guest::Chat(c) => {
                let id = format!("admission:{}", c.info.admission.admission_id);
                desk.count(&id, is_new, bytes, &CHAT_LIMITS).map(|why| why.replace("guest ticket", "guest's admission"))
            }
        }
    }
    /// What someone may drop who reads nothing: new sealed documents of their own.
    fn refuse_deposit(&self, e: &Entry, d: &Deposit, good: &[Entry]) -> Result<Why> {
        let m = &e.meta;
        let no = |why: String| Ok(Some((Class::Policy, why)));
        if !d.doc_ids.is_empty() && !d.doc_ids.iter().any(|p| m.doc_id.starts_with(p)) {
            let all: Vec<String> = d.doc_ids.iter().map(|p| format!("\"{p}\"")).collect();
            return no(format!("deposited document ids must start with {}", all.join(" or ")));
        }
        if m.doc_id.is_empty() || m.decryption_key_id != format!("$sealed:{}", m.doc_id) {
            return no("deposit-only principals may only push documents sealed with their own key ($sealed:<docId>)".into());
        }
        if !same_key(&m.created_by_public_key, &self.who.device_signing_key) {
            return no("deposit-only principals may only push entries they signed themselves".into());
        }
        let is_new = m.entry_type == "doc_create";
        if m.entry_type == "attachment_chunk" {
            if self.kind != Kind::Attachments {
                return no("attachment chunks belong in the attachment store".into());
            }
        } else if !is_new {
            return no(format!("deposit-only principals may only create documents, not push {}", m.entry_type));
        } else {
            let wraps = Block::of(m).map_or(0, |b| b.all_wraps().count());
            if !(1..=d.max_recipients).contains(&wraps) {
                return no(format!("a deposited document needs 1 to {} recipient wraps (has {wraps})", d.max_recipients));
            }
            let docs = self.host.store(self.db, self.kind)?;
            let known = docs.lock().unwrap().has_doc(&m.doc_id)? || good.iter().any(|g| g.meta.doc_id == m.doc_id);
            if known {
                return Ok(Some((Class::Exists, format!("document {} already exists", m.doc_id))));
            }
        }
        let Some(limits) = d.limits else { return Ok(None) };
        let mut mail = self.host.mail.lock().unwrap();
        let counters = mail.entry((self.db.into(), self.kind)).or_default();
        let over = counters.count(limits, &m.doc_id, &m.created_by_public_key, e.data.len() as u64, is_new, self.now);
        Ok(over.map(|why| (Class::Policy, why)))
    }

    /// Who created the entry's document. One that is stored counts more than what
    /// this request claims.
    fn origin(&self, e: &Entry) -> Result<Option<Origin>> {
        // Attachments name their document, which is in the other store.
        let docs = self.host.store(self.db, Kind::Docs)?;
        let stored = docs.lock().unwrap().doc_metas(&e.meta.doc_id)?;
        let of = |m: &EntryMeta, at| Origin { author: m.created_by_public_key.clone(), at };
        if let Some(m) = stored.iter().find(|m| m.entry_type == "doc_create") {
            return Ok(Some(of(m, m.received_at.unwrap_or(m.created_at))));
        }
        Ok(self.new_doc(e).map(|c| of(&c.meta, self.now)))
    }
    fn new_doc(&self, e: &Entry) -> Option<&Entry> {
        self.batch.get(&e.meta.doc_id).filter(|c| c.verify().is_ok())
    }
    /// `username_hash` of a document in the user directory.
    fn named_in(&self, e: &Entry) -> Result<Option<String>> {
        let docs = self.host.store(self.db, Kind::Docs)?;
        let stored = docs.lock().unwrap().doc_entries(&e.meta.doc_id)?.into_iter().find(|e| e.meta.entry_type == "doc_create");
        let first = stored.as_ref().or_else(|| self.new_doc(e));
        let plain = first.and_then(|f| self.host.tenant.decrypt(&f.data, &f.meta.decryption_key_id).ok());
        Ok(plain.and_then(|p| builtin::username_hash(&p).ok()).flatten())
    }
}
