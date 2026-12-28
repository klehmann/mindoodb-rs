//! All files of SQLite in one. A browser opens files only with waiting, which SQLite cannot do, so each of them would
//! have to be open all the time; and WebKit has about 250 of them for a whole site, enough for 30 databases.
//!
//! The content is in blocks of one file. Which block belongs to which file is in one of two logs: every change is a
//! record at the end of it, and when it has become long, the other one starts with all there is. After the end of a tab
//! everything is there that was written, as with a file of its own. After a power failure it is what was flushed.
mod vfs;
pub use vfs::{check, install, Drive, Installed};

use anyhow::{bail, ensure, Context, Result};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

/// A real file.
pub trait Disk {
    fn size(&self) -> Result<u64>;
    /// All of it must be there.
    fn read(&self, at: u64, to: &mut [u8]) -> Result<()>;
    fn write(&self, at: u64, data: &[u8]) -> Result<()>;
    fn truncate(&self, size: u64) -> Result<()>;
    /// What was written before this survives a power failure.
    fn flush(&self) -> Result<()>;
}

pub const BLOCK: u64 = 32 * 1024;
/// So many of them may move to the front when it is opened: 32 MB.
const MOVES: usize = 1024;
/// A log gets as long as this, or four times what it started with.
const LOG: u64 = 256 * 1024;
const MAGIC: &[u8] = b"mindoodb drive 1";

#[derive(Default)]
struct File {
    /// Nothing for one that ends with its handle, and of which no log knows.
    name: Option<String>,
    size: u64,
    blocks: Vec<u32>,
    handles: usize,
}
pub(crate) struct Blocks<D> {
    data: D,
    logs: [D; 2],
    /// Which one it writes to, how many there were before, and where it ends.
    log: usize,
    generation: u64,
    end: u64,
    /// How long it was when it started.
    start: u64,
    /// Something could not be written to it. Nothing else may follow then: the other one has to start.
    is_behind: bool,
    files: HashMap<u32, File>,
    names: BTreeMap<String, u32>,
    next: u32,
    /// Behind the last block.
    count: u32,
    free: BTreeSet<u32>,
    /// Free as soon as the log is flushed: until then a power failure brings the file back that had them.
    freed: Vec<u32>,
}

// ---- records

enum Change<'a> {
    Head,
    /// Of what the log starts with. Without it the other log counts.
    Complete,
    New(u32, &'a str),
    Gone(u32),
    Size(u32, u64),
    /// Blocks from a position in the file on, as runs.
    Blocks(u32, u32, &'a [u32]),
    /// The file has so many blocks left.
    Cut(u32, u32),
}
impl Change<'_> {
    fn write(&self, generation: u64, to: &mut Vec<u8>) {
        let start = to.len();
        to.extend([0; 12]);
        let mut n = |v: u32| to.extend(v.to_le_bytes());
        match self {
            Change::Head => {
                n(0);
                to.extend(generation.to_le_bytes());
                to.extend(MAGIC);
            }
            Change::Complete => n(1),
            Change::New(id, name) => {
                n(2);
                n(*id);
                to.extend(name.as_bytes());
            }
            Change::Gone(id) => [3, *id].into_iter().for_each(n),
            Change::Size(id, size) => {
                n(4);
                n(*id);
                to.extend(size.to_le_bytes());
            }
            Change::Blocks(id, at, blocks) => {
                [5, *id, *at].into_iter().for_each(&mut n);
                for run in blocks.chunk_by(|a, b| a + 1 == *b) {
                    n(run[0]);
                    n(run.len() as u32);
                }
            }
            Change::Cut(id, left) => [6, *id, *left].into_iter().for_each(n),
        }
        let len = (to.len() - start - 12) as u32;
        let sum = checksum(generation, &to[start + 12..]);
        to[start..start + 4].copy_from_slice(&len.to_le_bytes());
        to[start + 4..start + 12].copy_from_slice(&sum.to_le_bytes());
    }
}
/// FNV-1a. The generation is in it, so that nothing of an earlier log counts.
fn checksum(generation: u64, data: &[u8]) -> u64 {
    let all = generation.to_le_bytes();
    all.iter().chain(data).fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}
fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}
fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

/// What a log says.
#[derive(Default)]
struct Read {
    generation: u64,
    is_complete: bool,
    files: HashMap<u32, File>,
}
impl Read {
    /// Up to the first record that is not whole. If both logs are complete, power failed before the older one was emptied.
    fn of(log: &impl Disk) -> Result<Option<Self>> {
        let mut data = vec![0; log.size()? as usize];
        log.read(0, &mut data)?;
        let mut me = Self::default();
        match data.get(12..).and_then(|d| u64_at(d, 4)) {
            Some(g) => me.generation = g,
            None => return Ok(None),
        }
        let mut at = 0;
        while let (Some(len), Some(sum)) = (u32_at(&data, at), u64_at(&data, at + 4)) {
            let Some(record) = data.get(at + 12..at + 12 + len as usize) else { break };
            if checksum(me.generation, record) != sum || (at == 0 && !record.ends_with(MAGIC)) {
                break;
            }
            me.take(record).context("the log of the drive is damaged")?;
            at += 12 + len as usize;
        }
        Ok(me.is_complete.then_some(me))
    }
    /// Its checksum is right, so it says what was meant.
    fn take(&mut self, record: &[u8]) -> Option<()> {
        let id = u32_at(record, 4);
        match u32_at(record, 0)? {
            0 => {}
            1 => self.is_complete = true,
            2 => {
                let name = String::from_utf8(record.get(8..)?.to_vec()).ok()?;
                self.files.insert(id?, File { name: Some(name), ..File::default() });
            }
            3 => drop(self.files.remove(&id?)?),
            4 => self.files.get_mut(&id?)?.size = u64_at(record, 8)?,
            5 => {
                let blocks = &mut self.files.get_mut(&id?)?.blocks;
                let mut at = u32_at(record, 8)? as usize;
                for run in record.get(12..)?.chunks(8) {
                    let first = u32_at(run, 0)?;
                    for b in first..first.checked_add(u32_at(run, 4)?)? {
                        if at == blocks.len() {
                            blocks.push(b);
                        }
                        *blocks.get_mut(at)? = b;
                        at += 1;
                    }
                }
            }
            6 => self.files.get_mut(&id?)?.blocks.truncate(u32_at(record, 8)? as usize),
            _ => return None,
        }
        Some(())
    }
}

impl<D: Disk> Blocks<D> {
    pub fn open(data: D, logs: [D; 2]) -> Result<Self> {
        let read = [Read::of(&logs[0])?, Read::of(&logs[1])?];
        let is_new = read.iter().all(Option::is_none);
        // Without a log nobody knows what the blocks are. An empty one is all there is after its very first moments.
        ensure!(!is_new || data.size()? == 0, "the drive has content, but no log that can be read");
        let (log, now) =
            read.into_iter().enumerate().filter_map(|(i, r)| Some((i, r?))).max_by_key(|(_, r)| r.generation).unwrap_or_default();
        let mut me = Self {
            data,
            logs,
            log,
            generation: now.generation,
            end: 0,
            start: 0,
            is_behind: false,
            next: now.files.keys().max().map_or(0, |id| id + 1),
            names: now.files.iter().map(|(id, f)| (f.name.clone().unwrap_or_default(), *id)).collect(),
            files: now.files,
            count: 0,
            free: BTreeSet::new(),
            freed: vec![],
        };
        let mut used = BTreeSet::new();
        for f in me.files.values_mut() {
            // It ended between two records.
            f.size = f.size.min(f.blocks.len() as u64 * BLOCK);
            for b in &f.blocks {
                ensure!(used.insert(*b), "two files have the same block {b}");
            }
        }
        me.count = used.last().map_or(0, |b| b + 1);
        me.free = (0..me.count).filter(|b| !used.contains(b)).collect();
        let there = u64::from(me.count) * BLOCK;
        // A power failure can take the end that nobody flushed. SQLite finds out what that means.
        if me.data.size()? < there {
            me.data.truncate(there)?;
        }
        me.new_log()?;
        me.tighten(MOVES)?;
        Ok(me)
    }

    // ---- the log

    fn note(&mut self, id: u32, changes: &[Change]) -> Result<()> {
        if self.files.get(&id).is_some_and(|f| f.name.is_none()) {
            return Ok(());
        }
        let mut out = vec![];
        changes.iter().for_each(|c| c.write(self.generation, &mut out));
        // What it is about has happened already, so that a new log has it.
        if self.is_behind || self.end > LOG.max(self.start * 4) {
            return self.new_log();
        }
        let done = self.logs[self.log].write(self.end, &out);
        self.is_behind = done.is_err();
        self.end += out.len() as u64;
        done
    }
    /// The other one, with all there is. Until it is complete, this one counts.
    fn new_log(&mut self) -> Result<()> {
        let (log, generation) = (1 - self.log, self.generation + 1);
        let mut out = vec![];
        Change::Head.write(generation, &mut out);
        for (name, id) in &self.names {
            let f = &self.files[id];
            Change::New(*id, name).write(generation, &mut out);
            Change::Blocks(*id, 0, &f.blocks).write(generation, &mut out);
            Change::Size(*id, f.size).write(generation, &mut out);
        }
        Change::Complete.write(generation, &mut out);
        self.logs[log].truncate(0)?;
        self.logs[log].write(0, &out)?;
        (self.log, self.generation) = (log, generation);
        (self.start, self.end, self.is_behind) = (out.len() as u64, out.len() as u64, false);
        self.settle()?;
        // What it says gets out of date from here on.
        self.logs[1 - log].truncate(0)
    }
    fn settle(&mut self) -> Result<()> {
        if self.is_behind {
            return self.new_log();
        }
        self.logs[self.log].flush()?;
        self.free.extend(self.freed.drain(..));
        let before = self.count;
        while self.count > 0 && self.free.remove(&(self.count - 1)) {
            self.count -= 1;
        }
        if self.count < before {
            self.data.truncate(u64::from(self.count) * BLOCK)?;
        }
        Ok(())
    }
    pub fn flush(&mut self) -> Result<()> {
        // In this order: the log must not name what is not there.
        self.data.flush()?;
        self.settle()
    }
    /// Moves the last blocks into gaps, so that what was deleted leaves the device.
    fn tighten(&mut self, most: usize) -> Result<()> {
        let mut last: Vec<(u32, u32, usize)> = vec![];
        for (id, f) in &self.files {
            last.extend(f.blocks.iter().enumerate().map(|(i, b)| (*b, *id, i)));
        }
        last.sort_unstable_by(|a, b| b.cmp(a));
        let mut moves = vec![];
        for (from, id, i) in last.into_iter().take(most) {
            match self.free.first() {
                Some(to) if *to < from => moves.push((id, i, from, self.free.pop_first().context("no gap")?)),
                _ => break,
            }
        }
        if moves.is_empty() {
            return Ok(());
        }
        let mut content = vec![0; BLOCK as usize];
        for (.., from, to) in &moves {
            self.data.read(u64::from(*from) * BLOCK, &mut content)?;
            self.data.write(u64::from(*to) * BLOCK, &content)?;
        }
        self.data.flush()?;
        for (id, i, from, to) in moves {
            self.files.get_mut(&id).context("no such file")?.blocks[i] = to;
            self.freed.push(from);
            self.note(id, &[Change::Blocks(id, i as u32, &[to])])?;
        }
        self.settle()
    }

    // ---- files

    pub fn names(&self) -> Vec<String> {
        self.names.keys().cloned().collect()
    }
    pub fn has(&self, name: &str) -> bool {
        self.names.contains_key(name)
    }
    /// Without a name it is gone when it is closed.
    fn create(&mut self, name: Option<&str>) -> Result<u32> {
        let id = self.next;
        self.next = id.checked_add(1).context("too many files")?;
        self.files.insert(id, File { name: name.map(String::from), ..File::default() });
        if let Some(name) = name {
            self.names.insert(name.into(), id);
            self.note(id, &[Change::New(id, name)])?;
        }
        Ok(id)
    }
    pub fn delete(&mut self, name: &str) -> Result<()> {
        let Some(id) = self.names.get(name).copied() else { return Ok(()) };
        ensure!(self.files[&id].handles == 0, "{name} is open");
        self.names.remove(name);
        self.note(id, &[Change::Gone(id)])?;
        self.freed.extend(self.files.remove(&id).map(|f| f.blocks).unwrap_or_default());
        self.settle()
    }
    fn close(&mut self, id: u32) {
        let Some(f) = self.files.get_mut(&id) else { return };
        f.handles -= 1;
        if f.handles == 0 && f.name.is_none() {
            // No log knows of them.
            self.free.extend(self.files.remove(&id).map(|f| f.blocks).unwrap_or_default());
        }
    }
    fn file(&self, id: u32) -> Result<&File> {
        self.files.get(&id).context("the file is gone")
    }
    /// Pieces that are next to each other on the disk: where, and how much.
    fn pieces(blocks: &[u32], at: u64, len: usize) -> Vec<(u64, usize)> {
        let mut out: Vec<(u64, usize)> = vec![];
        let (mut at, mut left) = (at, len);
        while left > 0 {
            let from = u64::from(blocks[(at / BLOCK) as usize]) * BLOCK + at % BLOCK;
            let n = left.min((BLOCK - at % BLOCK) as usize);
            match out.last_mut() {
                Some((start, len)) if *start + *len as u64 == from => *len += n,
                _ => out.push((from, n)),
            }
            (at, left) = (at + n as u64, left - n);
        }
        out
    }
    fn read(&self, id: u32, at: u64, to: &mut [u8]) -> Result<usize> {
        let f = self.file(id)?;
        let n = f.size.saturating_sub(at).min(to.len() as u64) as usize;
        let mut done = 0;
        for (from, len) in Self::pieces(&f.blocks, at, n) {
            self.data.read(from, &mut to[done..done + len])?;
            done += len;
        }
        Ok(n)
    }
    fn put(&self, blocks: &[u32], at: u64, data: &[u8]) -> Result<()> {
        let mut done = 0;
        for (to, len) in Self::pieces(blocks, at, data.len()) {
            self.data.write(to, &data[done..done + len])?;
            done += len;
        }
        Ok(())
    }
    fn write(&mut self, id: u32, at: u64, data: &[u8]) -> Result<()> {
        let end = at.checked_add(data.len() as u64).context("too large")?;
        let f = self.file(id)?;
        let size = f.size;
        if end <= size {
            return self.put(&f.blocks, at, data);
        }
        let had = f.blocks.len();
        let need = u32::try_from(end.div_ceil(BLOCK)).ok().context("too large")? as usize;
        let mut blocks = self.files.get_mut(&id).map(|f| std::mem::take(&mut f.blocks)).unwrap_or_default();
        while blocks.len() < need {
            blocks.push(self.free.pop_first().unwrap_or_else(|| {
                self.count += 1;
                self.count - 1
            }));
        }
        // What was in the blocks before must not show up in a gap.
        let gap = |me: &Self| {
            let (zeros, mut from) = (vec![0; at.saturating_sub(size).min(BLOCK) as usize], size);
            while from < at {
                let n = (at - from).min(BLOCK) as usize;
                me.put(&blocks, from, &zeros[..n])?;
                from += n as u64;
            }
            me.put(&blocks, at, data)
        };
        let done = gap(self);
        if done.is_err() {
            self.free.extend(blocks.drain(had..));
        }
        let f = self.files.get_mut(&id).context("the file is gone")?;
        f.blocks = blocks;
        done?;
        f.size = end;
        let new = f.blocks[had..].to_vec();
        let size = Change::Size(id, end);
        if new.is_empty() {
            self.note(id, &[size])
        } else {
            self.note(id, &[Change::Blocks(id, had as u32, &new), size])
        }
    }
    fn resize(&mut self, id: u32, size: u64) -> Result<()> {
        let f = self.files.get_mut(&id).context("the file is gone")?;
        if size > f.size {
            return self.write(id, size, &[]);
        }
        let left = size.div_ceil(BLOCK) as usize;
        let rest = f.blocks.split_off(left);
        let is_named = f.name.is_some();
        f.size = size;
        if is_named {
            self.freed.extend(rest);
            self.note(id, &[Change::Size(id, size), Change::Cut(id, left as u32)])
        } else {
            self.free.extend(rest);
            Ok(())
        }
    }
}
