//! How guests sign in, and what the server counts about their tickets
//! (`guest-tickets.json`, same format as the Node server's; reference:
//! `GuestTicketService.ts` and the guest part of `AuthenticationService.ts`).
use crate::config::write_file;
use anyhow::Result;
use mindoodb_core::crypto::unb64;
use mindoodb_core::guests::{Limits, TicketCheck, TicketInfo, TicketMode, MAX_REMEMBERED_DEVICES, MAX_WRONG_PINS};
use mindoodb_core::log;
use mindoodb_core::login::{device_signed, signed_by, Challenges, Denied, Logins, Token, ADMITTED, GUEST};
use mindoodb_core::pin::PinHash;
use mindoodb_core::{now_ms, Tenant};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

const DAY: i64 = 24 * 60 * 60_000;
/// Longer than for members: the ticket is checked with every request anyway.
const TICKET_SESSION: i64 = 12 * 60 * 60_000;
const LOCKED: &str = "locked after too many wrong PINs";
const SPENT: &str = "all uses of the guest ticket are spent";
/// Each check of a PIN takes some 20 MB or more.
const PIN_CHECKS: usize = 2;

/// Where the tickets are.
pub trait Book {
    fn check(&self, key: &str) -> Result<TicketCheck>;
    fn ticket(&self, id: &str) -> Result<Option<TicketInfo>>;
    fn owns(&self, id: &str, key: &str) -> Result<bool>;
}
impl Book for Tenant {
    fn check(&self, key: &str) -> Result<TicketCheck> {
        self.check_ticket(key, now_ms())
    }
    fn ticket(&self, id: &str) -> Result<Option<TicketInfo>> {
        Tenant::ticket(self, id)
    }
    fn owns(&self, id: &str, key: &str) -> Result<bool> {
        self.owns_ticket(id, key)
    }
}

/// A browser that may come back without the PIN.
#[derive(Clone, Serialize, Deserialize)]
struct Device {
    key: String,
    until: i64,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Usage {
    /// Of the PIN that the attempts and devices belong to.
    pin_fingerprint: String,
    failed_pin_attempts: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    locked_at: Option<i64>,
    uses: u64,
    docs: u64,
    bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_used_at: Option<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    devices: Vec<Device>,
}
impl Usage {
    fn is_locked(&self) -> bool {
        self.failed_pin_attempts >= MAX_WRONG_PINS
    }
    fn is_spent(&self, t: &TicketInfo, limits: &Limits) -> bool {
        t.ticket.mode != TicketMode::Deposit && self.uses >= limits.uses
    }
}
/// For the owner of a ticket.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub ticket_id: String,
    pub failed_pin_attempts: u32,
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_at: Option<i64>,
    pub uses: u64,
    pub docs: u64,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<i64>,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Data {
    version: u32,
    tickets: BTreeMap<String, Usage>,
}

/// A sign-in that worked.
#[derive(Clone, Debug, PartialEq)]
pub struct SignedIn {
    pub ticket_id: String,
    pub remembered_until: Option<i64>,
}
/// Why a guest does not get in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NoEntry {
    pub reason: String,
    pub locked: bool,
    pub attempts_left: Option<u32>,
}
impl From<&str> for NoEntry {
    fn from(reason: &str) -> Self {
        Self { reason: reason.into(), locked: reason == LOCKED, attempts_left: None }
    }
}
impl From<String> for NoEntry {
    fn from(reason: String) -> Self {
        Self { reason, ..Default::default() }
    }
}
impl From<anyhow::Error> for NoEntry {
    fn from(e: anyhow::Error) -> Self {
        log!(Warn, "guest sign-in: {e:#}");
        "the guest ticket could not be checked".into()
    }
}

/// Counts wrong PINs, sign-ins and what guests leave.
#[derive(Default)]
pub struct Desk {
    /// None keeps it in memory.
    file: Option<PathBuf>,
    data: Mutex<Data>,
    /// Sign-ins of one ticket run one after the other. Otherwise many at once would get
    /// around the limit for wrong PINs.
    turns: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}
impl Desk {
    pub fn open(file: PathBuf) -> Self {
        // Without the file guests start over. Refusing all of them would be worse.
        let data = std::fs::read(&file).ok().and_then(|b| {
            let read = serde_json::from_slice(&b);
            read.inspect_err(|e| log!(Warn, "{} is damaged ({e}); guest tickets start over", file.display())).ok()
        });
        Self { file: Some(file), data: Mutex::new(data.unwrap_or_default()), ..Default::default() }
    }
    #[track_caller]
    fn data(&self) -> MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn write(&self, data: &mut Data) -> Result<()> {
        data.version = 1;
        let Some(file) = &self.file else { return Ok(()) };
        write_file(file, &serde_json::to_vec_pretty(data)?)
    }
    pub fn save(&self) -> Result<()> {
        self.write(&mut self.data())
    }

    /// Why nobody can sign in with this key now. None if it is no ticket's.
    pub fn check(&self, book: &dyn Book, key: &str) -> Result<Option<Result<(), String>>> {
        let found = book.check(key)?;
        let Some(t) = found.ticket else { return Ok(None) };
        let limits = match found.limits {
            Ok(l) => l,
            Err(why) => return Ok(Some(Err(why))),
        };
        let mut data = self.data();
        let u = usage(&mut data, &t);
        // A browser that is remembered may still come back.
        let remembered = u.devices.iter().any(|d| d.until > now_ms());
        Ok(Some(if u.is_locked() {
            Err(LOCKED.into())
        } else if u.is_spent(&t, &limits) && !remembered {
            Err(SPENT.into())
        } else {
            Ok(())
        }))
    }

    /// `remember`: key of a device that wants to come back without the PIN.
    pub fn sign_in(&self, book: &dyn Book, key: &str, pin: &str, remember: Option<&str>) -> Result<SignedIn, NoEntry> {
        let (first, _) = valid(book, key)?;
        let id = first.ticket.ticket_id;
        let turn = self.turns.lock().unwrap().entry(id.clone()).or_default().clone();
        let done = {
            let _mine = turn.lock().unwrap_or_else(|e| e.into_inner());
            self.sign_in_now(book, key, pin, remember)
        };
        let mut turns = self.turns.lock().unwrap();
        // Two: this one and the map's.
        if Arc::strong_count(&turn) <= 2 {
            turns.remove(&id);
        }
        done
    }
    fn sign_in_now(&self, book: &dyn Book, key: &str, pin: &str, remember: Option<&str>) -> Result<SignedIn, NoEntry> {
        // Again: it may have changed while this waited.
        let (t, limits) = valid(book, key)?;
        let refused = |u: &Usage| match () {
            _ if u.is_locked() => Err(NoEntry::from(LOCKED)),
            _ if u.is_spent(&t, &limits) => Err(SPENT.into()),
            _ => Ok(()),
        };
        refused(usage(&mut self.data(), &t))?;
        let matches = match &t.ticket.pin {
            // For knocking it is optional, because a member decides about the guest.
            None => true,
            Some(_) if pin.is_empty() => return Err("the PIN is required".into()),
            Some(hash) => check_pin(hash, pin).map_err(|_| NoEntry::from("the ticket's PIN could not be checked"))?,
        };
        let now = now_ms();
        let mut data = self.data();
        let u = usage(&mut data, &t);
        if !matches {
            u.failed_pin_attempts += 1;
            let (locked, left) = (u.is_locked(), MAX_WRONG_PINS.saturating_sub(u.failed_pin_attempts));
            u.locked_at = locked.then_some(now);
            self.write(&mut data)?;
            let reason = if locked { "wrong PIN; the ticket is now locked".into() } else { format!("wrong PIN ({left} attempts left)") };
            return Err(NoEntry { reason, locked, attempts_left: Some(left) });
        }
        u.uses += 1;
        u.last_used_at = Some(now);
        let remembered_until = remember.zip(t.ticket.remember_days).map(|(device, days)| {
            let (key, until) = (bare(device), (now + days * DAY).min(t.ticket.expires_at));
            u.devices.retain(|d| d.until > now && d.key != key);
            u.devices.push(Device { key, until });
            let too_many = u.devices.len().saturating_sub(MAX_REMEMBERED_DEVICES);
            u.devices.drain(..too_many);
            until
        });
        self.write(&mut data)?;
        Ok(SignedIn { ticket_id: t.ticket.ticket_id, remembered_until })
    }

    /// Without the PIN, for a device whose signature was checked. Counts as no use.
    pub fn renew(&self, book: &dyn Book, key: &str, device: &str) -> Result<SignedIn, NoEntry> {
        let (t, _) = valid(book, key)?;
        let (now, device) = (now_ms(), bare(device));
        let mut data = self.data();
        let u = usage(&mut data, &t);
        if u.is_locked() {
            // As in the reference, without the mark that the PIN's sign-in sets.
            return Err(LOCKED.to_string().into());
        }
        if t.ticket.remember_days.is_none() {
            return Err("this ticket does not remember devices".into());
        }
        let found = u.devices.iter().find(|d| d.key == device && d.until > now).map(|d| d.until.min(t.ticket.expires_at));
        let Some(until) = found else { return Err("this device is not remembered (enter the PIN)".into()) };
        u.last_used_at = Some(now);
        self.write(&mut data)?;
        Ok(SignedIn { ticket_id: t.ticket.ticket_id, remembered_until: Some(until) })
    }

    /// Whether a guest who signed in may go on.
    pub fn is_active(&self, book: &dyn Book, id: &str, key: &str) -> bool {
        valid(book, key).is_ok_and(|(t, _)| t.ticket.ticket_id == id && !usage(&mut self.data(), &t).is_locked())
    }

    /// Counts an entry, or says why it is too much. `save` writes it down.
    pub fn count(&self, ticket: &str, is_new: bool, bytes: u64, limits: &Limits) -> Option<String> {
        let mut data = self.data();
        let u = data.tickets.entry(ticket.into()).or_default();
        if is_new && u.docs + 1 > limits.docs {
            return Some(format!("the guest ticket allows {} document(s)", limits.docs));
        }
        if u.bytes + bytes > limits.bytes {
            return Some(format!("the guest ticket allows {} bytes in all", limits.bytes));
        }
        u.docs += u64::from(is_new);
        u.bytes += bytes;
        u.last_used_at = Some(now_ms());
        None
    }

    /// Of those tickets that the member with this key owns.
    pub fn status(&self, book: &dyn Book, key: &str, ids: &[String]) -> Result<Vec<Status>> {
        let mut out = vec![];
        for id in ids {
            if !book.owns(id, key)? {
                continue;
            }
            let Some(t) = book.ticket(id)? else { continue };
            let mut data = self.data();
            let u = usage(&mut data, &t);
            out.push(Status {
                ticket_id: id.clone(),
                failed_pin_attempts: u.failed_pin_attempts,
                locked: u.is_locked(),
                locked_at: u.locked_at,
                uses: u.uses,
                docs: u.docs,
                bytes: u.bytes,
                last_used_at: u.last_used_at,
            });
        }
        Ok(out)
    }
}
fn valid(book: &dyn Book, key: &str) -> Result<(TicketInfo, Limits), NoEntry> {
    let found = book.check(key)?;
    let limits = found.limits?;
    Ok((found.ticket.ok_or("unknown guest ticket")?, limits))
}
/// What is known about a ticket. With a new PIN wrong attempts and devices are forgotten.
fn usage<'d>(data: &'d mut Data, t: &TicketInfo) -> &'d mut Usage {
    let print = t.ticket.pin.as_ref().map(PinHash::fingerprint).unwrap_or_default();
    let u = data.tickets.entry(t.ticket.ticket_id.clone()).or_default();
    if u.pin_fingerprint != print {
        *u = Usage { pin_fingerprint: print, failed_pin_attempts: 0, locked_at: None, devices: vec![], ..u.clone() };
    }
    u
}
/// A key without its frame.
fn bare(pem: &str) -> String {
    pem.lines().filter(|l| !l.contains("-----")).flat_map(str::split_whitespace).collect()
}
/// Slow on purpose. Only a few run at a time, so that guests cannot use up the memory.
fn check_pin(hash: &PinHash, pin: &str) -> Result<bool> {
    static RUNNING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());
    struct Place;
    impl Drop for Place {
        fn drop(&mut self) {
            *RUNNING.0.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
            RUNNING.1.notify_one();
        }
    }
    let running = RUNNING.0.lock().unwrap_or_else(|e| e.into_inner());
    *RUNNING.1.wait_while(running, |n| *n >= PIN_CHECKS).unwrap_or_else(|e| e.into_inner()) += 1;
    let _place = Place;
    hash.matches(pin)
}

/// What a guest sends with the signed challenge.
#[derive(Clone, Copy, Debug, Default)]
pub struct Credentials<'a> {
    pub pin: Option<&'a str>,
    /// What the server sends is encrypted for it, as a guest has no grant with a key.
    pub encryption_key: Option<&'a str>,
    /// Key of a device that wants to come back without the PIN.
    pub remember: Option<&'a str>,
    /// Key and signature of one that does.
    pub renew: Option<(&'a str, &'a str)>,
}

/// Sign-in of guests, by ticket or by admission.
#[derive(Default)]
pub struct Reception {
    pub desk: Desk,
    /// The key, and whether it was admitted.
    challenges: Challenges<(String, bool)>,
}
impl Reception {
    pub fn new(desk: Desk) -> Self {
        Self { desk, challenges: Challenges::default() }
    }
    /// None if the key belongs to no guest.
    pub fn challenge(&self, tenant: &Tenant, key: &str, valid_ms: i64) -> Option<Result<String, Denied>> {
        let internal = |e: anyhow::Error| Denied::Failed(e.to_string());
        let check = || -> Result<Option<bool>, Denied> {
            if let Some(state) = self.desk.check(tenant, key).map_err(internal)? {
                return state.map(|()| Some(false)).map_err(|why| Denied::Revoked(format!("Guest ticket: {why}")));
            }
            let a = tenant.check_admission(key, now_ms()).map_err(internal)?;
            match (a.admission, a.refused) {
                (None, _) => Ok(None),
                (_, Some(why)) => Err(Denied::Revoked(format!("Guest: {why}"))),
                _ => Ok(Some(true)),
            }
        };
        let admitted = check().transpose()?;
        Some(admitted.map(|a| self.challenges.issue((key.into(), a), valid_ms)))
    }
    /// Whether a guest has to answer it.
    pub fn is_ours(&self, challenge: &str) -> bool {
        self.challenges.has(challenge)
    }
    /// The answer to the guest, and whether it may come in.
    pub fn authenticate(&self, tenant: &Tenant, logins: &Logins, challenge: &str, signature: &[u8], c: &Credentials) -> (bool, Value) {
        match self.token(tenant, logins, challenge, signature, c) {
            Ok(answer) => (true, answer),
            Err(e) => {
                let mut v = json!({ "success": false, "error": e.reason });
                if e.locked {
                    v["locked"] = true.into();
                }
                if let Some(n) = e.attempts_left {
                    v["remainingPinAttempts"] = n.into();
                }
                (false, v)
            }
        }
    }
    fn token(&self, tenant: &Tenant, logins: &Logins, challenge: &str, signature: &[u8], c: &Credentials) -> Result<Value, NoEntry> {
        let (key, admitted) = self.challenges.take(challenge).map_err(|e| e.to_string())?;
        // First of all: whoever does not have the link learns nothing about the ticket.
        if !signed_by(&key, challenge, signature, &logins.legacy, "sync") {
            return Err("Invalid signature".into());
        }
        if admitted {
            let a = tenant.check_admission(&key, now_ms())?;
            let end = a.admission.filter(|_| a.refused.is_none()).map(|a| (a.end(), a.admission.admission_id));
            let Some((end, id)) = end else { return Err(format!("Guest: {}", a.refused.unwrap_or_default()).into()) };
            let mut t = Token::new(format!("{ADMITTED}{id}"), tenant.id(), &key, logins.token_ms);
            t.guest_admission_id = Some(id);
            return Ok(json!({ "success": true, "token": logins.sign(&t)?, "guestAdmissionExpiresAt": end }));
        }
        let done = self.by_ticket(tenant, &key, challenge, c);
        let done = done.map_err(|e| NoEntry { reason: format!("Guest ticket: {}", e.reason), ..e })?;
        let mut t = Token::new(format!("{GUEST}{}", done.ticket_id), tenant.id(), &key, TICKET_SESSION);
        t.guest_ticket_id = Some(done.ticket_id);
        t.guest_encryption_public_key = c.encryption_key.map(String::from);
        let mut v = json!({ "success": true, "token": logins.sign(&t)? });
        if let Some(until) = done.remembered_until {
            v["guestRememberedUntil"] = until.into();
        }
        Ok(v)
    }
    fn by_ticket(&self, tenant: &Tenant, key: &str, challenge: &str, c: &Credentials) -> Result<SignedIn, NoEntry> {
        let is_key = |k: &str| k.contains("PUBLIC KEY");
        let devices = [c.remember, c.renew.map(|(k, _)| k)];
        if devices.into_iter().flatten().any(|k| !is_key(k)) {
            return Err("invalid device key".into());
        }
        if c.encryption_key.is_some_and(|k| !is_key(k)) {
            return Err("invalid encryption public key".into());
        }
        match (c.pin.unwrap_or_default(), c.renew) {
            ("", Some((device, signature))) => {
                if !unb64(signature).is_ok_and(|s| device_signed(device, challenge, &s)) {
                    return Err("invalid device signature".into());
                }
                self.desk.renew(tenant, key, device)
            }
            (pin, _) => self.desk.sign_in(tenant, key, pin, c.remember),
        }
    }
    /// Whether the guest with this token may still go on.
    pub fn is_active(&self, tenant: &Tenant, t: &Token) -> bool {
        let key = &t.device_signing_key;
        if let Some(id) = &t.guest_ticket_id {
            return self.desk.is_active(tenant, id, key);
        }
        let holds = |id: &String| {
            let a = tenant.check_admission(key, now_ms()).ok()?;
            Some(a.refused.is_none() && a.admission?.admission.admission_id == *id)
        };
        t.guest_admission_id.as_ref().and_then(holds).unwrap_or(false)
    }
}
