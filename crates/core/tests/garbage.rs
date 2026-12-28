//! What comes from other machines or was typed in, damaged at random: it may be refused, but nothing may panic or take long.
//! `GARBAGE_SECONDS=60` looks longer, `GARBAGE_SEED=7` elsewhere.
mod common;
use mindoodb_core::expr::{self, Context};
use mindoodb_core::{bloom, collate, crypto, framing, fulltext, guest_link, invitations, join, names, purge, rescue, rpc, uri, value};
use serde_json::{json, Value};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

struct Dice(u64);
impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
    fn damage(&mut self, seeds: &[Vec<u8>], pieces: &[&str]) -> Vec<u8> {
        let mut b = seeds[self.below(seeds.len())].clone();
        for _ in 0..1 + self.below(6) {
            let at = self.below(b.len() + 1);
            match self.below(7) {
                0 => b.truncate(at),
                1 if at < b.len() => b[at] ^= 1 << self.below(8),
                2 if at < b.len() => drop(b.remove(at)),
                3 => {
                    let end = at + self.below(b.len() - at + 1).min(20);
                    let part = b[at..end].to_vec();
                    let to = self.below(b.len() + 1);
                    b.splice(to..to, part);
                }
                4 if at + 4 <= b.len() => {
                    b[at..at + 4].copy_from_slice(&[[0u8; 4], [255; 4], [0, 0, 0, 1], [127, 255, 255, 255]][self.below(4)])
                }
                5 => {
                    let other = &seeds[self.below(seeds.len())];
                    let from = self.below(other.len() + 1);
                    b.truncate(at);
                    b.extend_from_slice(&other[from..]);
                }
                _ => {
                    let piece = pieces[self.below(pieces.len())].as_bytes();
                    b.splice(at..at, piece.iter().copied());
                }
            }
        }
        b
    }
}

const PIECES: &[&str] = &[
    "ä",
    "😀",
    "\u{0}",
    "\u{301}",
    "ß",
    "İ",
    "\"",
    "\\",
    "&#x",
    "&",
    ";",
    "<",
    ">",
    "<!--",
    "(",
    ")",
    "=>",
    "-",
    ".",
    "/",
    "%",
    "e999",
    "99999999999999999999",
    "-9223372036854775808",
    "NaN",
    "null",
    "{",
    "[",
    "=",
];

fn seeds(s: &[&str]) -> Vec<Vec<u8>> {
    s.iter().map(|s| s.as_bytes().to_vec()).collect()
}
/// Runs `f` on damaged seeds for its part of the time, and says for which input it panicked or was slow.
fn try_out(name: &str, seeds: &[Vec<u8>], f: impl Fn(&[u8])) {
    let env = |k: &str, d: f64| std::env::var(k).ok().and_then(|s| s.parse().ok()).unwrap_or(d);
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15 ^ env("GARBAGE_SEED", 1.0) as u64);
    let until = Instant::now() + Duration::from_secs_f64(env("GARBAGE_SECONDS", 1.0));
    let (mut n, mut bad) = (0u64, vec![]);
    while Instant::now() < until && bad.len() < 5 {
        let input = dice.damage(seeds, PIECES);
        let start = Instant::now();
        let fine = catch_unwind(AssertUnwindSafe(|| f(&input))).is_ok();
        if !fine || start.elapsed() > Duration::from_secs(1) {
            bad.push(format!("{} {:?}", if fine { "slow" } else { "panic" }, String::from_utf8_lossy(&input)));
        }
        n += 1;
    }
    println!("{name}: {n} inputs");
    assert!(bad.is_empty(), "{name}:\n{}", bad.join("\n"));
}
fn text(b: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(b)
}

#[test]
fn formulas() {
    let s = seeds(&[
        r#"v.eq(v.field("status"), "open")"#,
        r#"v.and(v.gt(v.field("a.b"), 1.5e3), v.not(v.in(v.field("x"), ["a", "ä", null, true])))"#,
        r#"v.let({ a: v.add(1, 2), b: v.left(v.field("t"), 3) }, ({ a, b }) => v.concat(a, "-", b))"#,
        r#"v.if(v.contains(v.lower(v.field("title")), "😀x"), v.right(v.field("title"), 2), v.datePart("month", v.field("d")))"#,
    ]);
    let doc =
        json!({ "status": "open", "a": { "b": 2 }, "t": "a😀ä\u{301}", "title": "İ😀x", "d": "2026-01-31T10:20:30Z", "x": [1, "a", null] });
    try_out("formulas", &s, |b| {
        if let Ok(e) = expr::parse(&text(b)) {
            let _ = e.eval(&Context::of(&doc));
            let again = expr::format(&e);
            assert_eq!(expr::parse(&again).map(|e| expr::format(&e)).ok().as_ref(), Some(&again), "written differently the second time");
        }
    });
}
#[test]
fn html() {
    let s = seeds(&[
        "<p>a &amp; b</p><script>x</script><div style=\"display:none\">c<br/></div>&#x1F600;&#65;",
        "<!-- a --><table><tr><td>1<td>2</table><style>p{}</style>text",
    ]);
    try_out("html", &s, |b| {
        fulltext::html_to_text(&text(b));
        fulltext::looks_like_html(&text(b));
    });
}
#[test]
fn frames_and_packets() {
    let mut whole = vec![];
    framing::put_json(&mut whole, &json!({ "a": 1 })).unwrap();
    framing::put_chunk(&mut whole, b"payload");
    let mut packet = vec![];
    for part in [
        "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAGb9ECWmEzf6FQbrBZ9w7lshQhqowtrbLDFw4rXAxZuE=\n-----END PUBLIC KEY-----",
        "message",
        "signature",
    ] {
        packet.extend((part.len() as u32).to_le_bytes());
        packet.extend(part.as_bytes());
    }
    try_out("frames", &[whole, packet], |b| {
        let mut r = framing::Reader(b);
        while let Ok(Some(_)) = r.next_chunk() {}
        let _ = crypto::check_packet(b);
    });
}
#[test]
fn links() {
    let content = json!({ "v": 1, "tenantId": "acme", "username": "CN=Ben/O=Acme", "signingPublicKey": "x", "encryptionPublicKey": "y" });
    let link = uri::encode("join-request", &content).unwrap();
    let s = seeds(&[
        &link,
        "mdb://join-response/eyJ2IjoxfQ",
        "https://haven.mindoodb.com/#invite=v1.abc.def",
        "iroh:endpointabcdefghijklmnop234567",
        "mdbr1-abcdef_12",
        "v1;srv=https%3A%2F%2Fx.de;t=acme;i=1",
    ]);
    try_out("links", &s, |b| {
        let t = text(b);
        let _ = (uri::decode(&t), join::JoinRequest::from_uri(&t), join::JoinResponse::from_uri(&t), purge::PurgeRequest::from_uri(&t));
        let _ =
            (invitations::InvitationLink::parse(&t), guest_link::GuestLink::decode(&t), rescue::find_package(&t), rpc::Locator::parse(&t));
        let _ = uri::decode_key_distribution(&t);
    });
    // The damage inside of the content, which base64 hides from the one above.
    try_out("contents of links", &seeds(&[&content.to_string()]), |b| {
        let inner = String::from_utf8_lossy(b);
        if let Ok(v @ Value::Object(_)) = serde_json::from_str(&inner) {
            for kind in ["join-request", "join-response", "purge-request"] {
                if let Ok(link) = uri::encode(kind, &v) {
                    let _ = (
                        join::JoinRequest::from_uri(&link),
                        join::JoinResponse::from_uri(&link),
                        purge::PurgeRequest::from_uri(&link),
                        uri::decode_key_distribution(&link),
                    );
                }
            }
        }
    });
}
#[test]
fn small_things() {
    let s = seeds(&[
        "2026-01-31T10:20:30.123Z",
        "-000001-01-01T00:00:00Z",
        "5mb",
        "1.5kb",
        "CN=Anna Smith/OU=a/O=Acme",
        "*/O=Acme",
        "Straße 12 😀",
    ]);
    try_out("times, sizes, names", &s, |b| {
        let t = text(b);
        if let Some(ms) = value::parse_iso(&t) {
            value::iso(ms);
        }
        let _ = (framing::size(&t), names::parse(&t));
        // Any character at all: this one comes from the first bytes of the text.
        let n = b.iter().take(4).fold(0u32, |n, b| n.wrapping_mul(31).wrapping_add(*b as u32)) % 0x11_0000;
        let odd: String = t.chars().chain(char::from_u32(n)).collect();
        for c in ["de", "da", "sv"].map(collate::Collation::of) {
            for s in [collate::Strength::Letters, collate::Strength::Accents, collate::Strength::Case] {
                collate::key(&odd, c, s);
            }
        }
    });
}
#[test]
fn filters() {
    let mut b = bloom::Bloom::new(10);
    b.insert("a");
    try_out("filters", &[serde_json::to_vec(&b.into_summary()).unwrap()], |b| {
        if let Some(f) = serde_json::from_slice(b).ok().and_then(|s| bloom::Bloom::from_summary(s).ok()) {
            f.might_contain("ä");
        }
    });
}
/// Found by `formulas`: what `format` writes could not be read back, or not as the same.
// ts: ExpressionFormulaSource › reads back every string it writes
// ts: ExpressionFormulaSource › reads back every number it writes
// ts: ExpressionFormulaSource › rejects incomplete unicode escapes and exponents
#[test]
fn written_formulas_can_be_read() {
    let same = |e: expr::Expr| assert_eq!(expr::parse(&expr::format(&e)).unwrap(), e);
    // One half of a pair of surrogates is no text in Rust.
    let texts = ["\0", "\u{1}", "\u{8}", "\u{c}", "\u{1f}", "\t\r\n", "a \"quoted\" \\ word", "\\u0041", "\u{2028}", "Grüße 😀", "a\u{7f}"];
    for s in texts {
        same(expr::Expr::Literal { value: Some(json!(s)) });
        same(expr::v::field(&format!("x{s}")));
    }
    let numbers = [1e21, -1e21, 1e-7, -1.5e-7, f64::MAX, 5e-324, 123456789012345680000.0, 0.1, -9.5e300];
    for n in numbers.map(|n| json!(n)).into_iter().chain([json!(-42)]) {
        same(expr::Expr::Literal { value: Some(n) });
    }
    let read = |s: &str| expr::parse(s).unwrap();
    assert_eq!(read(r#""\u0041\u00FC\ud83d\ude00""#), expr::Expr::Literal { value: Some("Aü😀".into()) });
    assert_eq!(read("v.number(2E3)"), read("v.number(2000)"));
    for broken in [r#""\u12g4""#, r#""\u"#, "v.number(1e)", "v.number(1e+)", "v.number(1e999)"] {
        assert!(expr::parse(broken).is_err(), "{broken}");
    }
    assert!(expr::parse(r#""\ud83d\ude00""#).is_ok_and(|e| e == expr::Expr::Literal { value: Some("😀".into()) }));
    for broken in [r#""\u12""#, r#""\ud83d""#, r#""\ud83dx""#, "1e999"] {
        assert!(expr::parse(broken).is_err(), "{broken}");
    }
}

/// Magic, checksum, kind, length and content of an Automerge chunk. Damage alone would only meet the checksum.
fn with_checksum(b: &[u8]) -> Vec<u8> {
    let Some(kind) = b.get(8) else { return b.to_vec() };
    // Behind the old length.
    let from = 9 + b[9..].iter().take_while(|x| **x & 0x80 != 0).count() + 1;
    let content = b.get(from..).unwrap_or_default();
    let (mut rest, mut n) = (vec![*kind], content.len());
    while n >= 0x80 {
        rest.push(n as u8 | 0x80);
        n >>= 7;
    }
    rest.push(n as u8);
    rest.extend_from_slice(content);
    let sum = <sha2::Sha256 as sha2::Digest>::digest(&rest);
    [&[0x85, 0x6f, 0x4a, 0x83], &sum[..4], &rest].concat()
}
fn text_and_lists() -> automerge::AutoCommit {
    use automerge::{transaction::Transactable, AutoCommit, ObjType, ScalarValue, ROOT};
    let mut am = AutoCommit::new();
    am.put(ROOT, "username_hash", "abc").unwrap();
    am.put(ROOT, "form", "purge").unwrap();
    let list = am.put_object(ROOT, "docIds", ObjType::List).unwrap();
    am.insert(&list, 0, "a").unwrap();
    am.insert(&list, 1, 7_i64).unwrap();
    let t = am.put_object(ROOT, "body", ObjType::Text).unwrap();
    am.splice_text(&t, 0, 0, "Hello 😀 world").unwrap();
    am.commit();
    am.put(ROOT, "n", ScalarValue::counter(3)).unwrap();
    am.increment(ROOT, "n", 2).unwrap();
    am.splice_text(&t, 2, 3, "ä").unwrap();
    am.delete(&list, 0).unwrap();
    am.put(ROOT, "at", ScalarValue::Timestamp(5)).unwrap();
    am.put(ROOT, "x", 1.5).unwrap();
    am.commit();
    am
}
/// The damage gets past the checksum half of the time.
fn change_of(b: &[u8]) -> Vec<u8> {
    if b.len().is_multiple_of(2) {
        with_checksum(b)
    } else {
        b.to_vec()
    }
}
/// What a server reads of documents.
#[test]
fn contents_on_a_server() {
    let mut am = text_and_lists();
    let mut s: Vec<Vec<u8>> = am.get_changes(&[]).into_iter().map(|c| c.raw_bytes().to_vec()).collect();
    s.push(am.save_nocompress());
    s.push(am.save());
    try_out("contents on a server", &s, |b| {
        let b = change_of(b);
        let _ = mindoodb_core::builtin::username_hash(&b);
        let _ = mindoodb_core::personal::asked_to_purge(&b);
    });
}
/// Whoever may write a document decides what its changes look like, and all devices read them.
#[test]
fn contents_of_documents() {
    use mindoodb_core::{conflicts::Search, doc::Document, rights::Rule, Entry};
    let t = common::tenant();
    let me = common::people().me.unlock(common::PW).unwrap();
    // In one of them a rule looks at the content, which reads it another way.
    let admin = &common::people().admin_key;
    t.set_policy(admin, None, &[]).unwrap();
    t.set_policy(admin, Some("ruled"), &[("denyDocChange", json!(true))]).unwrap();
    let fields = json!([{ "key": "username_hash", "op": "equals", "value": "abc", "when": "before" }]);
    let rule = Rule { id: "r", op: "doc_change", db: "ruled", pseudo: &["$everyone"], fields: Some(&fields), ..Default::default() };
    t.set_rule(admin, &rule).unwrap();
    let dbs = [t.open_db("notes").unwrap(), t.open_db("ruled").unwrap()];
    let mut am = text_and_lists();
    let changes = am.get_changes(&[]);
    let raw = |c: &automerge::Change| c.raw_bytes().to_vec();
    let entry = |id: &str, kind: &str, plain: &[u8], hash: &str, on: &[String]| {
        let (_, mut e): (Document, Entry) = Document::create(&common::bag().ring(common::T), &me, &[]).unwrap();
        e.data = t.encrypt(plain, "default").unwrap();
        e.meta.content_hash = crypto::sha256_hex(&e.data);
        e.meta.id = format!("{id}_d_{}_{hash}", on.len());
        (e.meta.doc_id, e.meta.entry_type, e.meta.dependency_ids) = (id.into(), kind.into(), on.to_vec());
        e.sign(&me).unwrap();
        e
    };
    let n = std::cell::Cell::new(0);
    try_out("contents of documents", &[raw(&changes[1]), raw(&changes[1]), raw(&changes[0])], |b| {
        n.set(n.get() + 1);
        let (id, db) = (format!("doc{}", n.get()), &dbs[n.get() % 2]);
        let b = change_of(b);
        let hash = catch_unwind(|| automerge::Change::from_bytes(b.clone()).map(|c| c.hash().to_string()).unwrap_or("00".into()));
        let first = entry(&id, "doc_create", &raw(&changes[0]), &changes[0].hash().to_string(), &[]);
        let second = entry(&id, "doc_change", &b, &hash.unwrap_or("00".into()), std::slice::from_ref(&first.meta.id));
        let change = second.meta.id.clone();
        db.store().put(&[first, second]).unwrap();
        let _ = db.describe(&id, &change);
        let _ = db.conflicts(&id, &Search { open: true, ..Default::default() });
        if let Ok(h) = db.history(&id) {
            h.for_each(drop);
        }
        if let Ok(mut doc) = db.get(&id) {
            let _ = doc.to_json();
            let _ = doc.changes_since(&[]);
            doc.to_automerge();
            let _ = db.change(&mut doc, &[("title", json!("new"))]);
            let _ = db.delete(&id);
        }
        let _ = db.purge(&id);
    });
}

/// Equal rows are stored as one with their number, so that a few bytes can claim any number of them.
// ts: AutomergeChunkGuard › lets through what Automerge writes
// ts: AutomergeChunkGuard › builds changes that Automerge accepts, so the refusals below are about their size
// ts: AutomergeChunkGuard › refuses a small change with more rows than fit into memory (deflated: %s)
// ts: AutomergeChunkGuard › allows a record only as many rows as its size explains
// ts: AutomergeChunkGuard › refuses bytes that are no Automerge chunks
#[test]
fn absurdly_large_changes() {
    use automerge::{transaction::Transactable, AutoCommit, ObjType, ROOT};
    let number = |mut n: u64| {
        let mut out = vec![];
        while n >= 0x80 {
            out.push(n as u8 | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
        out
    };
    // Signed ones have a bit for that.
    let signed = |n: u64| {
        let mut out = number(n);
        if out[out.len() - 1] & 0x40 != 0 {
            *out.last_mut().unwrap() |= 0x80;
            out.push(0);
        }
        out
    };
    // Sets a field to null, as often as each column says: key, whether inserted, action, value, what it replaces.
    let change = |rows: [u64; 5], replaces: u64| {
        let of = |i: usize, value: &[u8]| [&signed(rows[i])[..], value].concat();
        let columns =
            [(21, of(0, &[1, b'a'])), (52, number(rows[1])), (66, of(2, &[1])), (86, of(3, &[0])), (112, of(4, &number(replaces)))];
        let mut c = [&[0, 16][..], &[7; 16], &[1, 1, 0, 0, 0, columns.len() as u8]].concat();
        columns.iter().for_each(|(kind, data)| c.extend([*kind, data.len() as u8]));
        columns.iter().for_each(|(_, data)| c.extend(data));
        with_checksum(&[&[0; 8][..], &[1], &number(c.len() as u64), &c].concat())
    };
    let read = |c: &[u8]| mindoodb_core::builtin::username_hash(c);
    // What Automerge itself makes of it.
    let am_of = |c: &[u8]| {
        let mut am = AutoCommit::new();
        am.load_incremental(c).map(|_| json!(automerge::AutoSerde::from(&am)))
    };
    let mut absurd = vec![];
    read(&change([500; 5], 0)).unwrap();
    for i in 0..5 {
        let mut rows = [1; 5];
        rows[i] = 1 << 40;
        read(&change(rows, 0)).unwrap_err();
    }
    read(&change([1 << 40; 5], 0)).unwrap_err();
    read(&change([1; 5], 1 << 40)).unwrap_err();
    // A document may have as many, a record is small.
    read(&change([1_000_000; 5], 0)).unwrap_err();
    let deflated = |c: &[u8]| {
        let mut e = flate2::write::DeflateEncoder::new(vec![], flate2::Compression::default());
        std::io::Write::write_all(&mut e, &c[9 + number(c.len() as u64 - 10).len()..]).unwrap();
        let body = e.finish().unwrap();
        [&c[..8], &[2], &number(body.len() as u64), &body].concat()
    };
    assert_eq!(am_of(&change([5; 5], 0)).unwrap(), json!({ "a": null }));
    assert_eq!(am_of(&deflated(&change([5; 5], 0))).unwrap(), json!({ "a": null }));
    for rows in [50_000_001, 2_000_000_000, (1 << 53) - 1] {
        let c = change([rows; 5], 0);
        for c in [deflated(&c), c] {
            assert!(c.len() < 150);
            read(&c).unwrap_err();
            absurd.push(c);
        }
    }

    // Real ones: a long text, and all of it deleted at once.
    let mut am = AutoCommit::new();
    let body = am.put_object(ROOT, "body", ObjType::Text).unwrap();
    let text: String = (0..50_000u64).map(|i| format!("{} ", i * 7919 % 9973)).collect();
    let n = text.len();
    am.splice_text(&body, 0, 0, &text).unwrap();
    am.commit();
    am.splice_text(&body, 0, n as isize, "").unwrap();
    am.commit();
    let mut all: Vec<Vec<u8>> = am.get_changes(&[]).iter().map(|c| c.raw_bytes().to_vec()).collect();
    read(&all[0]).unwrap();
    // Compressed, as other programs may store it.
    let packed = am.get_changes(&[])[0].clone().bytes().to_vec();
    assert!(packed[8] == 2 && packed.len() * 2 < all[0].len());
    read(&packed).unwrap();
    all[0] = packed;
    let t = common::tenant();
    let db = t.open_db("notes").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    db.merge(&mut doc, &all).unwrap();
    assert_eq!(db.get(&doc.id).unwrap().get("body").unwrap(), Some(json!("")));
    // Those that anyone may claim to have made are refused as well, and so is what is no change at all.
    absurd.push(change([1 << 40; 5], 0));
    let whole = all[1].clone();
    absurd.extend([vec![1, 2, 3], vec![0; 64], whole[..whole.len() - 1].to_vec(), with_checksum(&[0, 0, 0, 0, 0, 0, 0, 0, 9, 3, 0, 0, 0])]);
    let mut doc = db.create(None, &[]).unwrap();
    for c in absurd {
        db.merge(&mut doc, &[c]).unwrap_err();
    }
    db.change(&mut doc, &[("title", json!("y"))]).unwrap();
    assert_eq!(db.get(&doc.id).unwrap().get("title").unwrap(), Some(json!("y")));
}
