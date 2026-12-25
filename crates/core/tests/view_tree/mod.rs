//! A view as a plain tree, built again after every change, and the documents to compare
//! it with the real one (reference: `_helpers/asyncNavigatorConformance.ts`).
#![allow(dead_code)]
use mindoodb_core::collate::{self, Collation, Strength};
use mindoodb_core::view::{Change, Column, Entry, EntryId, Navigator, Order, TotalMode, View, ViewBuilder, VIEW};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

pub const FIRST: &str = "conformance";
pub const SECOND: &str = "conformance2";

#[derive(Clone, Debug)]
pub struct Doc {
    pub id: String,
    pub origin: &'static str,
    pub values: Map<String, Value>,
}
impl Doc {
    pub fn with(&self, field: &str, v: Value) -> Self {
        let mut d = self.clone();
        d.values.insert(field.into(), v);
        d
    }
    pub fn entry_id(&self) -> EntryId {
        EntryId::new(self.origin, &self.id)
    }
}
/// The random numbers of the reference.
pub struct Random(f64);
impl Random {
    pub fn new(seed: u32) -> Self {
        Self(f64::from(seed))
    }
    pub fn next(&mut self) -> f64 {
        // As in JavaScript: large products lose their last digits first.
        let n = self.0 * 1103515245.0 + 12345.0;
        self.0 = f64::from((n % 4294967296.0) as u32 & 0x7fffffff);
        self.0 / f64::from(0x7fffffff)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() * n as f64).floor() as usize
    }
}
pub fn docs(count: usize, seed: usize) -> Vec<Doc> {
    let mut r = Random::new(seed as u32);
    let folders = ["Inbox", "Archiv", "Ärger", "Zebra", "alpha", ""];
    let subjects = ["Alter", "Älter", "Ampel", "Arzt", "Ärzte", "Masse", "Maße", "Müller", "Mueller", "zeta", ""];
    let one = |i: usize| {
        let folder = match r.next() < 0.15 {
            true => json!([folders[r.below(6)], folders[r.below(6)]]),
            false => json!(folders[r.below(6)]),
        };
        let mut values = Map::new();
        values.insert("folder".into(), folder);
        values.insert("year".into(), json!(2020 + r.below(5)));
        let subject = format!("{} {}", subjects[r.below(11)], r.below(3));
        values.insert("subject".into(), subject.trim().into());
        values.insert("amount".into(), json!((r.next() * 1000.0).round() / 10.0));
        if !(i + seed).is_multiple_of(9) {
            values.insert("price".into(), json!(((i * 37 + seed) % 200) as f64 / 4.0));
        }
        Doc { id: format!("d{i:04}"), origin: FIRST, values }
    };
    (0..count).map(one).collect()
}
/// Two origins that share ids, and categories within categories.
pub fn contract_docs() -> Vec<Doc> {
    let mut all = docs(300, 1);
    let second = docs(120, 21).into_iter().enumerate().map(|(i, d)| {
        let id = if i % 4 == 0 { d.id } else { format!("e{i:04}") };
        Doc { origin: SECOND, id, ..d }
    });
    let nested = [
        json!("Projekte\\Alpha"),
        json!("Projekte\\Beta\\Q1"),
        json!("Projekte\\Beta\\Q2"),
        json!("Projekte"),
        json!(["Projekte\\Alpha", "Inbox"]),
        json!("Projekte\\Gamma"),
    ];
    let third =
        docs(40, 33).into_iter().enumerate().map(|(i, d)| Doc { id: format!("b{i:04}"), ..d.with("folder", nested[i % 6].clone()) });
    let more: Vec<Doc> = second.chain(third).collect();
    all.extend(more);
    all
}

#[derive(Clone, Copy, Debug)]
pub struct Variant {
    pub folder: Order,
    pub year: Order,
    pub subject: Order,
    pub categories_first: bool,
    /// Categories have documents next to other categories.
    pub mixed: bool,
}
pub const PLAIN: Variant =
    Variant { folder: Order::Ascending, year: Order::Descending, subject: Order::Ascending, categories_first: false, mixed: false };
pub fn mixed() -> Vec<Variant> {
    let orders = [(Order::Ascending, Order::Descending), (Order::Descending, Order::Ascending)];
    let of =
        |categories_first| orders.map(|(year, subject)| Variant { folder: Order::Ascending, year, subject, categories_first, mixed: true });
    [of(false), of(true)].concat()
}
impl Variant {
    pub fn columns(&self) -> Vec<Column> {
        vec![
            Column::category("folder").ordered(self.folder),
            Column::category("year").ordered(self.year),
            Column::sorted("subject", self.subject),
            Column::total("amount", TotalMode::Sum),
            Column::total("price", TotalMode::Average),
        ]
    }
    pub fn builder(&self) -> ViewBuilder<'static> {
        let b = View::of(self.columns());
        if self.categories_first {
            b.categories_first()
        } else {
            b
        }
    }
    pub fn doc(&self, d: Doc) -> Doc {
        if !self.mixed {
            return d;
        }
        let y = d.values["year"].to_string();
        let all = [
            json!(y),
            json!(y),
            json!(format!("{y}\\H1")),
            json!(format!("{y}\\H1\\März")),
            json!(format!("{y}\\H2")),
            json!([y, format!("{y}\\H1")]),
        ];
        let sum: usize = d.id.chars().map(|c| c as usize).sum();
        let pick = sum + (d.values["amount"].as_f64().unwrap() * 10.0).round() as usize;
        d.with("year", all[pick % 6].clone())
    }
    pub fn docs(&self) -> Vec<Doc> {
        contract_docs().into_iter().map(|d| self.doc(d)).collect()
    }
}
/// The changes that add these documents.
pub fn added(docs: &[Doc]) -> Vec<Change> {
    let of = |origin: &str| {
        docs.iter().filter(|d| d.origin == origin).fold(Change::of(origin), |c, d| c.add(&d.id, Value::Object(d.values.clone())))
    };
    [FIRST, SECOND].map(of).into_iter().filter(|c| !c.is_empty()).collect()
}
pub fn removed(docs: &[Doc]) -> Vec<Change> {
    let of = |origin: &str| docs.iter().filter(|d| d.origin == origin).fold(Change::of(origin), |c, d| c.remove(&d.id));
    [FIRST, SECOND].map(of).into_iter().filter(|c| !c.is_empty()).collect()
}

/// What is compared of an entry.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    /// Empty for a category: its id is made up.
    pub id: String,
    pub origin: String,
    pub is_category: bool,
    pub level: usize,
    pub position: Vec<usize>,
    pub path: Vec<Value>,
    pub values: Map<String, Value>,
    pub totals: BTreeMap<String, i64>,
    /// Categories and documents: children, all below, and how many are next to it.
    pub counts: [u64; 5],
}
/// Sums may differ in the last digits, by the order they were added in.
fn micro(n: f64) -> i64 {
    (n * 1e6).round() as i64
}
pub fn seen(e: &Entry) -> Seen {
    let c = &e.counts;
    let mut values = e.values.clone();
    if e.is_category {
        for t in ["amount", "price"] {
            values.get_mut(t).into_iter().for_each(|v| *v = micro(v.as_f64().unwrap()).into());
        }
    }
    assert_eq!(e.is_category, e.origin == VIEW);
    assert_eq!(e.index(), *e.position.last().unwrap());
    if e.is_category {
        assert_eq!(e.path.last(), Some(&e.value));
    }
    Seen {
        id: if e.is_category { String::new() } else { e.id.clone() },
        origin: e.origin.clone(),
        is_category: e.is_category,
        level: e.level,
        position: e.position.clone(),
        path: e.path.clone(),
        values,
        totals: e.totals.iter().map(|(k, v)| (k.clone(), micro(*v))).collect(),
        counts: [c.child_categories, c.child_documents, c.descendant_categories, c.descendant_documents, c.siblings],
    }
}
/// Tells where two lists differ, not all there is.
pub fn assert_same(a: &[Seen], b: &[Seen], what: &str) {
    if let Some(i) = (0..a.len().max(b.len())).find(|i| a.get(*i) != b.get(*i)) {
        panic!("{what}: {i} of {} and {}:\n{:?}\n{:?}", a.len(), b.len(), a.get(i), b.get(i));
    }
}
pub fn all_seen<'e>(l: impl IntoIterator<Item = &'e std::sync::Arc<Entry>>) -> Vec<Seen> {
    l.into_iter().map(|e| seen(e)).collect()
}

pub struct Node {
    pub parent: usize,
    pub children: Vec<usize>,
    pub seen: Seen,
}
/// The first node is the root.
pub struct Tree(pub Vec<Node>);

/// Empty values come last.
fn order(a: &Value, b: &Value, descending: bool) -> Ordering {
    let rank = |v: &Value| match v {
        Value::Number(_) => 0,
        Value::String(s) if !s.is_empty() => 1,
        Value::String(_) => 2,
        _ => 3,
    };
    let o = match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64().unwrap().total_cmp(&b.as_f64().unwrap()),
        (Value::String(a), Value::String(b)) if !a.is_empty() && !b.is_empty() => {
            collate::compare(a, b, Collation::default(), Strength::Letters)
        }
        (a, b) => rank(a).cmp(&rank(b)),
    };
    if descending {
        o.reverse()
    } else {
        o
    }
}
/// An empty text in a list is a category of its own.
fn list(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(l) => l.clone(),
        v if v == "" => vec![Value::Null],
        v => vec![v.clone()],
    }
}
impl Tree {
    pub fn new(docs: &[Doc], v: Variant) -> Self {
        let none = |id: &str, origin: &str, is_category| Seen {
            id: id.into(),
            origin: origin.into(),
            is_category,
            level: 0,
            position: vec![],
            path: vec![],
            values: Map::new(),
            totals: BTreeMap::new(),
            counts: [0; 5],
        };
        let mut t = Self(vec![Node { parent: 0, children: vec![], seen: none("", VIEW, true) }]);
        // Those of the first origin were added first: a category has the value of the first.
        let sorted = [FIRST, SECOND].into_iter().flat_map(|o| docs.iter().filter(move |d| d.origin == o));
        for d in sorted {
            let mut places = HashSet::new();
            for folder in list(&d.values["folder"]) {
                for year in list(&d.values["year"]) {
                    let mut at = 0;
                    for (column, down, v) in
                        [("folder", v.folder == Order::Descending, &folder), ("year", v.year == Order::Descending, &year)]
                    {
                        let parts = match v {
                            Value::String(s) => s.split('\\').map(Value::from).collect(),
                            v => vec![v.clone()],
                        };
                        for p in parts {
                            at = t.category(at, column, p, down);
                        }
                    }
                    if places.insert(at) {
                        let mut s = none(&d.id, d.origin, false);
                        s.values = d.values.clone();
                        t.0.push(Node { parent: at, children: vec![], seen: s });
                        let new = t.0.len() - 1;
                        t.0[at].children.push(new);
                    }
                }
            }
        }
        t.finish(0, v);
        t
    }
    fn category(&mut self, at: usize, column: &str, v: Value, descending: bool) -> usize {
        let same = |c: &&usize| {
            let s = &self.0[**c].seen;
            s.is_category && s.id == column && order(s.path.last().unwrap(), &v, descending) == Ordering::Equal
        };
        if let Some(c) = self.0[at].children.iter().find(same) {
            return *c;
        }
        let mut seen = self.0[at].seen.clone();
        (seen.id, seen.counts, seen.values) = (column.into(), [0; 5], Map::new());
        if !v.is_null() {
            seen.values.insert(column.into(), v.clone());
        }
        seen.path.push(v);
        self.0.push(Node { parent: at, children: vec![], seen });
        let new = self.0.len() - 1;
        self.0[at].children.push(new);
        new
    }
    /// Sorts, counts and adds up what is below.
    fn finish(&mut self, at: usize, v: Variant) {
        let mut children = std::mem::take(&mut self.0[at].children);
        children.sort_by(|a, b| {
            let (a, b) = (&self.0[*a].seen, &self.0[*b].seen);
            let kind = (a.is_category != v.categories_first).cmp(&(b.is_category != v.categories_first));
            if kind != Ordering::Equal {
                return kind;
            }
            let down = |s: &Seen| (if s.id == "year" { v.year } else { v.folder }) == Order::Descending;
            let value = match a.is_category {
                // Categories of a descending column come after those of an ascending one.
                true => down(a).cmp(&down(b)).then_with(|| order(a.path.last().unwrap(), b.path.last().unwrap(), down(a))),
                false => order(&a.values["subject"], &b.values["subject"], v.subject == Order::Descending),
            };
            value.then_with(|| (&a.origin, &a.id).cmp(&(&b.origin, &b.id)))
        });
        for (i, c) in children.iter().enumerate() {
            let above = self.0[at].seen.clone();
            let s = &mut self.0[*c].seen;
            s.level = above.position.len();
            s.position = [above.position, vec![i + 1]].concat();
            if !s.is_category {
                s.path = above.path;
            }
            s.counts[4] = children.len() as u64;
            self.finish(*c, v);
            let s = self.0[*c].seen.clone();
            let up = &mut self.0[at].seen;
            if s.is_category {
                up.counts[0] += 1;
                up.counts[2] += 1 + s.counts[2];
                up.counts[3] += s.counts[3];
                for (k, n) in s.totals {
                    *up.totals.entry(k).or_default() += n;
                }
            } else {
                up.counts[1] += 1;
                up.counts[3] += 1;
                for k in ["amount", "price"] {
                    if let Some(n) = s.values.get(k).and_then(Value::as_f64) {
                        *up.totals.entry(k.into()).or_default() += micro(n);
                    }
                }
            }
        }
        self.0[at].children = children;
        let s = &mut self.0[at].seen;
        if s.is_category {
            s.id.clear();
            if let Some(n) = s.totals.get("amount") {
                s.values.insert("amount".into(), (*n).into());
            }
            if let Some(n) = s.totals.get("price") {
                s.values.insert("price".into(), ((*n as f64 / s.counts[3] as f64).round() as i64).into());
            }
        }
    }
    /// The deepest category on this path.
    pub fn below(&self, path: &[&str]) -> usize {
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), String::from);
        path.iter()
            .try_fold(0, |at, p| {
                let found =
                    self.0[at].children.iter().find(|c| self.0[**c].seen.is_category && text(self.0[**c].seen.path.last().unwrap()) == *p);
                found.copied().ok_or(at)
            })
            .unwrap_or_else(|at| at)
    }
    pub fn at(&self, position: &[usize]) -> Option<usize> {
        position.iter().try_fold(0, |at, p| self.0[at].children.get(p.checked_sub(1)?).copied())
    }
}

/// Moves through a tree step by step.
pub struct Cursor {
    pub tree: Tree,
    pub top: usize,
    pub at: Option<usize>,
    pub categories: bool,
    pub documents: bool,
    pub check: fn(&Seen) -> bool,
    pub closed: fn(&Seen) -> bool,
    pub selected: HashSet<EntryId>,
}
pub fn all(_: &Seen) -> bool {
    true
}
pub fn none(_: &Seen) -> bool {
    false
}
/// Documents ending in 3 or 7 are hidden, and all in Zebra.
pub fn is_shown(is_category: bool, id: &str, path: &[Value]) -> bool {
    is_category || !(id.ends_with(['3', '7']) || path[0] == "Zebra")
}
impl Cursor {
    fn ok(&self, n: usize) -> bool {
        (self.check)(&self.tree.0[n].seen)
    }
    fn wanted(&self, n: usize) -> bool {
        self.ok(n) && if self.tree.0[n].seen.is_category { self.categories } else { self.documents }
    }
    pub fn current(&self) -> Option<Seen> {
        self.at.filter(|n| self.wanted(*n)).map(|n| self.tree.0[n].seen.clone())
    }
    fn child(&self, n: usize, first: bool) -> Option<usize> {
        let mut l: Vec<usize> = self.tree.0[n].children.iter().copied().filter(|c| self.ok(*c)).collect();
        if !first {
            l.reverse();
        }
        l.first().copied()
    }
    fn open_child(&self, n: usize, first: bool) -> Option<usize> {
        (!(self.closed)(&self.tree.0[n].seen)).then(|| self.child(n, first)).flatten()
    }
    fn beside(&self, n: usize, forward: bool) -> Option<usize> {
        let l = &self.tree.0[self.tree.0[n].parent].children;
        let i = l.iter().position(|c| *c == n).unwrap();
        match forward {
            true => l[i + 1..].iter().copied().find(|c| self.ok(*c)),
            false => l[..i].iter().rev().copied().find(|c| self.ok(*c)),
        }
    }
    fn deepest(&self, mut n: usize) -> usize {
        while let Some(c) = self.open_child(n, false) {
            n = c;
        }
        n
    }
    pub fn next(&mut self) -> bool {
        loop {
            let mut to = match self.at {
                None => self.child(self.top, true),
                Some(n) => self.open_child(n, true).or_else(|| self.beside(n, true)),
            };
            while to.is_none() && self.at.is_some_and(|n| self.tree.0[n].parent != self.top) {
                self.at = self.at.map(|n| self.tree.0[n].parent);
                to = self.beside(self.at.unwrap(), true);
            }
            if to.is_none() {
                return false;
            }
            self.at = to;
            if self.wanted(to.unwrap()) {
                return true;
            }
        }
    }
    pub fn prev(&mut self) -> bool {
        let before = self.at;
        while let Some(n) = self.at {
            let up = self.tree.0[n].parent;
            let to = self.beside(n, false).map(|b| self.deepest(b)).or((up != self.top).then_some(up));
            match to {
                Some(to) if self.wanted(to) => {
                    self.at = Some(to);
                    return true;
                }
                Some(to) => self.at = Some(to),
                None => break,
            }
        }
        self.at = before;
        false
    }
    pub fn first(&mut self) -> bool {
        self.at = None;
        self.next()
    }
    pub fn last(&mut self) -> bool {
        self.at = self.child(self.top, false).map(|n| self.deepest(n));
        self.at.is_some_and(|n| self.wanted(n)) || self.prev()
    }
    pub fn go(&mut self, forward: bool) -> bool {
        if forward {
            self.next()
        } else {
            self.prev()
        }
    }
    fn to(&mut self, n: Option<usize>) -> bool {
        self.at = n.or(self.at);
        n.is_some()
    }
    pub fn is_selected(&self) -> bool {
        self.current().is_some_and(|s| !s.is_category && self.selected.contains(&EntryId::new(&s.origin, &s.id)))
    }
    pub fn step(&mut self, name: &str) -> bool {
        let shown = self.at.filter(|n| self.wanted(*n));
        match name {
            "next" => self.next(),
            "prev" => self.prev(),
            "next sibling" => self.to(self.at.map_or_else(|| self.child(self.top, true), |n| self.beside(n, true))),
            "prev sibling" => self.to(self.at.and_then(|n| self.beside(n, false))),
            "parent" => self.to(self.at.map(|n| self.tree.0[n].parent).filter(|p| *p != self.top)),
            "first child" => self.to(shown.and_then(|n| self.child(n, true))),
            "last child" => self.to(shown.and_then(|n| self.child(n, false))),
            "next selected" => std::iter::from_fn(|| self.next().then(|| self.is_selected())).any(|s| s),
            _ => std::iter::from_fn(|| self.prev().then(|| self.is_selected())).any(|s| s),
        }
    }
    pub fn walk(&mut self, forward: bool) -> Vec<Seen> {
        let mut out = vec![];
        let mut on = if forward { self.first() } else { self.last() };
        while on {
            out.push(self.current().unwrap());
            on = self.go(forward);
        }
        out
    }
}
pub const STEPS: [&str; 9] =
    ["next", "prev", "next sibling", "prev sibling", "parent", "first child", "last child", "next selected", "prev selected"];
pub fn step(nav: &mut Navigator, name: &str) -> bool {
    match name {
        "next" => nav.next(),
        "prev" => nav.prev(),
        "next sibling" => nav.next_sibling(),
        "prev sibling" => nav.prev_sibling(),
        "parent" => nav.parent(),
        "first child" => nav.first_child(),
        "last child" => nav.last_child(),
        "next selected" => nav.next_selected(),
        _ => nav.prev_selected(),
    }
    .unwrap()
}
pub fn walk(nav: &mut Navigator, forward: bool) -> Vec<Seen> {
    let entries = if forward { nav.forward() } else { nav.backward() };
    entries.map(|e| seen(&e.unwrap())).collect()
}
