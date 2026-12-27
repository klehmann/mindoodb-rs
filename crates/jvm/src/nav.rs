//! Navigators: places in views that a program moves around in.
use crate::failure::{bad, refused, Code};
use anyhow::Result;
use mindoodb_core::app::{App, Walk};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub struct Nav {
    walk: Walk,
    pub db: String,
    pub design: String,
    /// Who is told about it.
    pub told: Mutex<Vec<String>>,
}
#[derive(Default)]
pub struct Navs {
    last: AtomicU64,
    all: Mutex<HashMap<String, Arc<Nav>>>,
}
impl Navs {
    pub fn get(&self, id: &str) -> Result<Arc<Nav>> {
        let found = self.all.lock().unwrap().get(id).cloned();
        found.ok_or_else(|| refused(Code::NotFound, format!("Unknown navigator: {id}")))
    }
    pub fn remove(&self, id: &str) -> Option<Arc<Nav>> {
        self.all.lock().unwrap().remove(id)
    }
    pub fn clear(&self) {
        self.all.lock().unwrap().clear();
    }
    /// Of one database, or of `sources` if there are some.
    pub fn open(&self, app: &App, p: &Value) -> Result<String> {
        let mut sources = p["sources"].as_array().cloned().unwrap_or_default();
        if sources.is_empty() {
            sources.push(json!({ "db": p["db"] }));
        }
        for s in &mut sources {
            if s["origin"].is_null() {
                s["origin"] = format!("{}/{}#ephemeral", app.tenant().id(), s["db"].as_str().unwrap_or_default()).into();
            }
        }
        let db = sources[0]["db"].as_str().unwrap_or_default().to_string();
        let mut design = p["definition"].clone();
        if !design.is_object() {
            return Err(bad("a view needs a definition"));
        }
        design["sources"] = sources.into();
        let (design, o) = (design.to_string(), &p["navigatorOptions"]);
        let mut how = json!({});
        if o["categoriesOnly"] == true {
            how["only"] = "categories".into();
        } else if o["documentsOnly"] == true {
            how["only"] = "documents".into();
        }
        if let Some(c) = o["fromCategory"].as_str().filter(|c| !c.is_empty()) {
            how["category"] = c.into();
            how["nearest"] = true.into();
        }
        let nav = Nav { walk: app.walk(&db, &design, &how.to_string())?, db, design, told: Mutex::default() };
        if o["expandAll"] == true {
            nav.ask(json!({ "op": "expandAll", "on": true }))?;
        } else if let Some(level) = o["expandLevel"].as_u64() {
            nav.ask(json!({ "op": "expandToLevel", "level": level }))?;
        }
        let id = format!("nav-{}", self.last.fetch_add(1, Ordering::Relaxed) + 1);
        self.all.lock().unwrap().insert(id.clone(), Arc::new(nav));
        Ok(id)
    }
}

fn entry(row: &Value) -> Value {
    if row.is_null() {
        return Value::Null;
    }
    let is_category = row["isCategory"] == true;
    let mut values = row["values"].clone();
    // In the row of a category stand its totals.
    if let (Some(values), Some(totals)) = (values.as_object_mut(), row["totals"].as_object()) {
        for (k, v) in totals {
            values.entry(k).or_insert(v.clone());
        }
    }
    json!({
        "position": row["place"], "level": row["level"], "isCategory": is_category, "isDocument": !is_category,
        "origin": row["origin"], "docId": row["id"], "categoryValue": if is_category { row["value"].clone() } else { Value::Null },
        "columnValues": values, "childCount": row["children"], "descendantCount": row["descendants"], "expanded": row["isOpen"],
    })
}

impl Nav {
    fn ask(&self, op: Value) -> Result<Value> {
        Ok(serde_json::from_str(&self.walk.ask(&op.to_string())?)?)
    }
    pub fn refresh(&self) -> Result<()> {
        self.ask(json!({ "op": "update" })).map(drop)
    }
    /// From the first or the last row on.
    fn read(&self, args: &[Value], backwards: bool, selected_only: bool) -> Result<Value> {
        const MOST: usize = 1000;
        let number = |i: usize, other: usize| args.get(i).and_then(Value::as_i64).map_or(other, |n| n.max(0) as usize);
        let (limit, mut skip) = (number(0, 100), number(1, 0));
        let mut out = vec![];
        if limit == 0 || self.ask(json!({ "op": if backwards { "last" } else { "first" } }))?.is_null() {
            return Ok(json!([]));
        }
        let mut with_current = true;
        while out.len() < limit {
            let count = (limit - out.len()).saturating_add(skip).min(MOST);
            let op =
                json!({ "op": "read", "count": count, "backwards": backwards, "selectedOnly": selected_only, "withCurrent": with_current });
            let rows = self.ask(op)?;
            let rows = rows.as_array().map_or(&[][..], |r| r);
            out.extend(rows.iter().skip(skip).map(entry));
            skip = skip.saturating_sub(rows.len());
            if rows.len() < count {
                break;
            }
            with_current = false;
        }
        Ok(out.into())
    }
    pub fn call(&self, method: &str, args: &[Value]) -> Result<Value> {
        let text = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or_default();
        let one = || json!([{ "origin": text(0), "id": text(1) }]);
        let go = |op: &str| Ok(entry(&self.ask(json!({ "op": op }))?));
        let set = |op: Value| self.ask(op).map(|_| json!({ "ok": true }));
        // Expands or collapses what is at a place.
        let at = |on: bool| {
            let row = self.ask(json!({ "op": "at", "place": text(0) }))?;
            if row.is_null() {
                return Ok(json!({ "ok": true }));
            }
            set(json!({ "op": "expand", "entries": [{ "origin": row["origin"], "id": row["id"] }], "on": on }))
        };
        match method {
            "getCurrentEntry" => go("current"),
            "gotoFirst" => go("first"),
            "gotoLast" => go("last"),
            "gotoNext" => go("next"),
            "gotoPrev" => go("prev"),
            "gotoParent" => go("parent"),
            "gotoFirstChild" => go("firstChild"),
            "gotoLastChild" => go("lastChild"),
            "gotoNextSibling" => go("nextSibling"),
            "gotoPrevSibling" => go("prevSibling"),
            "gotoPos" => Ok(entry(&self.ask(json!({ "op": "goTo", "place": text(0) }))?)),
            "expandAll" => set(json!({ "op": "expandAll", "on": true })),
            "collapseAll" => set(json!({ "op": "expandAll", "on": false })),
            "expandToLevel" => set(json!({ "op": "expandToLevel", "level": args.first().and_then(Value::as_u64).unwrap_or(0) })),
            "expand" => set(json!({ "op": "expand", "entries": one(), "on": true })),
            "collapse" => set(json!({ "op": "expand", "entries": one(), "on": false })),
            "expandPos" => at(true),
            "collapsePos" => at(false),
            "select" => set(json!({ "op": "select", "entries": one(), "on": true, "withCategories": args.get(2) == Some(&true.into()) })),
            "deselect" => set(json!({ "op": "select", "entries": one(), "on": false })),
            "selectAll" => set(json!({ "op": "selectAll", "on": true })),
            "deselectAll" => set(json!({ "op": "selectAll", "on": false })),
            "isSelected" => {
                let (marks, this) = (self.ask(json!({ "op": "selection" }))?, one());
                let is_other = marks["others"].as_array().is_some_and(|all| all.contains(&this[0]));
                Ok(((marks["all"] == true) != is_other).into())
            }
            "refresh" => self.refresh().map(|_| json!({ "ok": true })),
            "readSelected" => self.read(args, false, true),
            "readForward" => self.read(args, false, false),
            "readBackward" => self.read(args, true, false),
            _ => Err(bad(format!("Unsupported navigator method: {method}"))),
        }
    }
}
