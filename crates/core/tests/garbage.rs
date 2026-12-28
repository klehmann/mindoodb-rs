//! What comes from other machines or was typed in, damaged at random: it may be refused, but nothing may panic or take long.
//! `GARBAGE_SECONDS=60` looks longer, `GARBAGE_SEED=7` elsewhere.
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
#[test]
fn written_formulas_can_be_read() {
    for v in [json!("a\u{1}\u{8}\u{c}\u{7f}😀"), json!(1e-7), json!(1e21), json!(-9.5e300)] {
        let e = expr::parse(&expr::format(&expr::Expr::Literal { value: Some(v.clone()) })).unwrap();
        assert_eq!(e, expr::Expr::Literal { value: Some(v) });
    }
    assert!(expr::parse(r#""\ud83d\ude00""#).is_ok_and(|e| e == expr::Expr::Literal { value: Some("😀".into()) }));
    for broken in [r#""\u12""#, r#""\ud83d""#, r#""\ud83dx""#, "1e999"] {
        assert!(expr::parse(broken).is_err(), "{broken}");
    }
}
