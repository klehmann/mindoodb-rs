//! The tests of the TypeScript variant for the order of texts and view rows. ICU says
//! what is right.
use icu_collator::options::{CaseLevel, CollatorOptions, Strength as Icu};
use icu_collator::{Collator, CollatorBorrowed};
use mindoodb_core::collate::{compare, key, Collation, Strength};
use mindoodb_core::sort_key;
use mindoodb_core::value::timestamp;
use serde_json::{json, Value};
use std::cmp::Ordering;

#[rustfmt::skip]
const WORDS: &[&str] = &[
    "Alter", "Älter", "alter", "Ampel", "Arzt", "Ärzte", "Bäcker", "Backer", "Backofen", "Bad", "Masse", "Maße", "Mueller",
    "Muffe", "Müller", "Müll", "Mull", "Straße", "Strasse", "Strassen", "Öl", "Oel", "Ofen", "Übel", "Uebel", "Ufer",
    "Zürich", "Zug", "zählen", "zahlen", "Zahl", "Äpfel", "Apfel", "äpfel", "Ähre", "Aehre", "Fuß", "Fuss", "fußball",
    "résumé", "resume", "Résumé", "côte", "cote", "coté", "côté", "élève", "eleve", "Être", "être", "naïve", "naive", "garçon",
    "garcon", "año", "ano", "anos", "años", "Ñandú", "nandu", "niño", "nino", "ninos", "llama", "luz", "chico", "cosa",
    "città", "citta", "perché", "perche", "ijs", "IJsland", "ijzer", "idee", "ação", "acao", "coração", "coracao",
    "Åse", "Aase", "Ære", "Ærø", "Øl", "Ole", "Ödla", "Ödmjuk", "Ägg", "Aggregat", "Ålesund", "Aalborg", "zebra",
    "Zytglogge", "Øresund", "Oslo", "Müesli", "Myra", "Mälaren", "Malmö", "Yxa", "Über", "ǿre", "ǽra", "Őr", "Űr",
    "þing", "thing", "Thing", "tiger", "ðal", "dal", "đak",
    "łódź", "lodz", "Łódź", "Lublin", "ćma", "cma", "czas", "ćwiczenie", "źle", "żaba", "zebra", "ząb", "zab", "zabawa",
    "ęsi", "esy", "śnieg", "snieg", "szkoła", "ósmy", "osmy", "ńa", "na", "nazwa",
    "1", "2", "10", "20", "1a", "a1", "a 1", "a-1", "a_1", "a.1", "a,1", "(a)", "[a]", "a!", "a?", "\"a\"", "'a'", "a@b",
    "a/b", "a&b", "#1", "%", "€5", "$5", "5$", "a", "A", "b", "B", "ab", "aB", "Ab", "AB", "a b", "ab c", "abc", "",
    " ", "  a", "-a", "e-mail", "email", "E-Mail", "co-op", "coop", "Co-op",
    "Ελλάδα", "ελλάδα", "Αθήνα", "Москва", "москва", "Берлин", "שלום", "مرحبا",
];
const LANGUAGES: [(&str, Collation); 13] = [
    ("en", Collation::Root),
    ("de", Collation::Root),
    ("fr", Collation::Root),
    ("it", Collation::Root),
    ("nl", Collation::Root),
    ("pt", Collation::Root),
    ("de-u-co-phonebk", Collation::GermanPhonebook),
    ("nb", Collation::Norwegian),
    ("da", Collation::Danish),
    ("sv", Collation::Swedish),
    ("fi", Collation::Finnish),
    ("pl", Collation::Polish),
    ("es", Collation::Spanish),
];
/// By letters alone, or completely.
fn icu(locale: &str, letters: bool) -> CollatorBorrowed<'static> {
    let mut options = CollatorOptions::default();
    options.strength = Some(if letters { Icu::Primary } else { Icu::Tertiary });
    options.case_level = Some(CaseLevel::Off);
    let locale: icu_locale_core::Locale = locale.parse().unwrap();
    Collator::try_new((&locale).into(), options).unwrap()
}

// ts: CollationKey › `orders like Intl.Collator("${locale}")`
#[test]
fn words_in_the_order_of_icu() {
    for (locale, c) in LANGUAGES {
        let (all, letters) = (icu(locale, false), icu(locale, true));
        let mut wrong = vec![];
        for (i, a) in WORDS.iter().enumerate() {
            for b in &WORDS[i + 1..] {
                let expected = all.compare(a, b);
                if expected.is_ne() && expected != compare(a, b, c, Strength::Case) {
                    wrong.push(format!("{a} {b}: {expected:?}"));
                }
                if letters.compare(a, b) != compare(a, b, c, Strength::Letters) {
                    wrong.push(format!("letters of {a} {b}: {:?}", letters.compare(a, b)));
                }
            }
        }
        assert_eq!(wrong, [""; 0], "{locale}");
    }
}

const ALPHABETS: [&str; 3] = [
    "aAbBcCdDeEfghHiIlLnNoOsStTuUyYzZäÄöÖüÜßåÅæÆøØąćęłńóśźżñÑéÉèêëàâçîïôùûœ0129 -_.,'&/()",
    "aAeEoOtTzZ0159 .,;:!?\"'«»-–—_/\\@#%&*+<=>|~$€£¥§¶©®™°αβΓδЖжЯяשאبت一中āǎčďěğīķļňřšťūůžŁŒẞþÞðÐđŋıİ",
    "aAfFiIoO12ﬁﬀ²₂½Ａａ①ⓐⒶℌªºᵃᴬₐ…‐‑‒ '’‘\"“”„()[]{}·•﹐ǅǆĳĲŉſæÆ",
];
fn random_words(alphabet: &str, mut state: u32, count: usize) -> Vec<String> {
    let letters: Vec<char> = alphabet.chars().collect();
    let mut next = |n: usize| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (f64::from(state) / 4_294_967_296.0 * n as f64) as usize
    };
    (0..count).map(|_| (0..=next(6)).map(|_| letters[next(letters.len())]).collect()).collect()
}

// ts: CollationKey › `orders random strings like Intl.Collator("${locale}")`
#[test]
fn random_texts_in_the_order_of_icu() {
    for (locale, c) in LANGUAGES {
        let all = icu(locale, false);
        let mut wrong = vec![];
        for (n, alphabet) in ALPHABETS.iter().enumerate() {
            let words = random_words(alphabet, (locale.len() * 7919 + 17 + n) as u32, 600);
            for i in 0..words.len() - 1 {
                for j in [i + 1, i * 31 % words.len()] {
                    let (a, b) = (&words[i], &words[j]);
                    let expected = all.compare(a, b);
                    if expected.is_ne() && expected != compare(a, b, c, Strength::Case) {
                        wrong.push(format!("{a:?} {b:?}: {expected:?}"));
                    }
                }
            }
        }
        assert_eq!(wrong, [""; 0], "{locale}");
    }
}

// ts: CollationKey › keys compare in SQLite byte order too (UTF-8)
#[test]
fn both_encodings_agree() {
    let mut keys: Vec<String> = WORDS.iter().map(|w| key(w, Collation::Root, Strength::Case)).collect();
    keys.sort();
    let mut utf16 = keys.clone();
    utf16.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    assert_eq!(keys, utf16);
}

// ts: CollationKey › SQLite ORDER BY on the keys gives the language order
#[test]
fn sqlite_sorts_by_keys() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE t (word TEXT NOT NULL, k TEXT NOT NULL)").unwrap();
    for w in WORDS.iter().map(|w| w.to_string()).chain(random_words(ALPHABETS[0], 99, 300)) {
        db.execute("INSERT INTO t VALUES (?, ?)", [&w, &key(&w, Collation::Swedish, Strength::Case)]).unwrap();
    }
    let mut q = db.prepare("SELECT word FROM t ORDER BY k, word").unwrap();
    let words: Vec<String> = q.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    let icu = icu("sv", false);
    assert!(words.len() > 450);
    assert!(words.windows(2).all(|w| icu.compare(&w[0], &w[1]).is_le()));
}

// ts: CollationKey › maps language tags to collations
#[test]
fn collations_of_languages() {
    for (tag, c) in [
        ("de-DE", Collation::Root),
        ("de-u-co-phonebk", Collation::GermanPhonebook),
        ("nb", Collation::Norwegian),
        ("da-DK", Collation::Danish),
        ("sv", Collation::Swedish),
        ("pl", Collation::Polish),
        ("es-MX", Collation::Spanish),
        ("", Collation::Root),
    ] {
        assert_eq!(Collation::of(tag), c);
        assert_eq!(Collation::of(c.name()), c);
    }
}

/// The order the keys stand for, said once more without keys.
fn plain_order(a: &Value, b: &Value, icu: &(CollatorBorrowed, CollatorBorrowed)) -> Ordering {
    let kind = |v: &Value| match v {
        Value::Null => 9,
        Value::String(s) if s.is_empty() => 9,
        Value::Number(_) => 1,
        Value::Object(_) => 2,
        Value::String(_) => 3,
        _ => 4,
    };
    kind(a).cmp(&kind(b)).then_with(|| match kind(a) {
        1 => a.as_f64().unwrap().total_cmp(&b.as_f64().unwrap()),
        2 => a["value"].as_i64().cmp(&b["value"].as_i64()),
        3 => icu.0.compare(a.as_str().unwrap(), b.as_str().unwrap()),
        4 => icu.1.compare(&a.to_string(), &b.to_string()),
        _ => Ordering::Equal,
    })
}
fn turned(o: Ordering, descending: bool) -> Ordering {
    if descending {
        o.reverse()
    } else {
        o
    }
}
fn values() -> Vec<Value> {
    let texts = [
        "Alter", "Älter", "alter", "Ampel", "Arzt", "Ärzte", "Masse", "Maße", "Müller", "Mueller", "zeta", "Zeta", "a", "ab", "abc", "",
        "10", "9", "Ölung", "éclair", "eclair",
    ];
    let others = [
        json!(null),
        json!(0),
        json!(-0.5),
        json!(1),
        json!(2),
        json!(10),
        json!(-1000),
        json!(1e9),
        timestamp(1_704_067_200_000),
        timestamp(1_686_787_200_000),
        json!(true),
        json!(false),
    ];
    texts.into_iter().map(Value::from).chain(others).collect()
}
const C: Collation = Collation::Root;

// ts: ViewSortKeys › order single values like compareValues, ascending and descending
#[test]
fn single_values() {
    let icu = (icu("en", true), icu("en", false));
    for a in &values() {
        for b in &values() {
            for descending in [false, true] {
                let [ka, kb] = [a, b].map(|v| sort_key::column(Some(v), descending, C));
                assert_eq!(ka.cmp(&kb), turned(plain_order(a, b, &icu), descending), "{a} {b} {descending}");
            }
        }
    }
    assert_eq!(sort_key::column(None, false, C), sort_key::column(Some(&Value::Null), false, C));
}

// ts: ViewSortKeys › order document rows like the comparator: several columns, mixed directions, then origin and id
#[test]
fn rows_of_documents() {
    let icu = (icu("en", true), icu("en", false));
    let all = values();
    let directions = [false, true, false];
    let mut state = 42u32;
    let mut pick = |n: usize| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12345) & 0x7fff_ffff;
        (state >> 8) as usize % n
    };
    let mut row = || {
        let values = [0; 3].map(|_| all[pick(all.len())].clone());
        (values, ["a", "b", "B"][pick(3)], ["d1", "d2", "D1", "d10", "d_1"][pick(5)])
    };
    for _ in 0..5000 {
        let (a, b) = (row(), row());
        let expected = (0..3)
            .map(|i| turned(plain_order(&a.0[i], &b.0[i], &icu), directions[i]))
            .find(|o| o.is_ne())
            .unwrap_or_else(|| (a.1, a.2).cmp(&(b.1, b.2)));
        let [ka, kb] = [&a, &b].map(|(v, origin, id)| sort_key::document(v, &directions, origin, id, C));
        assert_eq!(ka.cmp(&kb), expected, "{a:?} {b:?}");
    }
}

// ts: ViewSortKeys › order categories like the comparator and keep subtrees together
#[test]
fn categories() {
    let icu = (icu("en", true), icu("en", false));
    for a in &values() {
        for b in &values() {
            for descending in [false, true] {
                let [ka, kb] = [a, b].map(|v| sort_key::category(std::slice::from_ref(v), &[descending], C));
                // Not categorized is something else than an empty text, and comes after it.
                let expected = plain_order(a, b, &icu).then(a.is_null().cmp(&b.is_null()));
                assert_eq!(ka.cmp(&kb), turned(expected, descending), "{a} {b} {descending}");
            }
        }
    }
    let prefix = sort_key::category(&["ab".into()], &[false], C);
    let next = sort_key::category(&["abc".into()], &[false], C);
    for (below, descending) in [(json!("zzz"), true), (json!(null), false), (json!(5), true)] {
        let k = sort_key::category(&["ab".into(), below], &[false, descending], C);
        assert!(prefix < k && k < sort_key::after(&prefix));
    }
    assert!(sort_key::after(&prefix) < next);
}

// JSON has no NaN: arithmetic that has no result gives null.
// ts: ViewSortKeys › has no key for NaN
#[test]
fn no_nan() {
    use mindoodb_core::expr::{v, Context};
    let doc = json!({});
    for e in [v::div(0, 0), v::to_number("x"), v::rem(1, 0)] {
        assert_eq!(e.eval(&Context::of(&doc)).unwrap().into_owned(), Value::Null);
    }
    assert_eq!(serde_json::to_value(f64::NAN).unwrap(), Value::Null);
}
