//! What every `Backend` has to do: SQLite in a file, encrypted in a directory and in memory, the
//! one without SQLite, one behind a link and one of single files answer the same after the same random changes.
use mindoodb_core::entry::{Entry, EntryMeta};
use mindoodb_core::sqlite::Key;
use mindoodb_core::store::{
    Backend, Cursor, FileBackend, Host, Link, MemoryBackend, MemoryStores, RemoteStores, ScanFilter, SqliteBackend, Stores,
};
use mindoodb_core::tenant::Kind;
use mindoodb_core::time::{TimeBasis, Until};
use serde_json::json;

mod common;
use common::*;

const TYPES: [&str; 6] = ["doc_create", "doc_change", "doc_snapshot", "doc_delete", "doc_undelete", "attachment_chunk"];

/// The same numbers in each run, so that a failure can be repeated.
struct Numbers(u64);
impl Numbers {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % n as u64) as usize
    }
}
fn entry(r: &mut Numbers) -> Entry {
    let (n, content) = (r.below(60), r.below(20));
    // Some are large enough to become a file.
    let data = vec![content as u8; if content % 5 == 0 { 70_000 } else { content * 10 }];
    let mut meta = json!({
        "entryType": TYPES[n % 6], "id": format!("e{n}"), "contentHash": format!("hash{content}"), "docId": format!("doc{}", n % 7),
        "dependencyIds": [], "createdAt": 1000 + n as i64 % 9, "createdByPublicKey": "k", "decryptionKeyId": "default",
        "signature": "", "originalSize": data.len(), "encryptedSize": data.len(),
    });
    if n % 2 == 0 {
        meta["entryVersion"] = json!(1);
    }
    if n % 4 == 0 {
        meta["receivedAt"] = json!(1003 + n as i64 % 5);
    }
    Entry { meta: serde_json::from_value(meta).unwrap(), data }
}
/// Everything that can be asked, as text.
fn answers(b: &dyn Backend, r: &mut Numbers) -> Vec<String> {
    let mut out = vec![];
    let mut say = |what: &str, a: String| out.push(format!("{what}: {a}"));
    let metas = |all: &[EntryMeta]| json!(all).to_string();
    say("last_order", b.last_order().to_string());
    say("notes", format!("{:?} {:?}", b.metas_starting("a").unwrap(), b.meta("b1").unwrap()));
    say("all_ids", format!("{:?}", b.all_ids().unwrap()));
    say("count", format!("{} {:?} {:?}", b.count().unwrap(), b.stats().unwrap(), b.sizes().unwrap()));
    let some: Vec<String> = (0..60).step_by(1 + r.below(4)).map(|n| format!("e{n}")).collect();
    let mut present: Vec<String> = b.present(&some).unwrap().into_iter().collect();
    present.sort();
    say("present", format!("{present:?}"));
    for id in &some {
        let e = b.get(id).unwrap().map(|e| (json!(e.meta).to_string(), e.data.len(), e.data.first().copied()));
        assert_eq!(e.as_ref().map(|e| &e.0), b.get_meta(id).unwrap().map(|m| json!(m).to_string()).as_ref());
        say("get", format!("{e:?}"));
    }
    for d in 0..8 {
        let d = &format!("doc{d}");
        let mut replay = b.replay_ids(d).unwrap();
        replay.sort();
        say("replay_ids", format!("{replay:?} {}", b.count_changes(d).unwrap()));
        say("has_doc", format!("{} {:?}", b.has_doc(d).unwrap(), b.doc_place(d).unwrap()));
        let entries = b.doc_entries(d).unwrap();
        say("doc_entries", metas(&entries.into_iter().map(|e| e.meta).collect::<Vec<_>>()));
        say("doc_ids", format!("{:?}", b.doc_ids(d, r.below(5)).unwrap()));
    }
    let after = r.below(b.last_order() as usize + 1) as i64;
    say("changed_docs", format!("{:?}", b.changed_docs(after, None).unwrap()));
    // In parts it is the same.
    let (mut parts, mut at, limit) = (vec![], Some(after), 1 + r.below(20));
    while let Some(after) = at {
        let (part, next) = b.changed_part(after, limit).unwrap();
        parts.extend(part);
        assert!(next.is_none_or(|n| n > after));
        at = next;
    }
    assert_eq!(parts, b.changed_docs(after, None).unwrap());
    let (mut places, limit) = (vec![], 1 + r.below(4));
    loop {
        let part = b.places(places.last().map_or("", |(id, _): &(String, i64)| id), limit).unwrap();
        if part.is_empty() {
            break;
        }
        places.extend(part);
    }
    let mut all = b.changed_docs(0, None).unwrap();
    all.sort();
    assert_eq!(places, all);
    assert!(b.gaps().unwrap().is_none_or(|g| g == b.last_order() - b.count().unwrap()));
    for basis in [TimeBasis::Author, TimeBasis::Trusted] {
        let until = Until { before: 1000 + r.below(10) as i64, basis };
        say("changed_docs until", format!("{until:?} {:?}", b.changed_docs(after, Some(until)).unwrap()));
    }
    let filters = [
        ScanFilter::default(),
        ScanFilter { doc_id: Some("doc3".into()), ..Default::default() },
        ScanFilter { entry_types: vec!["doc_create".into(), "doc_snapshot".into()], ..Default::default() },
        ScanFilter { created_from: Some(1002), created_until: Some(1006), ..Default::default() },
    ];
    for f in &filters {
        // One that is in front of the entry with this order, or behind it.
        let id = ["", "\u{7f}"][r.below(2)].into();
        let mut at = (r.below(3) > 0).then_some(Cursor { receipt_order: after, id });
        let limit = r.below(6);
        for _ in 0..3 {
            let p = b.scan(at.as_ref(), limit, f).unwrap();
            say("scan", format!("{at:?} {limit} {} {:?} {}", metas(&p.entries), p.next, p.more));
            at = p.next;
        }
    }
    let json = b.scan_json(None, 5).unwrap();
    say("scan_json", format!("{:?}", json.iter().map(|j| serde_json::from_str::<serde_json::Value>(j).unwrap()).collect::<Vec<_>>()));
    out
}

#[test]
fn all_backends_do_the_same() {
    mindoodb_core::clock::fix(Some(1005));
    let dir = Dir::new("backends");
    std::fs::create_dir_all(&dir.0).unwrap();
    for seed in 0..12 {
        let open_file = || SqliteBackend::open(dir.0.join(format!("{seed}.db")), None).unwrap();
        let open_dir = || SqliteBackend::open_dir(dir.0.join(format!("{seed}")), Some(&Key::new([7; 32]))).unwrap();
        let open_files = || FileBackend::open(dir.0.join(format!("{seed}-files"))).unwrap();
        let mut all: [Box<dyn Backend>; 6] = [
            Box::new(MemoryBackend::default()),
            Box::new(SqliteBackend::in_memory().unwrap()),
            Box::new(open_file()),
            Box::new(open_dir()),
            remote(),
            Box::new(open_files()),
        ];
        let mut r = Numbers(seed);
        for step in 0..40 {
            let entries: Vec<Entry> = (0..r.below(12)).map(|_| entry(&mut r)).collect();
            let ids: Vec<String> = (0..r.below(6)).map(|_| format!("e{}", r.below(60))).collect();
            let (what, at) = (r.below(12), 2000 + step);
            let done: Vec<String> = all
                .iter_mut()
                .map(|b| match what {
                    0..=5 => format!("{:?}", b.put(&entries.iter().collect::<Vec<_>>()).unwrap()),
                    6 | 7 => {
                        let mut metas: Vec<EntryMeta> = ids.iter().filter_map(|id| b.get_meta(id).unwrap()).collect();
                        metas.dedup_by_key(|m| m.id.clone());
                        metas.iter_mut().for_each(|m| m.received_at = Some(at));
                        format!("{:?}", b.replace(metas).unwrap())
                    }
                    8 | 9 => format!("{:?}", b.delete(&ids).unwrap()),
                    10 => {
                        ids.iter().for_each(|id| b.set_meta(&id.replace('e', "a"), &at.to_string()).unwrap());
                        b.set_meta("b1", id_or(&ids)).unwrap();
                        format!("{:?}", b.delete_meta("a1").unwrap())
                    }
                    _ if step % 5 == 0 => {
                        let before = b.epoch().unwrap();
                        b.clear().unwrap();
                        format!("{}", before != b.epoch().unwrap())
                    }
                    _ => String::new(),
                })
                .collect();
            assert!(done.iter().all(|d| *d == done[0]), "seed {seed}, step {step}: {what} {done:?}");
            if step == 20 {
                // They also keep it.
                let epochs = [2, 3, 5].map(|i| all[i].epoch().unwrap());
                [2, 3, 5].iter().for_each(|i| all[*i] = Box::new(MemoryBackend::default()));
                (all[2], all[3], all[5]) = (Box::new(open_file()), Box::new(open_dir()), Box::new(open_files()));
                assert_eq!([2, 3, 5].map(|i| all[i].epoch().unwrap()), epochs);
            }
            let state = r.0;
            let mut expected = vec![];
            for (i, b) in all.iter().enumerate() {
                r.0 = state;
                let got = answers(&**b, &mut r);
                if i == 0 {
                    expected = got;
                } else if let Some((a, b)) = expected.iter().zip(&got).find(|(a, b)| a != b) {
                    panic!("seed {seed}, step {step}, backend {i}\n{a}\n{b}");
                }
            }
        }
    }
    mindoodb_core::clock::fix(None);
}
/// The host is in the same process, but everything becomes bytes in between.
fn remote() -> Box<dyn Backend> {
    struct Near(Host);
    impl Link for Near {
        fn call(&self, request: &[u8]) -> anyhow::Result<Vec<u8>> {
            Ok(self.0.answer(request))
        }
    }
    let host = Near(Host::new(|_| Ok(Box::new(MemoryStores))));
    RemoteStores::connect(std::sync::Arc::new(host), "t").unwrap().open("db", Kind::Docs).unwrap()
}
fn id_or(ids: &[String]) -> &str {
    ids.first().map_or("none", |s| s)
}
