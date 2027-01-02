//! All versions of a document of the directory, without a copy of it for each. The list of members of a group, and the
//! keys that are handed out to people, grow with each person who joins. Kept as a whole for each version they would need
//! memory for the square of their number.
use serde_json::{Map, Value};
use std::sync::Arc;

/// The document after one entry; `data` is None while it is deleted.
#[derive(Clone)]
pub(crate) struct Revision {
    pub at: i64,
    pub data: Option<Value>,
}
/// All of them as a whole.
pub(crate) type Shared = Arc<Vec<Revision>>;

/// What makes the next version of a value.
#[derive(Clone)]
enum Change {
    Set(Value),
    /// By the name of the field. None: it is gone.
    Fields(Vec<(String, Option<Change>)>),
    Items {
        start: usize,
        delete: usize,
        insert: Vec<Value>,
    },
}

/// None if they are the same.
fn diff(old: &Value, new: &Value) -> Option<Change> {
    match (old, new) {
        (Value::Object(a), Value::Object(b)) => {
            let gone = a.keys().filter(|k| !b.contains_key(*k)).map(|k| (k.clone(), None));
            let other = b.iter().filter_map(|(k, v)| {
                let change = a.get(k).map_or_else(|| Some(Change::Set(v.clone())), |old| diff(old, v))?;
                Some((k.clone(), Some(change)))
            });
            let all: Vec<_> = gone.chain(other).collect();
            (!all.is_empty()).then_some(Change::Fields(all))
        }
        (Value::Array(a), Value::Array(b)) => {
            let start = a.iter().zip(b).take_while(|(a, b)| a == b).count();
            let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(a, b)| a == b).count();
            let (delete, insert) = (a.len() - end - start, b[start..b.len() - end].to_vec());
            (delete > 0 || !insert.is_empty()).then_some(Change::Items { start, delete, insert })
        }
        _ => (old != new).then(|| Change::Set(new.clone())),
    }
}
fn apply(to: &mut Value, change: &Change) {
    match change {
        Change::Set(v) => *to = v.clone(),
        Change::Fields(all) => {
            let Value::Object(map) = to else { return };
            let before = map.len();
            let mut gone = 0;
            for (key, change) in all {
                match (change, map.get_mut(key)) {
                    (Some(c), Some(v)) => apply(v, c),
                    (Some(Change::Set(v)), None) => _ = map.insert(key.clone(), v.clone()),
                    (Some(_), None) => {}
                    (None, _) => gone += usize::from(map.shift_remove(key).is_some()),
                }
            }
            // As Automerge lists them, whatever came first.
            if map.len() + gone > before {
                Map::sort_keys(map);
            }
        }
        Change::Items { start, delete, insert } => {
            if let Value::Array(list) = to {
                list.splice(*start..*start + *delete, insert.iter().cloned());
            }
        }
    }
}

#[derive(Clone)]
struct Step {
    at: i64,
    deleted: bool,
    change: Option<Change>,
}

/// Oldest first.
#[derive(Clone, Default)]
pub(crate) struct Versions {
    steps: Vec<Arc<Step>>,
    /// The last one. What it was before if the document is deleted, and null if it never was anything.
    last: Value,
}
impl Versions {
    pub fn push(&mut self, at: i64, data: Option<Value>) {
        let deleted = data.is_none();
        let mut change = None;
        if let Some(new) = data {
            // Most documents have one version. It is not kept twice.
            if let [only] = self.steps.as_mut_slice() {
                if only.change.is_none() && !self.last.is_null() {
                    Arc::make_mut(only).change = Some(Change::Set(self.last.clone()));
                }
            }
            if !self.steps.is_empty() {
                change = diff(&self.last, &new);
            }
            self.last = new;
        } else if let [only] = self.steps.as_mut_slice() {
            if only.change.is_none() && !self.last.is_null() {
                Arc::make_mut(only).change = Some(Change::Set(self.last.clone()));
            }
        }
        self.steps.push(Arc::new(Step { at, deleted, change }));
    }
    /// The first `n`.
    pub fn first(&self, n: usize) -> Self {
        if n >= self.steps.len() {
            return self.clone();
        }
        let mut replay = self.replay();
        (0..n).for_each(|_| _ = replay.next());
        Self { steps: self.steps[..n].to_vec(), last: replay.now }
    }
    pub fn len(&self) -> usize {
        self.steps.len()
    }
    pub fn times(&self) -> impl Iterator<Item = i64> + '_ {
        self.steps.iter().map(|s| s.at)
    }
    pub fn last(&self) -> Option<&Value> {
        self.steps.last().filter(|s| !s.deleted).map(|_| &self.last)
    }
    /// One after the other.
    pub fn replay(&self) -> Replay<'_> {
        Replay { of: self, done: 0, now: Value::Null }
    }
    pub fn each(&self, mut f: impl FnMut(i64, Option<&Value>)) {
        let mut replay = self.replay();
        while let Some((at, deleted, v)) = replay.next() {
            f(at, (!deleted).then_some(v));
        }
    }
    pub fn any(&self, f: impl Fn(&Value) -> bool) -> bool {
        let mut replay = self.replay();
        while let Some((_, deleted, v)) = replay.next() {
            if !deleted && f(v) {
                return true;
            }
        }
        false
    }
    /// Each as a whole, for documents that are short and change rarely.
    pub fn all(&self) -> Vec<Revision> {
        let mut out = vec![];
        self.each(|at, data| out.push(Revision { at, data: data.cloned() }));
        out
    }
    /// What it was at `at`.
    pub fn at(&self, at: i64) -> Option<Value> {
        let n = self.until(at);
        let step = self.steps[..n].last().filter(|s| !s.deleted)?;
        debug_assert!(step.at <= at);
        Some(self.first(n).last)
    }
    /// The last version until `at` of which `f` is true, also if the document was deleted afterwards.
    pub fn latest(&self, at: i64, f: impl Fn(&Value) -> bool) -> Option<Value> {
        let n = self.until(at);
        if n == self.len() && self.last().is_some_and(&f) {
            return Some(self.last.clone());
        }
        let (mut replay, mut found) = (self.replay(), None);
        for _ in 0..n {
            match replay.next() {
                Some((_, false, v)) if f(v) => found = Some(v.clone()),
                _ => {}
            }
        }
        found
    }
    fn until(&self, at: i64) -> usize {
        self.steps.partition_point(|s| s.at <= at)
    }
}

pub(crate) struct Replay<'a> {
    of: &'a Versions,
    done: usize,
    now: Value,
}
impl Replay<'_> {
    /// The time, whether the document is deleted since then, and what it is or was before.
    pub fn next(&mut self) -> Option<(i64, bool, &Value)> {
        let step = self.of.steps.get(self.done)?;
        self.done += 1;
        if self.done == self.of.steps.len() {
            return Some((step.at, step.deleted, &self.of.last));
        }
        if let Some(c) = &step.change {
            apply(&mut self.now, c);
        }
        Some((step.at, step.deleted, &self.now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use automerge::{transaction::Transactable, AutoCommit, AutoSerde, ObjType, ReadDoc, ROOT};
    use serde_json::json;

    fn of(all: &[Option<Value>]) -> Versions {
        let mut out = Versions::default();
        all.iter().enumerate().for_each(|(i, v)| out.push(i as i64 * 10, v.clone()));
        out
    }
    /// Exactly the same, also the order of the fields.
    fn same(v: &Versions, all: &[Option<Value>]) {
        let text = |v: &Option<Value>| v.as_ref().map(Value::to_string);
        let got: Vec<_> = v.all().into_iter().map(|r| text(&r.data)).collect();
        assert_eq!(got, all.iter().map(text).collect::<Vec<_>>());
        for (i, now) in all.iter().enumerate() {
            let at = i as i64 * 10;
            assert_eq!((text(&v.at(at)), text(&v.at(at + 9))), (text(now), text(now)));
            let before = all[..=i].iter().rev().flatten().next().cloned();
            assert_eq!(text(&v.latest(at, |_| true)), text(&before));
        }
        assert!(v.at(-1).is_none() && v.latest(-1, |_| true).is_none());
        assert_eq!(v.last().map(Value::to_string), all.last().and_then(text));
    }

    #[test]
    fn versions() {
        let all = [
            Some(json!({ "a": [1, 2, 3], "m": { "x": 1 } })),
            Some(json!({ "a": [1, 2, 3, 4], "b": null, "m": { "x": 1, "y": [0] } })),
            None,
            None,
            Some(json!({ "a": [1, 3, 4], "m": { "y": [] } })),
            Some(json!({ "a": [1, 3, 4], "m": { "y": [] } })),
            Some(json!({ "a": "text", "m": [] })),
            Some(json!({})),
            Some(json!({ "0": 1.0, "a": [5, 5, 5] })),
            Some(json!({ "0": 1, "a": [5, 5] })),
            None,
        ];
        for n in 0..=all.len() {
            same(&of(&all[..n]), &all[..n]);
            same(&of(&all).first(n), &all[..n]);
            // More comes after only some of them.
            let mut more = of(&all).first(n);
            all[n..].iter().enumerate().for_each(|(i, v)| more.push((n + i) as i64 * 10, v.clone()));
            same(&more, &all);
        }
        let deleted_first = [None, Some(json!({ "a": 1 })), None];
        same(&of(&deleted_first), &deleted_first);
    }

    /// The fields have the order in which Automerge has them, so what is made of a version is the same text.
    #[test]
    fn of_automerge() {
        let (mut am, mut all, mut x) = (AutoCommit::new(), vec![], 7u64);
        let mut next = |n: u64| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 33) % n
        };
        let list = am.put_object(ROOT, "list", ObjType::List).unwrap();
        for i in 0..300 {
            let key = format!("{}", (b'a' + next(26) as u8) as char);
            match next(5) {
                0 => am.put(ROOT, key, i).unwrap(),
                1 if key != "list" => _ = am.delete(ROOT, key),
                2 if am.length(&list) > 0 => am.delete(&list, next(am.length(&list) as u64) as usize).unwrap(),
                _ => am.insert(&list, next(am.length(&list) as u64 + 1) as usize, next(3)).unwrap(),
            }
            all.push((next(10) > 0).then(|| serde_json::to_value(AutoSerde::from(&am)).unwrap()));
        }
        same(&of(&all), &all);
    }

    #[test]
    fn a_long_list_is_kept_once() {
        let mut v = Versions::default();
        let all: Vec<Value> = (0..1000).map(|i| json!(format!("member {i}"))).collect();
        (1..=all.len()).for_each(|n| v.push(n as i64, Some(json!({ "members": all[..n], "name": "all" }))));
        let inserted = |c: &Change| match c {
            Change::Fields(f) => f.iter().all(|(_, c)| matches!(c, Some(Change::Items { insert, .. }) if insert.len() == 1)),
            _ => false,
        };
        assert!(v.steps[1..].iter().all(|s| s.change.as_ref().is_some_and(inserted)));
        assert_eq!(v.at(500).unwrap()["members"].as_array().unwrap().len(), 500);
    }
}
