//! The tests of the TypeScript variant for expressions and formulas.
use mindoodb_core::expr::{format, helpers, parse, v, Context, Counts, DatePart, Expr, Needs, Op, Parent, Val};
use serde_json::{json, Map, Value};
use std::borrow::Cow;

fn docs() -> [Value; 3] {
    [
        json!({ "employee": "Ada", "hours": 8, "rate": 10, "workDate": "2026-04-01", "note": "Planning",
            "_attachments": [{ "fileName": "timesheet.pdf", "size": 12 }, { "fileName": "receipt.png", "size": 34 }] }),
        json!({ "employee": "Ada", "hours": 4, "rate": 11, "workDate": "2026-04-02" }),
        json!({ "employee": "Bob", "hours": 0, "rate": 12, "workDate": "2026-04-03" }),
    ]
}
/// Undefined becomes None.
fn eval(e: &Expr, c: &Context) -> Option<Value> {
    e.eval(c).map(Cow::into_owned)
}
fn on(e: Expr, doc: &Value) -> Option<Value> {
    eval(&e, &Context::of(doc))
}
fn val(v: impl Into<Value>) -> Option<Value> {
    Some(v.into())
}
fn null() -> Option<Value> {
    Some(Value::Null)
}
fn iso(s: &str) -> Option<i64> {
    mindoodb_core::value::parse_iso(s)
}

// ts: ExpressionEvaluator › evaluates lets, branching and arithmetic
#[test]
fn names_branches_and_arithmetic() {
    let docs = docs();
    let amount = v::bind(
        [("hours", v::to_number(v::field("hours"))), ("rate", v::to_number(v::field("rate")))],
        v::mul(v::coalesce([v::var("hours"), v::lit(0)]), v::coalesce([v::var("rate"), v::lit(0)])),
    );
    assert_eq!(on(amount, &docs[0]), val(80));
    let label =
        v::if_else(v::exists(v::field("note")), v::concat([v::field("employee"), v::lit(": "), v::field("note")]), v::field("employee"));
    assert_eq!(on(label.clone(), &docs[0]), val("Ada: Planning"));
    assert_eq!(on(label, &docs[1]), val("Ada"));
}

// ts: ExpressionEvaluator › orders numbers numerically, dates by time and the rest as strings
#[test]
fn order() {
    let docs = docs();
    let is = |e: Expr| e.test(&Context::of(&docs[0]));
    assert!(is(v::gt(10, 9)));
    assert!(is(v::lt(300, 1000)));
    assert!(!is(v::gt(300, 1000)));
    assert!(is(v::gte(2.5, 2.5)));
    assert!(is(v::lte(-1, 0)));
    assert!(!is(v::gt("300", 1000)));
    assert!(is(v::gt(v::field("hours"), 7)));
    assert!(is(v::gt("9", "10")));
    assert!(is(v::gt("b", "a")));
    assert!(is(v::lt(v::field("workDate"), "2026-04-02")));
    assert!(is(v::gt(v::date_part(v::field("workDate"), DatePart::Year), 2025)));
    assert!(is(v::lt(v::field("missing"), 0)));
    assert!(is(v::gt(0, v::field("missing"))));
}

// ts: ExpressionEvaluator › evaluates left and right string helpers with delimiters and counts
#[test]
fn ends_of_texts() {
    let doc = json!({});
    assert_eq!(on(v::left("xyz_d", "_d"), &doc), val("xyz"));
    assert_eq!(on(v::left("xyz_d_aaxd", "d"), &doc), val("xyz_"));
    assert_eq!(on(v::left("xyz_d", 2), &doc), val("xy"));
    assert_eq!(on(v::right("xyz_d", "_"), &doc), val("d"));
    assert_eq!(on(v::right("xyz_d", 2), &doc), val("_d"));
    assert_eq!(on(v::right("xyz", 9), &doc), val("xyz"));
    assert_eq!(on(v::left("xyz", -1), &doc), val(""));
}

// ts: ExpressionEvaluator › evaluates document metadata and attachment helpers
#[test]
fn metadata_and_attachments() {
    let docs = docs();
    let c = Context {
        created_at: iso("2026-04-01T09:00:00.000Z"),
        last_modified_at: iso("2026-04-03T15:30:00.000Z"),
        decryption_key_id: Some("default"),
        ..Context::of(&docs[0])
    };
    assert_eq!(eval(&v::created_at(), &c), val("2026-04-01T09:00:00.000Z"));
    assert_eq!(eval(&v::last_modified_at(), &c), val("2026-04-03T15:30:00.000Z"));
    assert_eq!(eval(&v::decryption_key_id(), &c), val("default"));
    assert_eq!(eval(&v::attachment_names(), &c), Some(json!(["timesheet.pdf", "receipt.png"])));
    assert_eq!(eval(&v::attachment_lengths(), &c), Some(json!([12, 34])));
    assert_eq!(eval(&v::attachment_count(), &c), val(2));
    assert_eq!(on(v::decryption_key_id(), &docs[1]), null());
    assert_eq!(on(v::created_at(), &docs[2]), null());
    assert_eq!(on(v::last_modified_at(), &docs[2]), null());
}

const COUNTS: Counts = Counts { child_categories: 1, child_documents: 2, descendant_categories: 2, descendant_documents: 6, siblings: 7 };

// ts: ExpressionEvaluator › evaluates view row count helpers from the row count context
#[test]
fn counts_of_view_rows() {
    let doc = json!({});
    let c = Context { counts: COUNTS, ..Context::of(&doc) };
    let of = |e: Expr| eval(&e, &c);
    assert_eq!(of(v::child_count()), val(3));
    assert_eq!(of(v::child_category_count()), val(1));
    assert_eq!(of(v::child_document_count()), val(2));
    assert_eq!(of(v::descendant_count()), val(8));
    assert_eq!(of(v::descendant_category_count()), val(2));
    assert_eq!(of(v::descendant_document_count()), val(6));
    assert_eq!(on(v::child_count(), &doc), val(0));
}

// ts: ExpressionEvaluator › evaluates isWitnessed/isAwaitingWitness for the three document states
#[test]
fn witnessed() {
    let doc = json!({});
    let base = Context::of(&doc);
    let both = |c: &Context| (v::is_witnessed().test(c), v::is_awaiting_witness().test(c));
    assert_eq!(both(&base), (false, false));
    assert_eq!(both(&Context { awaiting_witness: true, ..base }), (false, true));
    assert_eq!(both(&Context { witnessed: true, ..base }), (true, false));
}

fn ada() -> Value {
    json!({ "username": "Ada", "address": { "city": "London" } })
}
const SECRET: &str = "user_details_encrypted";

// ts: ExpressionEvaluator › returns the raw plaintext for decryptField
// ts: ExpressionEvaluator › parses and extracts paths for decryptJson
// ts: ExpressionEvaluator › returns null when no plaintext was pre-resolved
#[test]
fn decrypted_fields() {
    let doc = json!({});
    let texts = Map::from_iter([(SECRET.to_string(), ada().to_string().into())]);
    let c = Context { decrypted: Some(&texts), ..Context::of(&doc) };
    assert_eq!(eval(&v::decrypt(SECRET, None), &c), val(ada().to_string()));
    assert_eq!(eval(&v::decrypt_json(SECRET, None, None), &c), Some(ada()));
    assert_eq!(eval(&v::decrypt_json(SECRET, Some("username"), None), &c), val("Ada"));
    assert_eq!(eval(&v::decrypt_json(SECRET, Some("address.city"), None), &c), val("London"));
    assert_eq!(on(v::decrypt(SECRET, None), &doc), null());
    assert_eq!(on(v::decrypt_json(SECRET, Some("username"), None), &doc), null());
}

// ts: ExpressionEvaluator › parses JSON strings and passes objects through for json
// ts: ExpressionEvaluator › returns null for invalid JSON in json/decryptJson
#[test]
fn json_in_texts() {
    let city = v::json("profile", Some("address.city"));
    assert_eq!(on(city, &json!({ "profile": ada().to_string() })), val("London"));
    let object = json!({ "profile": ada() });
    assert_eq!(on(v::json("profile", None), &object), Some(ada()));
    assert_eq!(on(v::json("profile", Some("username")), &object), val("Ada"));

    let doc = json!({ "profile": "{not json" });
    let texts = Map::from_iter([(SECRET.to_string(), "{not json".into())]);
    let c = Context { decrypted: Some(&texts), ..Context::of(&doc) };
    assert_eq!(eval(&v::json("profile", None), &c), null());
    assert_eq!(eval(&v::decrypt_json(SECRET, None, None), &c), null());
}

// ts: ExpressionEvaluator › collects decrypt requests but ignores json nodes
#[test]
fn what_to_decrypt() {
    let key = v::field("user_details_encrypted_key");
    let e = v::concat([
        v::decrypt_json(SECRET, Some("username"), None),
        v::json("profile", Some("username")),
        v::decrypt(SECRET, Some(key.clone())),
    ]);
    assert_eq!(e.needs().decrypted, [(SECRET.into(), None), (SECRET.into(), Some(key))]);
}

fn sorted(mut l: Vec<String>) -> Vec<String> {
    l.sort();
    l
}
// ts: ExpressionEvaluator › collects referenced field paths including json fields
#[test]
fn fields() {
    let e = v::and([
        v::eq(v::field("status"), "open"),
        v::gt(v::to_number(v::field("hours")), 2),
        v::exists(v::field("meta.owner")),
        v::exists(v::json("profile", Some("address.city"))),
    ]);
    assert_eq!(sorted(e.needs().fields), ["hours", "meta.owner", "profile", "status"]);
}

// ts: ExpressionEvaluator › detects decryption and view-context requirements
#[test]
fn requirements() {
    let plain = v::eq(v::field("status"), "open").needs();
    assert_eq!(plain, Needs { fields: vec!["status".into()], ..Needs::default() });
    let filed = v::and([v::in_folder("mail", "x"), v::exists(v::folders("crm"))]);
    assert_eq!(filed.needs().filing, ["mail", "crm"]);
    assert!(!v::exists(v::decrypt("secret_encrypted", None)).needs().decrypted.is_empty());
    assert_eq!(v::gt(v::child_count(), 0).needs().counts, [Op::ChildCount]);
}

// ts: ExpressionEvaluator › detects the parent-context requirement of include filters
// ts: ExpressionEvaluator › separates parent field paths from document field paths
#[test]
fn parents_in_requirements() {
    assert!(!v::eq(v::field("status"), "open").needs().parent);
    assert!(v::eq(v::field("status"), v::parent("status")).needs().parent);
    assert!(v::eq(v::field("invoiceId"), v::parent_doc_id()).needs().parent);
    assert!(!v::doc_id().needs().parent);

    let n = v::and([v::eq(v::field("invoiceId"), v::parent_doc_id()), v::eq(v::field("status"), v::parent("meta.owner"))]).needs();
    assert_eq!(sorted(n.fields), ["invoiceId", "status"]);
    assert_eq!(n.parent_fields, ["meta.owner"]);
    assert_eq!(v::doc_id().needs().fields, [""; 0]);
}

// ts: ExpressionEvaluator › reads the parent row id and parent fields
// ts: ExpressionEvaluator › evaluates to undefined without a parent context
// ts: ExpressionEvaluator › reads the current document id only through docId()
// ts: ExpressionEvaluator › does not read the current document
#[test]
fn parents() {
    let doc = json!({ "invoiceId": "inv_1", "amount": 80 });
    let parent = json!({ "customerId": "c_9", "meta": { "owner": "ada" }, "_lastModified": 1_710_000_000_000i64 });
    let c = Context { parent: Some(Parent { doc_id: "inv_1", doc: &parent }), ..Context::of(&doc) };
    let of = |e: Expr| eval(&e, &c);
    assert_eq!(of(v::parent_doc_id()), val("inv_1"));
    assert_eq!(of(v::parent("docId")), None);
    assert_eq!(of(v::parent("customerId")), val("c_9"));
    assert_eq!(of(v::parent("meta.owner")), val("ada"));
    assert_eq!(of(v::parent("_lastModified")), val(1_710_000_000_000i64));
    assert_eq!(of(v::parent("missing")), None);
    assert_eq!(of(v::parent("invoiceId")), None, "never the document itself");
    assert_eq!(of(v::field("invoiceId")), val("inv_1"));

    assert_eq!(on(v::parent_doc_id(), &doc), null());
    assert_eq!(on(v::parent("customerId"), &doc), None);

    let c = Context { doc_id: Some("line_a"), ..Context::of(&doc) };
    assert_eq!(eval(&v::doc_id(), &c), val("line_a"));
    assert_eq!(eval(&v::field("docId"), &c), None);
    assert_eq!(on(v::doc_id(), &doc), null());
}

fn check(e: Expr, expected: Value) {
    assert_eq!(serde_json::to_value(&e).unwrap(), expected);
    assert_eq!(serde_json::from_value::<Expr>(expected).unwrap(), e);
}
fn op(name: &str, args: Value) -> Value {
    json!({ "kind": "operation", "op": name, "args": args })
}
fn fld(path: &str) -> Value {
    json!({ "kind": "field", "path": path })
}
fn lit(value: impl Into<Value>) -> Value {
    json!({ "kind": "literal", "value": value.into() })
}

// ts: ExpressionBuilder › builds declarative expressions with lets and branching
// ts: ExpressionBuilder › accepts literal shorthand for helper arguments, branches, and let bindings
#[test]
fn builds_names_and_branches() {
    let var = |name: &str| json!({ "kind": "variable", "name": name });
    check(
        v::bind(
            [("hours", v::to_number(v::field("hours"))), ("rate", v::to_number(v::field("rate")))],
            v::if_else(
                v::eq(v::field("status"), "approved"),
                v::mul(v::coalesce([v::var("hours"), v::lit(0)]), v::coalesce([v::var("rate"), v::lit(0)])),
                0,
            ),
        ),
        json!({
            "kind": "let",
            "bindings": { "hours": op("number", json!([fld("hours")])), "rate": op("number", json!([fld("rate")])) },
            "result": {
                "kind": "if",
                "condition": op("eq", json!([fld("status"), lit("approved")])),
                "whenTrue": op("mul", json!([op("coalesce", json!([var("hours"), lit(0)])), op("coalesce", json!([var("rate"), lit(0)]))])),
                "whenFalse": lit(0),
            },
        }),
    );
    let tags = json!({ "tags": ["review"], "active": true });
    check(
        v::bind(
            [("defaults", tags.clone()), ("fallback", Value::Null)],
            v::if_else(
                v::and([v::eq(v::field("status"), "approved"), v::lit(true)]),
                v::concat([v::field("note"), v::lit(" / "), v::var("defaults")]),
                v::var("fallback"),
            ),
        ),
        json!({
            "kind": "let",
            "bindings": { "defaults": lit(tags), "fallback": lit(Value::Null) },
            "result": {
                "kind": "if",
                "condition": op("and", json!([op("eq", json!([fld("status"), lit("approved")])), lit(true)])),
                "whenTrue": op("concat", json!([fld("note"), lit(" / "), var("defaults")])),
                "whenFalse": var("fallback"),
            },
        }),
    );
}

// ts: ExpressionBuilder › desugars multi-branch ifElse into nested if nodes (Domino @If style)
#[test]
fn several_branches() {
    check(
        v::choose(
            [(v::gt(v::field("score"), 0.8), "sehr guter Treffer"), (v::gt(v::field("score"), 0.5), "guter Treffer")],
            "schlechter Treffer",
        ),
        json!({
            "kind": "if",
            "condition": op("gt", json!([fld("score"), lit(0.8)])),
            "whenTrue": lit("sehr guter Treffer"),
            "whenFalse": {
                "kind": "if",
                "condition": op("gt", json!([fld("score"), lit(0.5)])),
                "whenTrue": lit("guter Treffer"),
                "whenFalse": lit("schlechter Treffer"),
            },
        }),
    );
}

// Here the compiler sees to it that there is a default. In a formula there may be none.
// ts: ExpressionBuilder › rejects ifElse calls with an even argument count
// ts: ExpressionFormulaSource › rejects ifElse formula calls with an even argument count
#[test]
fn branches_need_a_default() {
    let e = parse(r#"v.ifElse(v.gt(v.field("score"), 0.8), "high", v.gt(v.field("score"), 0.5), "medium")"#).unwrap_err();
    assert!(e.message.contains("condition/value pairs"));
}

// ts: ExpressionBuilder › builds left and right string helper expressions
// ts: ExpressionBuilder › builds document metadata and attachment helper expressions
// ts: ExpressionBuilder › builds document id references
#[test]
fn builds_operations() {
    check(v::left(v::field("code"), "_d"), op("left", json!([fld("code"), lit("_d")])));
    check(v::right(v::field("code"), 2), op("right", json!([fld("code"), lit(2)])));
    for (e, name) in [
        (v::decryption_key_id(), "decryptionKeyId"),
        (v::attachment_names(), "attachmentNames"),
        (v::attachment_lengths(), "attachmentLengths"),
        (v::attachment_count(), "attachmentCount"),
        (v::child_count(), "childCount"),
        (v::child_category_count(), "childCategoryCount"),
        (v::child_document_count(), "childDocumentCount"),
        (v::descendant_count(), "descendantCount"),
        (v::descendant_category_count(), "descendantCategoryCount"),
        (v::descendant_document_count(), "descendantDocumentCount"),
        (v::sibling_count(), "siblingCount"),
        (v::doc_id(), "docId"),
        (v::parent_doc_id(), "parentDocId"),
    ] {
        check(e, op(name, json!([])));
    }
}

// ts: ExpressionBuilder › builds decrypt and json helper expressions
#[test]
fn builds_decryption_and_json() {
    let (contact, key) = ("contact_encrypted", || Some(v::field("contact_encrypted_key")));
    check(v::decrypt(SECRET, None), json!({ "kind": "decrypt", "field": SECRET }));
    check(v::decrypt(contact, key()), json!({ "kind": "decrypt", "field": contact, "key": fld("contact_encrypted_key") }));
    check(
        v::decrypt_json(SECRET, Some("address.city"), None),
        json!({ "kind": "decrypt", "field": SECRET, "json": true, "path": "address.city" }),
    );
    check(
        v::decrypt_json(contact, Some("email"), key()),
        json!({ "kind": "decrypt", "field": contact, "key": fld("contact_encrypted_key"), "json": true, "path": "email" }),
    );
    check(v::json("profile", None), json!({ "kind": "json", "field": "profile" }));
    check(v::json("profile", Some("address.city")), json!({ "kind": "json", "field": "profile", "path": "address.city" }));
}

// ts: ExpressionBuilder › builds parent references for nested query lookups
#[test]
fn builds_parents() {
    check(v::parent("customerId"), json!({ "kind": "parent", "path": "customerId" }));
    check(v::parent("meta.owner"), json!({ "kind": "parent", "path": "meta.owner" }));
    check(v::eq(v::field("invoiceId"), v::parent_doc_id()), op("eq", json!([fld("invoiceId"), op("parentDocId", json!([]))])));
}

/// The text is laid out as [`format`] does it.
fn same(source: &str, e: Expr) {
    assert_eq!(parse(source).unwrap(), e, "{source}");
    assert_eq!(format(&e), source);
}

// ts: ExpressionFormulaSource › parses and formats complex builder-call expressions
#[test]
fn formula_with_names() {
    let source = r#"v.let(
  {
    hours: v.toNumber(v.field("hours")),
    rate: v.toNumber(v.field("rate")),
  },
  ({ hours, rate }) => v.ifElse(
    v.gt(hours, 0),
    v.mul(hours, rate),
    0,
  ),
)"#;
    let e = parse(&source.replace("0,", "v.number(0),").replace("hours, 0)", "hours, v.number(0))")).unwrap();
    assert_eq!(on(e.clone(), &json!({ "hours": "2", "rate": "50" })), val(100));
    assert_eq!(format(&e), source);
}

// ts: ExpressionFormulaSource › parses, evaluates, and round-trips multi-branch ifElse (Domino @If style)
#[test]
fn formula_with_branches() {
    let source = r#"v.ifElse(
  v.gt(v.field("score"), 0.8),
  "sehr guter Treffer",
  v.gt(v.field("score"), 0.5),
  "guter Treffer",
  "schlechter Treffer",
)"#;
    let e = parse(source).unwrap();
    for (score, text) in [(0.9, "sehr guter Treffer"), (0.6, "guter Treffer"), (0.3, "schlechter Treffer")] {
        assert_eq!(on(e.clone(), &json!({ "score": score })), val(text));
    }
    assert_eq!(format(&e), source);
}

// ts: ExpressionFormulaSource › supports literal objects and arrays in formula source
// ts: ExpressionFormulaSource › formats literal shorthand without wrapper helpers
#[test]
fn literals_in_formulas() {
    assert_eq!(
        parse(r#"v.literal({ status: "draft", totals: [1, 2], nested: { active: true } })"#).unwrap(),
        v::lit(json!({ "status": "draft", "totals": [1, 2], "nested": { "active": true } }))
    );
    for source in [r#""open""#, "123", "-1.5", "true", "null", "undefined", r#"v.eq(v.field("status"), "open")"#] {
        assert_eq!(format(&parse(source).unwrap()), source);
    }
}

// ts: ExpressionFormulaSource › parses, formats, and evaluates v.origin()
// ts: ExpressionFormulaSource › parses, formats, and evaluates v.parent()
// ts: ExpressionFormulaSource › round-trips an include join filter through formula source
// ts: ExpressionFormulaSource › parses, formats, and evaluates the document id helpers
#[test]
fn origin_and_parent_in_formulas() {
    let (doc, parent) = (json!({}), json!({ "customerId": "c_9" }));
    let c = Context {
        origin: "remote:replica-1:sales",
        doc_id: Some("line_a"),
        parent: Some(Parent { doc_id: "inv_1", doc: &parent }),
        ..Context::of(&doc)
    };
    for (source, e, result) in [
        ("v.origin()", v::origin(), "remote:replica-1:sales"),
        (r#"v.parent("customerId")"#, v::parent("customerId"), "c_9"),
        ("v.docId()", v::doc_id(), "line_a"),
        ("v.parentDocId()", v::parent_doc_id(), "inv_1"),
    ] {
        assert_eq!(eval(&e, &c), val(result));
        same(source, e);
    }
    same(r#"v.eq(v.field("invoiceId"), v.parentDocId())"#, v::eq(v::field("invoiceId"), v::parent_doc_id()));
}

// ts: ExpressionFormulaSource › parses, formats, and evaluates metadata and attachment helpers
// ts: ExpressionFormulaSource › parses, formats, and evaluates view row count helpers
#[test]
fn metadata_and_counts_in_formulas() {
    let doc = json!({ "_attachments": [{ "fileName": "a.txt", "size": 10 }, { "fileName": "b.png", "size": 25 }] });
    let c = Context {
        created_at: iso("2026-04-01T09:00:00.000Z"),
        last_modified_at: iso("2026-04-03T15:30:00.000Z"),
        decryption_key_id: Some("default"),
        counts: COUNTS,
        ..Context::of(&doc)
    };
    for (source, e, result) in [
        ("v.createdAt()", v::created_at(), json!("2026-04-01T09:00:00.000Z")),
        ("v.lastModifiedAt()", v::last_modified_at(), json!("2026-04-03T15:30:00.000Z")),
        ("v.decryptionKeyId()", v::decryption_key_id(), json!("default")),
        ("v.attachmentNames()", v::attachment_names(), json!(["a.txt", "b.png"])),
        ("v.attachmentLengths()", v::attachment_lengths(), json!([10, 25])),
        ("v.attachmentCount()", v::attachment_count(), json!(2)),
        ("v.childCount()", v::child_count(), json!(3)),
        ("v.childCategoryCount()", v::child_category_count(), json!(1)),
        ("v.childDocumentCount()", v::child_document_count(), json!(2)),
        ("v.descendantCount()", v::descendant_count(), json!(8)),
        ("v.descendantCategoryCount()", v::descendant_category_count(), json!(2)),
        ("v.descendantDocumentCount()", v::descendant_document_count(), json!(6)),
        ("v.siblingCount()", v::sibling_count(), json!(7)),
    ] {
        assert_eq!(eval(&e, &c), Some(result));
        same(source, e);
    }
}

// ts: ExpressionFormulaSource › flags likely boolean formulas and rejects unknown let references
#[test]
fn likely_boolean() {
    assert!(parse(r#"v.and(v.exists(v.field("status")), v.eq(v.field("status"), v.string("open")))"#).unwrap().is_likely_boolean());
    assert!(!v::field("status").is_likely_boolean());
    let e = parse(r#"v.let({ status: v.field("status") }, ({ missing }) => missing)"#).unwrap_err();
    assert_eq!(e.message, "Unknown let binding 'missing'");
}

// ts: ExpressionFormulaSource › formats nested multi-argument boolean wrappers across lines
// ts: ExpressionFormulaSource › parses and formats left/right string helpers
#[test]
fn layout() {
    let source = "v.and(\n  v.eq(v.field(\"type\"), 123),\n  v.eq(v.field(\"type\"), 456),\n)";
    same(source, v::and([v::eq(v::field("type"), 123), v::eq(v::field("type"), 456)]));
    same(r#"v.left(v.field("code"), "_d")"#, v::left(v::field("code"), "_d"));
    same(r#"v.right(v.field("code"), 2)"#, v::right(v::field("code"), 2));
}

// ts: ExpressionFormulaSource › parses and round-trips decryptField, decryptJson, and json helpers
// ts: ExpressionFormulaSource › round-trips a decryptJson with a key but no path via an empty path argument
#[test]
fn decryption_in_formulas() {
    let (contact, key) = ("contact_encrypted", || Some(v::field("contact_encrypted_key")));
    same(r#"v.decryptField("user_details_encrypted")"#, v::decrypt(SECRET, None));
    same(r#"v.decryptField("contact_encrypted", v.field("contact_encrypted_key"))"#, v::decrypt(contact, key()));
    same(r#"v.decryptJson("user_details_encrypted")"#, v::decrypt_json(SECRET, None, None));
    same(r#"v.decryptJson("user_details_encrypted", "address.city")"#, v::decrypt_json(SECRET, Some("address.city"), None));
    same(
        r#"v.decryptJson("contact_encrypted", "email", v.field("contact_encrypted_key"))"#,
        v::decrypt_json(contact, Some("email"), key()),
    );
    same(r#"v.decryptJson("contact_encrypted", "", v.field("contact_encrypted_key"))"#, v::decrypt_json(contact, None, key()));
    same(r#"v.json("profile")"#, v::json("profile", None));
    same(r#"v.json("profile", "address.city")"#, v::json("profile", Some("address.city")));
}

// ts: ExpressionMetadata › covers every builder helper exactly once
#[test]
fn every_helper_is_described() {
    let own = [
        "literal",
        "string",
        "number",
        "boolean",
        "field",
        "value",
        "origin",
        "parent",
        "ifElse",
        "let",
        "decryptField",
        "decryptJson",
        "json",
    ];
    let known = Op::ALL.iter().map(|(_, h)| *h).chain(own).map(String::from).collect();
    assert_eq!(sorted(helpers::all().iter().map(|h| h.name.clone()).collect()), sorted(known));
    // All examples are formulas.
    for e in helpers::all().iter().flat_map(|h| &h.examples) {
        let once = format(&parse(e).unwrap_or_else(|x| panic!("{e}: {x}")));
        assert_eq!(format(&parse(&once).unwrap()), once);
    }
}

// ts: ExpressionMetadata › provides structured lookup metadata for editor integrations
#[test]
fn descriptions() {
    let about = |name: &str| {
        let h = helpers::get(name).unwrap();
        (h.category.as_str(), h.signature.as_str(), h.return_type.as_str())
    };
    let path = &helpers::get("field").unwrap().arguments[0];
    assert_eq!((path.name.as_str(), path.kind.as_str()), ("path", "field-path"));
    assert_eq!(about("field").1, "field(path)");
    assert_eq!((about("let").0, about("let").2), ("control-flow", "Expression<T>"));
    assert_eq!((about("left").0, about("left").1), ("string", "left(value, by)"));
    assert_eq!(about("createdAt"), ("context", "createdAt()", "Expression<string | null>"));
    assert_eq!(helpers::get("createdAt").unwrap().examples, ["v.createdAt()"]);
    assert_eq!(about("lastModifiedAt"), ("context", "lastModifiedAt()", "Expression<string | null>"));
    assert_eq!(helpers::get("lastModifiedAt").unwrap().examples, ["v.lastModifiedAt()"]);
    assert_eq!(about("decryptionKeyId"), ("context", "decryptionKeyId()", "Expression<string | null>"));
    assert_eq!(about("attachmentCount"), ("context", "attachmentCount()", "Expression<number>"));
    assert_eq!(about("descendantDocumentCount"), ("context", "descendantDocumentCount()", "Expression<number>"));
    assert!(helpers::get("nothing").is_none());
}

/// Same results as JavaScript where the languages differ.
#[test]
fn like_javascript() {
    let doc = json!({ "n": 1.5, "s": "a😀b", "list": ["a", ["b", "a", 1, "1", null, ""]], "tags": "|a|b|" });
    let of = |source: &str| -> Val<'static> { on(parse(source).unwrap(), &doc).map(Cow::Owned) };
    for (source, result) in [
        ("v.add(0.1, 0.2)", json!(0.30000000000000004)),
        ("v.mul(1.5, 2)", json!(3)),
        ("v.div(1, 0)", Value::Null),
        ("v.mod(-7, 3)", json!(-1)),
        (r#"v.toNumber(" 12e2 ")"#, json!(1200)),
        (r#"v.toNumber("0x10")"#, json!(16)),
        (r#"v.toNumber("inf")"#, Value::Null),
        ("v.toString(1.50)", json!("1.5")),
        ("v.toString(100000000000000000000000)", json!("1e+23")),
        ("v.toString(0.0000001)", json!("1e-7")),
        ("v.toString([1, [2, null], \"x\"])", json!("1,2,,x")),
        (r#"v.toBoolean(" No ")"#, json!(false)),
        ("v.eq(1, 1.0)", json!(true)),
        (r#"v.eq("1", 1)"#, json!(false)),
        (r#"v.left(v.field("s"), 3)"#, json!("a😀")),
        (r#"v.right(v.field("s"), 1)"#, json!("b")),
        (r#"v.field("list.1.0")"#, json!("b")),
        (r#"v.union(v.field("list"), "c")"#, json!(["a", "b", 1, "1", "c"])),
        (r#"v.split(v.field("tags"), "|")"#, json!(["a", "b"])),
        (r#"v.pathJoin(" a ", null, "b")"#, json!("a\\b")),
        (r#"v.datePart("2026-11-05", "quarter")"#, json!("Q4")),
        (r#"v.datePart("2026-11-05", "day")"#, json!("05")),
        (r#"v.datePart("x", "day")"#, Value::Null),
        (r#"v.inFolder("mail")"#, json!(false)),
        (r#"v.let({ a: 1, b: v.add(a, 1) }, ({ a, b }) => v.let({ a: 5 }, ({ a }) => v.add(a, b)))"#, json!(7)),
    ] {
        assert_eq!(of(source).as_deref(), Some(&result), "{source}");
    }
    // Deeply nested input is refused instead of overflowing the stack.
    assert!(parse(&"(".repeat(100_000)).is_err());
    let e = parse("v.eq(\"ü😀\", ?)").unwrap_err();
    assert_eq!((e.index, e.message.as_str()), (12, "Expected identifier"));
}
