//! Navigators move through a view like through a plain tree.
mod view_tree;
use mindoodb_core::view::{Column, Entry, EntryId, Navigator, Order, Read, TotalMode, View, VIEW};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use view_tree::*;

fn view(docs: &[Doc], v: Variant) -> View<'static> {
    let mut view = v.builder().build().unwrap();
    added(docs).iter().for_each(|c| _ = view.apply(c).unwrap());
    view
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    All,
    Categories,
    Documents,
    Checked,
    Below,
}
const MODES: [Mode; 5] = [Mode::All, Mode::Categories, Mode::Documents, Mode::Checked, Mode::Below];
fn cursor(docs: &[Doc], v: Variant, m: Mode) -> Cursor {
    let tree = Tree::new(docs, v);
    Cursor {
        top: if m == Mode::Below { tree.below(&["Projekte"]) } else { 0 },
        tree,
        at: None,
        categories: m != Mode::Documents,
        documents: m != Mode::Categories,
        check: if m == Mode::Checked { |s| is_shown(s.is_category, &s.id, &s.path) } else { all },
        closed: none,
        selected: Default::default(),
    }
}
fn nav(view: &View, m: Mode) -> Navigator {
    let mut n = match m {
        Mode::All => view.nav(),
        Mode::Categories => view.nav().categories_only(),
        Mode::Documents => view.nav().documents_only(),
        Mode::Checked => view.nav().with_check(|e| is_shown(e.is_category, &e.id, &e.path)),
        Mode::Below => view.nav().from_category("Projekte"),
    };
    n.expand_all();
    n
}
fn both(v: Variant, m: Mode) -> (Cursor, Navigator, View<'static>) {
    let (docs, v) = (v.docs(), v);
    let view = view(&docs, v);
    (cursor(&docs, v, m), nav(&view, m), view)
}
fn variants() -> Vec<Variant> {
    [vec![PLAIN], mixed()].concat()
}
fn parts(path: &[&str]) -> Vec<Value> {
    path.iter().map(|p| json!(p)).collect()
}
/// Open to the second level, without these.
fn close(nav: &mut Navigator, paths: &[&[&str]]) {
    nav.collapse_all();
    nav.expand_to_level(1);
    for p in paths {
        let e = nav.find_category_at(&parts(p)).unwrap();
        e.into_iter().for_each(|e| nav.collapse(&e.entry_id()));
    }
}
fn is_closed(s: &Seen) -> bool {
    // The level wins over what was closed.
    s.level > 1
}

#[test]
fn walks_the_whole_view() {
    for v in variants() {
        for m in MODES {
            let (mut tree, mut nav, _) = both(v, m);
            let forward = walk(&mut nav, true);
            assert!(forward.len() > 10, "{m:?}");
            assert_same(&forward, &tree.walk(true), &format!("{v:?} {m:?}"));
            let mut back = walk(&mut nav, false);
            assert_same(&back, &tree.walk(false), &format!("{v:?} {m:?}"));
            back.reverse();
            assert_eq!(back, forward);
        }
    }
}

#[test]
fn follows_random_moves() {
    for v in variants() {
        for m in MODES {
            let (mut tree, mut nav, _) = both(v, m);
            close(&mut nav, &[&["Ärger"], &["alpha"], &["Projekte", "Beta"]]);
            tree.closed = is_closed;
            for d in v.docs().iter().step_by(7) {
                nav.select(&d.entry_id());
                tree.selected.insert(d.entry_id());
            }
            let mut r = Random::new(7);
            assert_eq!(nav.first().unwrap(), tree.first());
            for i in 0..400 {
                let name = STEPS[r.below(9)];
                let moved = tree.step(name);
                assert_eq!(step(&mut nav, name), moved, "{v:?} {m:?} {i} {name}");
                assert_eq!(nav.current().unwrap().map(|e| seen(&e)), tree.current(), "{v:?} {m:?} {i} {name}");
                if !moved && r.next() < 0.5 {
                    tree.first();
                    nav.first().unwrap();
                }
            }
        }
    }
}

#[test]
fn reads_pages_like_single_steps() {
    for v in variants() {
        for m in MODES {
            let (mut tree, mut nav, _) = both(v, m);
            close(&mut nav, &[]);
            tree.closed = is_closed;
            for forward in [true, false] {
                let expected = tree.walk(forward);
                for size in [1, 7, 64] {
                    let read = |count, with_current| Read { count, backwards: !forward, with_current, ..Read::default() };
                    let mut out = vec![];
                    if if forward { nav.first() } else { nav.last() }.unwrap() {
                        out.extend(all_seen(&nav.read(read(1, true)).unwrap()));
                        loop {
                            let page = nav.read(read(size, false)).unwrap();
                            out.extend(all_seen(&page));
                            if page.len() < size {
                                break;
                            }
                        }
                    }
                    assert_same(&out, &expected, &format!("{v:?} {m:?} {forward} {size}"));
                }
            }
        }
    }
}

#[test]
fn goes_to_positions_and_finds_categories() {
    for v in variants() {
        let (mut tree, mut nav, _) = both(v, Mode::All);
        let entries = tree.walk(true);
        for s in entries.iter().step_by(13) {
            let place = s.position.iter().map(usize::to_string).collect::<Vec<_>>().join(".");
            assert_eq!(nav.at(&place).unwrap().map(|e| seen(&e)).as_ref(), Some(s));
            for forward in [true, false] {
                tree.at = tree.tree.at(&s.position);
                let mut expected = vec![s.clone()];
                while expected.len() < 30 && tree.go(forward) {
                    expected.extend(tree.current());
                }
                assert!(nav.go_to(&place).unwrap());
                let page = nav.read(Read { count: 30, backwards: !forward, with_current: true, ..Read::default() }).unwrap();
                assert_same(&all_seen(&page), &expected, &place);
            }
        }
        for no in ["99", "1.99", "1.1.999", "0", "", "1.x"] {
            assert!(!nav.go_to(no).unwrap(), "{no}");
            assert_eq!(nav.at(no).unwrap(), None);
        }
        let paths: [&[&str]; 9] = [
            &["Inbox"],
            &["Ärger", "2022"],
            &["Projekte", "Beta", "Q2"],
            &["Projekte", "Beta", "Q1", "2023"],
            &["Zebra", "2099"],
            &["nope"],
            &["Inbox", "nope"],
            &["Projekte", "Alpha"],
            &["Archiv", "2024"],
        ];
        for path in paths {
            let below = tree.tree.below(path);
            let expected = Some(&tree.tree.0[below].seen).filter(|s| s.path.len() == path.len()).cloned();
            assert_eq!(nav.find_category_at(&parts(path)).unwrap().map(|e| seen(&e)), expected, "{path:?}");
            assert_eq!(nav.find_category(&path.join("\\")).unwrap().map(|e| seen(&e)), expected, "{path:?}");
        }
        assert_eq!(nav.find_category_at(&[]).unwrap(), None);
        assert_eq!(nav.find_category_at(&[json!("")]).unwrap().unwrap().value, "");
        assert!(nav.find_category_at(&[json!(null)]).unwrap().unwrap().value.is_null());
    }
}

#[test]
fn selects_and_opens() {
    let docs = PLAIN.docs();
    let (mut tree, mut n, view) = both(PLAIN, Mode::All);
    n.select_all();
    for d in docs.iter().enumerate().filter(|(i, _)| i % 3 != 0).map(|(_, d)| d) {
        n.deselect(&d.entry_id());
    }
    // The second origin has some of the same ids.
    let left = |s: &Seen| s.is_category || docs.iter().step_by(3).any(|d| d.id == s.id && d.origin == s.origin);
    let expected: Vec<Seen> = tree.walk(true).into_iter().filter(left).collect();
    let selected: Vec<Seen> = n.forward().selected_only().map(|e| seen(&e.unwrap())).collect();
    assert_same(&selected, &expected, "selected");
    let mut back: Vec<Seen> = n.backward().selected_only().map(|e| seen(&e.unwrap())).collect();
    back.reverse();
    assert_same(&back, &expected, "back");
    let mut other = nav(&view, Mode::All);
    other.set_selection(n.selection().unwrap().clone());
    n.first().unwrap();
    let page = |n: &mut Navigator| {
        n.first().unwrap();
        all_seen(&n.read(Read { count: 1000, selected_only: true, with_current: true, ..Read::default() }).unwrap())
    };
    assert_same(&page(&mut other), &expected, "other");

    // With the categories they are in.
    let mut n = nav(&view, Mode::All);
    let some: Vec<EntryId> = docs.iter().skip(4).step_by(11).map(Doc::entry_id).collect();
    some.iter().for_each(|id| n.select_with_categories(id));
    let whole = tree.walk(true);
    let is_in = |s: &Seen| !s.is_category && some.contains(&EntryId::new(&s.origin, &s.id));
    let around = |s: &Seen| s.is_category && whole.iter().any(|d| is_in(d) && d.position.starts_with(&s.position));
    let expected: Vec<Seen> = whole.iter().filter(|s| is_in(s) || around(s)).cloned().collect();
    assert_same(&page(&mut n), &expected, "around");

    // Closed, and single ones open.
    let mut n = view.nav();
    assert_eq!(walk(&mut n, true).len(), tree.tree.0[0].children.len());
    let open = [json!(["Inbox"]), json!(["Inbox", 2022]), json!(["Projekte"]), json!(["Projekte", "Beta"]), json!([null])];
    for path in &open {
        let e = n.find_category_at(path.as_array().unwrap()).unwrap().unwrap();
        assert!(!n.is_expanded(&e));
        n.expand(&e.entry_id());
        assert!(n.is_expanded(&e));
    }
    tree.closed = |s| {
        let open = [json!(["Inbox"]), json!(["Inbox", 2022]), json!(["Projekte"]), json!(["Projekte", "Beta"]), json!([null])];
        !open.contains(&json!(s.path))
    };
    assert_same(&walk(&mut n, true), &tree.walk(true), "n");
    assert_same(&walk(&mut n, false), &tree.walk(false), "n");
    let mut other = view.nav();
    other.set_expansion(n.expansion().clone());
    assert_same(&walk(&mut other, true), &tree.walk(true), "other");
    // Open to a level: whatever else is closed.
    for level in 1..4 {
        let mut n = view.nav();
        n.expand_to_level(level);
        assert_eq!(n.expand_level(), level);
        tree.closed = [none, |s: &Seen| s.level > 1, |s: &Seen| s.level > 2, |s: &Seen| s.level > 3][level];
        assert_same(&walk(&mut n, true), &tree.walk(true), "n");
    }
}

#[test]
fn lists_children() {
    for v in variants() {
        let (mut tree, mut nav, _) = both(v, Mode::All);
        let children = |t: &Tree, n: usize| t.0[n].children.iter().map(|c| t.0[*c].seen.clone()).collect::<Vec<_>>();
        assert_eq!(all_seen(&nav.children(None).unwrap()), children(&tree.tree, 0));
        let categories: Vec<Seen> = tree.walk(true).into_iter().filter(|s| s.is_category).collect();
        assert!(categories.len() > 30);
        for s in categories {
            let own = nav.at(&s.position.iter().map(usize::to_string).collect::<Vec<_>>().join(".")).unwrap().unwrap();
            assert_eq!(all_seen(&nav.children(Some(&own)).unwrap()), children(&tree.tree, tree.tree.at(&s.position).unwrap()));
        }
    }
}

// ts: SqlViewNavigator › filters children by key like the tree
#[test]
fn lists_children_by_their_values() {
    let (_, mut nav, _) = both(PLAIN, Mode::All);
    let names = |l: Vec<Arc<Entry>>| l.iter().map(|e| e.path.last().unwrap().clone()).collect::<Vec<_>>();
    let mut top = |a: &str, b: &str| names(nav.children_between(None, true, &json!(a), &json!(b)).unwrap());
    assert_eq!(top("A", "M"), [json!("alpha"), json!("Archiv"), json!("Ärger"), json!("Inbox")]);
    assert_eq!(top("Archiv", "archiv"), [json!("Archiv")]);
    assert_eq!(top("P", "Q"), [json!("Projekte")]);
    assert_eq!(top("z", "a"), [] as [Value; 0]);
    let mut starting = |s| names(nav.children_starting(None, true, s).unwrap());
    // Accents and case do not count.
    assert_eq!(starting("ar"), [json!("Archiv"), json!("Ärger")]);
    assert_eq!(starting("Proj"), [json!("Projekte")]);
    let inbox = nav.find_category("Inbox").unwrap().unwrap();
    let mut years = |a: i64, b: i64| names(nav.children_between(Some(&inbox), true, &json!(a), &json!(b)).unwrap());
    assert_eq!(years(2021, 2023), [json!(2023), json!(2022), json!(2021)]);
    assert_eq!(years(2023, 2021), [] as [Value; 0]);
    let year = nav.find_category("Inbox\\2022").unwrap().unwrap();
    let all = nav.children(Some(&year)).unwrap();
    let subject = |e: &Arc<Entry>| e.text("subject").unwrap();
    let some = nav.children_between(Some(&year), false, &json!("Arzt"), &json!("Masse 9")).unwrap();
    let base = |s: &str| s.to_lowercase().replace('ä', "a").replace('ü', "u").replace('ß', "ss");
    let is_in = |e: &&Arc<Entry>| ("arzt".."masse 9").contains(&base(&subject(e)).as_str());
    assert_eq!(some, all.iter().filter(is_in).cloned().collect::<Vec<_>>());
    assert!(some.len() > 2 && some.len() < all.len());
    let starting = nav.children_starting(Some(&year), false, "Mü").unwrap();
    let expected: Vec<_> = all.iter().filter(|e| base(&subject(e)).starts_with("mu")).cloned().collect();
    assert_eq!(starting, expected);
}

#[test]
fn sorts_ids_like_the_view() {
    for v in variants() {
        let (mut tree, nav, _) = both(v, Mode::Documents);
        let docs = v.docs();
        let some: Vec<EntryId> = docs.iter().step_by(5).map(Doc::entry_id).chain([EntryId::new(FIRST, "missing")]).collect();
        let mut expected: Vec<EntryId> = vec![];
        for s in tree.walk(true) {
            let id = EntryId::new(&s.origin, &s.id);
            if some.contains(&id) && !expected.contains(&id) {
                expected.push(id);
            }
        }
        assert_eq!(nav.sorted(&some).unwrap(), expected, "{v:?}");
    }
}

// ts: SqlViewNavigator › walks below a category like fromCategory / fromEntry in the tree
#[test]
fn starts_below_a_category() {
    let docs = PLAIN.docs();
    let view = view(&docs, PLAIN);
    for path in [vec!["Inbox"], vec!["Ärger", "2022"], vec!["Projekte", "Beta"], vec!["Zebra", "2099"], vec!["nope"]] {
        let mut tree = cursor(&docs, PLAIN, Mode::All);
        tree.top = tree.tree.below(&path);
        let mut nav = view.nav().from_category(&path.join("\\"));
        nav.expand_all();
        assert!(!tree.walk(true).is_empty());
        assert_same(&walk(&mut nav, true), &tree.walk(true), &format!("{path:?}"));
        assert_same(&walk(&mut nav, false), &tree.walk(false), &format!("{path:?}"));
        let mut r = Random::new(11);
        assert_eq!(nav.first().unwrap(), tree.first());
        for i in 0..100 {
            let name = STEPS[r.below(7)];
            assert_eq!(step(&mut nav, name), tree.step(name), "{path:?} {i} {name}");
            assert_eq!(nav.current().unwrap().map(|e| seen(&e)), tree.current(), "{path:?} {i} {name}");
        }
        if let Some(e) = view.nav().find_category(&path.join("\\")).unwrap() {
            let mut nav = view.nav().from_entry(&e);
            nav.expand_all();
            assert_same(&walk(&mut nav, true), &tree.walk(true), &format!("{path:?}"));
        }
    }
}

/// Random changes to what is there.
fn change(round: u32, live: &mut Vec<Doc>, v: Variant) -> Vec<Doc> {
    let mut r = Random::new(100 + round);
    let fresh = docs(30, 200 + round as usize);
    let folders = [json!("Inbox"), json!("Archiv"), json!("Neu"), json!("Projekte\\Gamma"), json!(["Zebra", "Neu"]), json!("")];
    let mut gone = vec![];
    live.retain_mut(|d| {
        let n = r.next();
        if n < 0.06 {
            gone.push(d.clone());
        } else if n < 0.16 {
            let mut new = Doc { id: d.id.clone(), origin: d.origin, ..fresh[r.below(30)].clone() };
            if r.next() < 0.4 {
                new = new.with("folder", folders[r.below(6)].clone());
            }
            *d = v.doc(new);
        }
        n >= 0.06
    });
    let new = fresh[..12].iter().enumerate();
    live.extend(new.map(|(i, d)| v.doc(Doc { id: format!("r{round}-{i}"), origin: if i % 3 == 0 { SECOND } else { FIRST }, ..d.clone() })));
    gone
}

#[test]
fn follows_changes() {
    for v in variants() {
        for m in &MODES[..4] {
            let mut live = v.docs();
            let mut view = view(&live, v);
            let mut old = nav(&view, *m);
            // Closed ones stay closed.
            for path in ["Archiv", "Projekte\\Beta"] {
                let e = old.find_category(path).unwrap().unwrap();
                old.collapse(&e.entry_id());
            }
            for round in 0..8 {
                removed(&change(round, &mut live, v)).iter().for_each(|c| _ = view.apply(c).unwrap());
                added(&live).iter().for_each(|c| _ = view.apply(c).unwrap());
                let mut tree = cursor(&live, v, *m);
                assert_same(&names(walk(&mut nav(&view, *m), true)), &names(tree.walk(true)), &format!("{v:?} {m:?} {round}"));
                tree.closed = |s| s.path == ["Archiv"] || s.path == ["Projekte", "Beta"];
                assert_same(&names(walk(&mut old, true)), &names(tree.walk(true)), &format!("{v:?} {m:?} {round}"));
                assert_same(&names(walk(&mut old, false)), &names(tree.walk(false)), &format!("{v:?} {m:?} {round}"));
            }
        }
    }
}
/// Whose value a category got first depends on the changes: only case and accents differ.
/// A total stays at 0 when the last document with a number is gone.
fn names(mut l: Vec<Seen>) -> Vec<Seen> {
    for s in l.iter_mut().filter(|s| s.is_category) {
        s.values.retain(|k, v| (k == "amount" || k == "price") && *v != 0);
        s.totals.retain(|_, v| *v != 0);
    }
    l
}

#[test]
fn becomes_empty_and_is_filled_again() {
    let docs = PLAIN.docs();
    let (_, mut nav, mut view) = both(PLAIN, Mode::All);
    removed(&docs).iter().for_each(|c| _ = view.apply(c).unwrap());
    assert!(!nav.first().unwrap() && !nav.last().unwrap());
    assert!(nav.children(None).unwrap().is_empty());
    let root = view.root().unwrap();
    assert_eq!((root.descendants(), root.totals.len()), (0, 0));
    added(&docs[..50]).iter().for_each(|c| _ = view.apply(c).unwrap());
    assert_eq!(walk(&mut nav, true), cursor(&docs[..50], PLAIN, Mode::All).walk(true));
}

/// Where it is when what it is at changes.
#[test]
fn stays_where_it_is() {
    let docs = PLAIN.docs();
    for m in [Mode::All, Mode::Documents] {
        let before = cursor(&docs, PLAIN, m).walk(true);
        let documents: Vec<usize> = (0..before.len()).filter(|i| !before[*i].is_category).collect();
        for i in documents.into_iter().skip(13).step_by(97).take(4) {
            let at = &before[i];
            let place = at.position.iter().map(usize::to_string).collect::<Vec<_>>().join(".");
            let own = docs.iter().find(|d| d.id == at.id && d.origin == at.origin).unwrap();
            for edit in ["remove", "move", "insert", "remove all"] {
                let mut view = view(&docs, PLAIN);
                let mut nav = nav(&view, m);
                assert!(nav.go_to(&place).unwrap());
                let mut live = docs.clone();
                let is_own = |d: &Doc| d.id == own.id && d.origin == own.origin;
                match edit {
                    "remove" => live.retain(|d| !is_own(d)),
                    "move" => live.iter_mut().filter(|d| is_own(d)).for_each(|d| *d = d.with("folder", json!("Neu"))),
                    "insert" => live.push(Doc { id: format!("{}~after", own.id), ..own.clone() }),
                    _ => live.retain(|d| {
                        let folders = d.values["folder"].as_array().cloned().unwrap_or_else(|| vec![d.values["folder"].clone()]);
                        !folders.iter().any(|f| f.as_str().unwrap().split('\\').next() == Some(at.path[0].as_str().unwrap_or("")))
                    }),
                }
                let gone: Vec<Doc> = docs.iter().filter(|d| !live.iter().any(|l| l.id == d.id && l.origin == d.origin)).cloned().collect();
                removed(&gone).iter().chain(&added(&live)).for_each(|c| _ = view.apply(c).unwrap());

                let after = cursor(&live, PLAIN, m).walk(true);
                let same = |a: &Seen, b: &Seen| (a.is_category, &a.id, &a.origin, &a.path) == (b.is_category, &b.id, &b.origin, &b.path);
                let mut current = || nav.current().unwrap().map(|e| seen(&e));
                let mut k = match edit {
                    "insert" => {
                        let k = after.iter().position(|s| same(s, at)).unwrap();
                        assert_eq!(current().as_ref(), Some(&after[k]));
                        assert_eq!(after[k + 1].id, format!("{}~after", own.id));
                        k as i64
                    }
                    _ => {
                        assert_eq!(current(), None);
                        // Before it: all that were before it and are still there.
                        let left: Vec<&Seen> = before[..i].iter().filter(|b| after.iter().any(|a| same(a, b))).collect();
                        let last = left.last().map_or(-1, |l| after.iter().position(|s| same(s, l)).unwrap() as i64);
                        // The new category may be right here.
                        let next = after.get((last + 1) as usize).filter(|s| s.path[0] == "Neu" && at.path[0].as_str() > Some("Neu"));
                        if next.is_some() {
                            after.iter().rposition(|s| s.path[0] == "Neu").unwrap() as i64
                        } else {
                            last
                        }
                    }
                };
                for (n, forward) in [true, true, false, false, false, true].into_iter().enumerate() {
                    let expected = after.get((k + if forward { 1 } else { -1 }) as usize);
                    assert_eq!(if forward { nav.next() } else { nav.prev() }.unwrap(), expected.is_some(), "{m:?} {i} {edit} {n}");
                    if expected.is_none() {
                        break;
                    }
                    assert_eq!(nav.current().unwrap().map(|e| seen(&e)).as_ref(), expected, "{m:?} {i} {edit} {n}");
                    k += if forward { 1 } else { -1 };
                    // From a gap the first step leads to one of its sides.
                }
            }
        }
    }
}

// ts: SqlViewNavigator › reads a page in a few queries instead of one per entry
#[test]
fn reads_a_page_with_few_queries() {
    let v = view(&docs(3000, 3), PLAIN);
    let mut nav = v.nav();
    nav.expand_all();
    nav.first().unwrap();
    let before = v.reads();
    assert_eq!(nav.read(Read::next(200)).unwrap().len(), 200);
    assert!(v.reads() - before <= 10, "{}", v.reads() - before);
    // Walking on its own reads ahead, too.
    let before = v.reads();
    assert_eq!(nav.forward().count(), walk(&mut nav, true).len());
    assert!(v.reads() - before < 800, "{}", v.reads() - before);
}

// ts: SqlViewNavigator › pages forwards and backwards like single steps, with collapsed categories and hidden entries
#[test]
fn pages_with_closed_and_hidden_entries() {
    let v = view(&docs(600, 3), PLAIN);
    let prepare = || {
        let mut n = v.nav().with_check(|e| e.is_category || !e.id.ends_with(['3', '7']));
        n.expand_all();
        for f in ["Archiv", "Zebra"] {
            let e = n.find_category(f).unwrap().unwrap();
            n.collapse(&e.entry_id());
        }
        n
    };
    for backwards in [false, true] {
        let single = walk(&mut prepare(), !backwards);
        assert!(single.len() > 50);
        assert!(!single.iter().any(|s| s.id.ends_with('3') || (s.level > 0 && s.path[0] == "Archiv")));
        let mut n = prepare();
        if backwards { n.last() } else { n.first() }.unwrap();
        let mut paged = all_seen(&n.read(Read { count: 1, backwards, with_current: true, ..Read::default() }).unwrap());
        loop {
            let page = n.read(Read { count: 7, backwards, ..Read::default() }).unwrap();
            paged.extend(all_seen(&page));
            if page.len() < 7 {
                break;
            }
        }
        assert_same(&paged, &single, "pages");
    }
}

// ts: SqlViewNavigator › sees changes made between two pages
#[test]
fn sees_changes_between_pages() {
    let all = docs(200, 3);
    let mut v = view(&all, PLAIN);
    let mut nav = v.nav().documents_only();
    nav.expand_all();
    nav.first().unwrap();
    let page = nav.read(Read { count: 5, with_current: true, ..Read::default() }).unwrap();
    let last = page.last().unwrap();
    let new = Doc { id: format!("{}~new", last.id), ..all.iter().find(|d| d.id == last.id).unwrap().clone() };
    added(std::slice::from_ref(&new)).iter().for_each(|c| _ = v.apply(c).unwrap());
    assert_eq!(nav.read(Read::next(1)).unwrap()[0].id, new.id);
}

/// The documents below these categories, each once, and their places.
fn merged(t: &Cursor, paths: &[Vec<&str>]) -> Vec<Seen> {
    let roots: Vec<Vec<usize>> = paths
        .iter()
        .map(|p| &t.tree.0[t.tree.below(p)].seen)
        .zip(paths)
        .filter(|(s, p)| s.path.len() == p.len())
        .map(|(s, _)| s.position.clone())
        .collect();
    let mut all: Vec<&Seen> = t.tree.0.iter().map(|n| &n.seen).filter(|s| !s.is_category).collect();
    all.retain(|s| roots.iter().any(|r| s.position.starts_with(r)));
    // Within one category they are sorted already: compare by the keys of the same order.
    let mut seen = HashMap::new();
    all.retain(|s| seen.insert((&s.origin, &s.id), ()).is_none());
    all.into_iter().cloned().collect()
}
// ts: SqlViewNavigator › `merges like the in-memory merged navigator (${paths.map((p) => p.join("/")).join(", ")})`
// ts: SqlViewMixedLevels › merges the documents of the categories and of their sub-categories like the tree
#[test]
fn merges_categories() {
    let sets = [
        vec![vec!["Inbox"], vec!["Archiv"]],
        vec![vec!["Zebra"]],
        vec![vec!["Ärger"], vec!["nope"], vec!["Inbox"], vec!["alpha"]],
        vec![vec!["Inbox", "2022"], vec!["Archiv"], vec!["Projekte", "Alpha"], vec!["Archiv", "2021"]],
    ];
    for v in variants() {
        let (tree, _, view) = both(v, Mode::All);
        // All documents by subject alone.
        let mut flat = View::of([v.columns()[2].clone()]).build().unwrap();
        added(&v.docs()).iter().for_each(|c| _ = flat.apply(c).unwrap());
        for paths in &sets {
            let below = merged(&tree, paths);
            let ids: Vec<EntryId> = below.iter().map(|s| EntryId::new(&s.origin, &s.id)).collect();
            let sorted = flat.nav().sorted(&ids).unwrap();
            assert!(sorted.len() > 40);
            let mut m = view.merged(paths.iter().map(|p| parts(p)).collect());
            let forward: Vec<_> = m.iter(true, None).unwrap().map(|e| e.unwrap()).collect();
            let of = |l: &[Arc<Entry>]| l.iter().map(|e| e.entry_id()).collect::<Vec<_>>();
            assert_eq!(of(&forward), sorted, "{v:?} {paths:?}");
            for e in &forward {
                // One of its places, and whole.
                assert!(tree.tree.0.iter().any(|n| n.seen == seen(e)), "{e:?}");
            }
            let mut back = of(&m.iter(false, None).unwrap().map(|e| e.unwrap()).collect::<Vec<_>>());
            back.reverse();
            assert_eq!(back, sorted);
            assert_eq!(m.count().unwrap(), sorted.len());
            assert!(m.count_at_most().unwrap() >= sorted.len());

            // Steps from a place in the middle, both ways.
            let k = sorted.len() / 2;
            assert!(m.go_to(&forward[k].place()).unwrap());
            let mut at = k;
            for next in [true, true, false, false, false, true] {
                assert!(if next { m.next() } else { m.prev() }.unwrap());
                at = if next { at + 1 } else { at - 1 };
                assert_eq!(m.current().unwrap().entry_id(), sorted[at]);
            }
            assert!(m.first().unwrap() && !m.prev().unwrap());
            assert_eq!(m.current().unwrap().entry_id(), sorted[0]);
            assert!(m.last().unwrap() && !m.next().unwrap());
            assert_eq!(m.current().unwrap().entry_id(), sorted[sorted.len() - 1]);
            assert_eq!(m.at("1").unwrap(), None);

            // Pages, both ways.
            let (mut out, mut from) = (vec![], None);
            loop {
                let page = m.page(true, from.as_deref(), 17).unwrap();
                out.extend(of(&page.entries));
                from = page.next;
                if from.is_none() {
                    break;
                }
            }
            assert_eq!(out, sorted);
        }
    }
    assert_eq!(VIEW, "virtualview");
}

fn same_rows(view: &View, tree: &[Doc], v: Variant, what: &str) {
    let mut c = Cursor { tree: Tree::new(tree, v), ..cursor(&[], v, Mode::All) };
    let mut n = nav(view, Mode::All);
    assert_same(&walk(&mut n, true), &c.walk(true), what);
}
// ts: SqlViewIndex › builds and maintains the same categories, counts, totals and order as the tree
#[test]
fn stays_like_the_tree() {
    let mut all = docs(300, 5);
    let view = &mut view(&all, PLAIN);
    same_rows(view, &all, PLAIN, "new");
    // Changes a third, removes a tenth, and adds new ones.
    let changed: Vec<Doc> = docs(100, 9).into_iter().enumerate().map(|(i, d)| Doc { id: all[i * 3].id.clone(), ..d }).collect();
    let fresh: Vec<Doc> = docs(40, 11).into_iter().enumerate().map(|(i, d)| Doc { id: format!("n{i}"), ..d }).collect();
    let gone: Vec<Doc> = all.iter().enumerate().filter(|(i, _)| i % 10 == 1).map(|(_, d)| d.clone()).collect();
    let more = [changed, fresh].concat();
    for c in removed(&gone).iter().chain(&added(&more)) {
        view.apply(c).unwrap();
    }
    all.retain(|d| !gone.iter().chain(&more).any(|o| o.id == d.id));
    all.extend(more);
    let (mut c, mut n) = (Cursor { tree: Tree::new(&all, PLAIN), ..cursor(&[], PLAIN, Mode::All) }, nav(view, Mode::All));
    let (rows, expected) = (walk(&mut n, true), c.walk(true));
    let shape = |l: &[Seen]| l.iter().map(|s| (s.id.clone(), s.position.clone(), s.counts, s.totals.clone())).collect::<Vec<_>>();
    assert_eq!(shape(&rows), shape(&expected));
    removed(&all).iter().for_each(|c| assert_eq!(view.apply(c).unwrap().removed, all.len()));
    assert!(walk(&mut nav(view, Mode::All), true).is_empty());
    let root = view.root().unwrap().counts;
    assert_eq!((root.child_categories, root.descendant_categories, root.descendant_documents), (0, 0, 0));
}

// ts: ViewRows › follow the tree order with categories in both directions
// ts: ViewRows › follow backslash categories and views without categories
#[test]
fn orders_in_both_directions() {
    let all = docs(400, 3);
    let nested = all.iter().enumerate().map(|(i, d)| match i {
        i if i % 9 == 0 => d.with("folder", json!(format!("Projekt\\{}", ["Alpha", "beta", ""][i % 3]))),
        i if i % 4 == 0 => d.with("folder", json!(["X", "Y"])),
        _ => d.with("folder", json!("Z")),
    });
    let nested: Vec<Doc> = nested.collect();
    let (up, down) = (Order::Ascending, Order::Descending);
    for (folder, year, subject) in [(up, down, up), (down, up, down), (up, up, up), (down, down, down)] {
        let v = Variant { folder, year, subject, ..PLAIN };
        for docs in [&all, &nested] {
            same_rows(&view(docs, v), docs, v, &format!("{v:?}"));
        }
    }
    // Without categories.
    let mut flat = View::of([Column::sorted("subject", down), Column::total("amount", TotalMode::Sum)]).build().unwrap();
    added(&all).iter().for_each(|c| _ = flat.apply(c).unwrap());
    let rows: Vec<_> = flat.nav().forward().map(|e| e.unwrap()).collect();
    assert_eq!(rows.len(), 400);
    let key = |e: &Entry| (e.values["subject"].as_str().unwrap().to_string(), e.id.clone());
    for (a, b) in rows.iter().map(|e| key(e)).zip(rows.iter().skip(1).map(|e| key(e))) {
        use mindoodb_core::collate::{compare, Collation, Strength};
        let o = match (a.0.is_empty(), b.0.is_empty()) {
            (false, false) => compare(&b.0, &a.0, Collation::default(), Strength::Letters),
            // Empty ones first, as they are last in the other direction.
            (a, b) => b.cmp(&a),
        };
        assert!(o.then_with(|| a.1.cmp(&b.1)).is_lt(), "{a:?} {b:?}");
    }
}
