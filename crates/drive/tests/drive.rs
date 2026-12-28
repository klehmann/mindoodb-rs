//! SQLite on the drive, with tabs that end and power that fails at any time.
use anyhow::{bail, Result};
// SQLCipher gets its ciphers from there.
use mindoodb_core as _;
use mindoodb_drive::{install, Disk, Drive, Installed, BLOCK};
use rsqlite_vfs::{OsCallback, VfsResult};
use rusqlite::{Connection, OpenFlags};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone)]
enum Op {
    Write(u64, Vec<u8>),
    Truncate(u64),
    Flush,
}
/// Everything that ever happened to the disks of a computer.
type Journal = Rc<RefCell<Vec<(usize, Op)>>>;
#[derive(Clone)]
struct Fake {
    number: usize,
    now: Rc<RefCell<Vec<u8>>>,
    journal: Journal,
    room: Rc<Cell<Option<u64>>>,
}
fn put(to: &mut Vec<u8>, at: u64, data: &[u8]) {
    let end = at as usize + data.len();
    if to.len() < end {
        to.resize(end, 0);
    }
    to[at as usize..end].copy_from_slice(data);
}
impl Fake {
    fn did(&self, op: Op) -> Result<()> {
        self.journal.borrow_mut().push((self.number, op));
        Ok(())
    }
}
impl Disk for Fake {
    fn size(&self) -> Result<u64> {
        Ok(self.now.borrow().len() as u64)
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result<()> {
        let now = self.now.borrow();
        let Some(from) = now.get(at as usize..at as usize + to.len()) else { bail!("behind the end") };
        to.copy_from_slice(from);
        Ok(())
    }
    fn write(&self, at: u64, data: &[u8]) -> Result<()> {
        if self.room.get().is_some_and(|room| at + data.len() as u64 > room) {
            bail!("no room");
        }
        put(&mut self.now.borrow_mut(), at, data);
        self.did(Op::Write(at, data.to_vec()))
    }
    fn truncate(&self, size: u64) -> Result<()> {
        self.now.borrow_mut().resize(size as usize, 0);
        self.did(Op::Truncate(size))
    }
    fn flush(&self) -> Result<()> {
        self.did(Op::Flush)
    }
}
struct Random(u64);
impl Random {
    fn next(&mut self, below: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % below
    }
}
struct Os(Cell<u64>);
impl OsCallback for Os {
    fn sleep(&self, _: Duration) {}
    fn random(&self, to: &mut [u8]) -> usize {
        for b in to.iter_mut() {
            self.0.set(self.0.get().wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407));
            *b = (self.0.get() >> 33) as u8;
        }
        to.len()
    }
    fn epoch_timestamp_in_ms(&self) -> VfsResult<i64> {
        Ok(0)
    }
}

thread_local! { static COUNT: Cell<u32> = const { Cell::new(0) } }
/// The disks of a computer, and what was on them at first.
#[derive(Clone)]
struct Computer([Fake; 3], [Vec<u8>; 3]);
struct On {
    drive: Drive<Fake>,
    vfs: String,
    installed: Option<Installed>,
}
/// Otherwise SQLite keeps the disks of every computer there ever was: 62 GB after some thousand.
impl Drop for On {
    fn drop(&mut self) {
        // SAFETY: the connections are declared after the computer, so they are closed by now.
        self.installed.take().into_iter().for_each(|i| unsafe { i.end() });
    }
}
impl Computer {
    fn new() -> Self {
        Self::with(Default::default())
    }
    fn with(content: [Vec<u8>; 3]) -> Self {
        let (journal, mut n) = (Journal::default(), 0);
        let disks = content.each_ref().map(|c| {
            n += 1;
            Fake { number: n - 1, now: Rc::new(RefCell::new(c.clone())), journal: journal.clone(), room: Rc::default() }
        });
        Self(disks, content)
    }
    fn start(&self) -> On {
        self.try_start().unwrap()
    }
    fn try_start(&self) -> Result<On> {
        let n = COUNT.with(|c| c.replace(c.get() + 1));
        let vfs = format!("{:?} {n}", std::thread::current().id());
        let [data, a, b] = self.0.clone();
        let (drive, installed) = install(&vfs, data, [a, b], Os(Cell::new(u64::from(n) + 7)), false)?;
        Ok(On { drive, vfs, installed: Some(installed) })
    }
    /// So much has happened so far.
    fn time(&self) -> usize {
        self.0[0].journal.borrow().len()
    }
    /// What is there if it ended at that time. After a power failure any part of what nobody flushed may be there, in
    /// pieces of 4 KB.
    fn ended(&self, time: usize, mut power: Option<&mut Random>) -> Self {
        let journal = self.0[0].journal.borrow();
        let mut content = self.1.clone();
        for (number, disk) in content.iter_mut().enumerate() {
            let mine: Vec<&Op> = journal[..time].iter().filter(|(n, _)| *n == number).map(|(_, op)| op).collect();
            let flushed = mine.iter().rposition(|op| matches!(op, Op::Flush)).unwrap_or(0);
            for (i, op) in mine.into_iter().enumerate() {
                let mut is_there = || i < flushed || power.as_mut().is_none_or(|r| r.next(3) > 0);
                match op {
                    Op::Truncate(size) if is_there() => disk.resize(*size as usize, 0),
                    Op::Write(at, data) => {
                        let mut done = 0;
                        while done < data.len() {
                            let n = (4096 - (*at as usize + done) % 4096).min(data.len() - done);
                            if is_there() {
                                put(disk, at + done as u64, &data[done..done + n]);
                            }
                            done += n;
                        }
                    }
                    _ => {}
                }
            }
        }
        Self::with(content)
    }
    fn len(&self) -> u64 {
        self.0[0].size().unwrap()
    }
    fn room(&self, room: Option<u64>) {
        self.0.iter().for_each(|d| d.room.set(room));
    }
}
impl On {
    fn sqlite(&self, name: &str, setup: &str) -> rusqlite::Result<Connection> {
        let db = Connection::open_with_flags_and_vfs(name, OpenFlags::default(), self.vfs.as_str())?;
        db.execute_batch(&format!("PRAGMA locking_mode=EXCLUSIVE; {setup}"))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS t (k INTEGER PRIMARY KEY, v BLOB)")?;
        Ok(db)
    }
}
const STORE: &str = "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL";
const SAFE: &str = "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL";
const PLAIN: &str = "PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL";
fn rows(db: &Connection) -> Vec<(i64, i64)> {
    let ok: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
    assert_eq!(ok, "ok");
    let mut s = db.prepare("SELECT k, length(v) FROM t ORDER BY k").unwrap();
    let all = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    all.map(Result::unwrap).collect()
}
fn put_row(db: &Connection, k: i64, len: i64) -> rusqlite::Result<usize> {
    db.execute("INSERT OR REPLACE INTO t VALUES (?1, randomblob(?2))", [k, len])
}

#[test]
fn many_databases() {
    let c = Computer::new();
    let on = c.start();
    // All of them open at the same time.
    let all: Vec<_> = (0..400).map(|n| on.sqlite(&format!("/a/{n}/store.db"), STORE).unwrap()).collect();
    for (n, db) in all.iter().enumerate() {
        put_row(db, n as i64, 5000).unwrap();
    }
    // The tab ends: nobody closes anything.
    let next = c.ended(c.time(), Some(&mut Random(1)));
    let again = c.ended(c.time(), None).start();
    for n in [0, 17, 399] {
        assert_eq!(rows(&again.sqlite(&format!("/a/{n}/store.db"), STORE).unwrap()), [(n, 5000)], "{n}");
    }
    assert!(again.drive.has("/a/3/store.db") && again.drive.names().len() >= 400);
    // They did not flush, so something may be missing, but nothing is damaged.
    let next = next.start();
    for n in 0..400 {
        assert!(rows(&next.sqlite(&format!("/a/{n}/store.db"), STORE).unwrap()).len() < 2);
    }
}

#[test]
fn deleted_files_leave_the_device() {
    let c = Computer::new();
    let on = c.start();
    for n in 0..10 {
        let db = on.sqlite(&format!("/{n}"), STORE).unwrap();
        (0..50).for_each(|k| assert_eq!(put_row(&db, k, 50_000).unwrap(), 1));
    }
    let full = c.len();
    let open = on.sqlite("/8", STORE).unwrap();
    assert!(on.drive.delete("/8").is_err(), "it is open");
    drop(open);
    for n in 0..9 {
        on.drive.delete(&format!("/{n}")).unwrap();
        on.drive.delete(&format!("/{n}")).unwrap();
    }
    assert_eq!(on.drive.names(), ["/9"]);
    // The last one moves to the front.
    let again = c.start();
    assert!(c.len() < full / 8, "{} of {full}", c.len());
    assert_eq!(rows(&again.sqlite("/9", STORE).unwrap()).len(), 50);
    assert_eq!(c.len() % BLOCK, 0);
}

#[test]
fn a_full_disk() {
    let c = Computer::new();
    let on = c.start();
    let db = on.sqlite("/a", SAFE).unwrap();
    put_row(&db, 1, 100_000).unwrap();
    for room in [0, 1000, 150_000, 200_000, 400_000, 1_000_000] {
        c.room(Some(room));
        while put_row(&db, 2, 300_000).is_ok() && on.sqlite("/b", SAFE).is_ok() {
            if room == 1_000_000 {
                break;
            }
        }
        c.room(None);
        put_row(&db, 3, room as i64).unwrap();
        let there = rows(&db);
        // Whatever failed, the log knows what is there.
        let again = c.ended(c.time(), Some(&mut Random(room + 1))).start();
        assert_eq!(rows(&again.sqlite("/a", SAFE).unwrap()), there, "{room}");
    }
}

/// Changes to some databases, and a power failure or the end of the tab in between.
fn at_any_time(seed: u64) {
    let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut c = Computer::new();
    type Known = [Vec<(i64, i64)>; 3];
    // Before and after what was going on.
    let mut either: [Known; 2] = Default::default();
    for round in 0..6 {
        let on = c.start();
        let mut dbs: Vec<_> = [SAFE, PLAIN, SAFE].iter().enumerate().map(|(i, s)| on.sqlite(&format!("/{i}"), s).unwrap()).collect();
        let mut known: Known = Default::default();
        for (i, db) in dbs.iter().enumerate() {
            known[i] = rows(db);
            assert!(either.iter().any(|k| k[i] == known[i]), "seed {seed}, round {round}, database {i}: {:?}, not {either:?}", known[i]);
        }
        let mut all = vec![(c.time(), known.clone())];
        for _ in 0..=random.next(30) {
            let i = random.next(3) as usize;
            let (k, len) = (random.next(20) as i64, 1 + random.next(60_000) as i64);
            match random.next(12) {
                0 => {
                    dbs[i].execute("DELETE FROM t WHERE k > ?1", [k]).unwrap();
                    known[i].retain(|(old, _)| *old <= k);
                }
                1 => dbs[i].execute_batch("VACUUM").unwrap(),
                2 if i != 1 => dbs[i].execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap(),
                3 => {
                    // One that has a file of its own for sorting, and does not come through.
                    dbs[i]
                        .execute_batch("PRAGMA cache_size=5; BEGIN; UPDATE t SET v = randomblob(9000); CREATE INDEX x ON t(v); ROLLBACK")
                        .unwrap();
                }
                4 => {
                    dbs.remove(i);
                    on.drive.delete(&format!("/{i}")).unwrap();
                    dbs.insert(i, on.sqlite(&format!("/{i}"), if i == 1 { PLAIN } else { SAFE }).unwrap());
                    known[i].clear();
                }
                _ => {
                    put_row(&dbs[i], k, len).unwrap();
                    known[i].retain(|(old, _)| *old != k);
                    known[i].push((k, len));
                    known[i].sort_unstable();
                }
            }
            all.push((c.time(), known.clone()));
        }
        let (first, last) = (all[0].0, c.time());
        let end = first + random.next((last - first) as u64 + 1) as usize;
        let at = all.iter().rposition(|(time, _)| *time <= end).unwrap();
        either = [all[at].1.clone(), all[(at + 1).min(all.len() - 1)].1.clone()];
        c = if random.next(3) > 0 { c.ended(end, Some(&mut random)) } else { c.ended(end, None) };
    }
}
#[test]
fn whatever_happens_nothing_is_lost() {
    let one = std::env::var("DRIVE_SEED").ok().and_then(|s| s.parse().ok());
    let many = std::env::var("DRIVE_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(200);
    let seeds = one.map_or(0..many, |s: u64| s..s + 1);
    let next = std::sync::atomic::AtomicU64::new(seeds.start);
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| loop {
                let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if seed >= seeds.end {
                    break;
                }
                at_any_time(seed);
            });
        }
    });
}

#[test]
fn damaged_logs() {
    let c = Computer::new();
    let on = c.start();
    put_row(&on.sqlite("/a", SAFE).unwrap(), 1, 10).unwrap();
    // Without them there is no telling what the blocks are.
    c.0[1..].iter().filter(|log| log.size().unwrap() > 0).for_each(|log| log.now.borrow_mut()[20] ^= 1);
    assert!(c.try_start().is_err_and(|e| e.to_string().contains("no log")));
}

/// The tests of the crate that this is built on.
#[test]
fn as_sqlite_expects() {
    let c = Computer::new();
    mindoodb_drive::check(c.0[0].clone(), [c.0[1].clone(), c.0[2].clone()], Os(Cell::new(1))).unwrap();
    assert!(c.start().drive.names().is_empty());
}
