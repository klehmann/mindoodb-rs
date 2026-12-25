//! Rules and policies as administrators write them, the services a policy names, and
//! what is handed out to people and groups. The comments name the TypeScript tests.
mod common;
use common::*;
use mindoodb_core::access::{Content, Decision, Rules, Who};
use mindoodb_core::audience::{App, Audience, SyncSetup};
use mindoodb_core::keys::KeyBag;
use mindoodb_core::people::{Device, UserChange};
use mindoodb_core::policy::*;
use mindoodb_core::rights::Rule;
use mindoodb_core::trust::HEAD;
use mindoodb_core::{now_ms, Tenant};
use serde_json::{json, Value};

const ME: &str = "CN=testuser/O=testtenant";
const OTHER: &str = "CN=otheruser/O=testtenant";

fn has<T>(r: anyhow::Result<T>, part: &str) {
    let text = why(r);
    assert!(text.contains(part), "{text}");
}
fn admin() -> &'static mindoodb_core::Identity {
    &people().admin_key
}

// ts: AccessControlSchema › accepts a well-formed allow rule
// ts: AccessControlSchema › rejects an unknown rule type
// ts: AccessControlSchema › rejects an invalid action and empty users_hashes
// ts: LlmEndpointPolicy › requires llm_voice rules to be tenant-wide and content-free
// ts: LlmEndpointPolicy › requires llm_use rules to be tenant-wide and content-free
// ts: AuthorScopedReadPolicy › refuses withfields on doc_read_all rules
#[test]
fn rules_are_checked() {
    let rule = |op: &str, more: Value| {
        let mut r = json!({ "type": op, "dbid": "*", "action": "allow", "users_hashes": ["$everyone"] });
        for (k, v) in more.as_object().unwrap() {
            r[k] = v.clone();
        }
        check_rule(&r)
    };
    let editors = json!([{ "key": "myeditors", "op": "containsAny", "value": "${user.usernames}" }]);
    rule("doc_change", json!({ "withfields": editors })).unwrap();
    has(rule("doc_frobnicate", json!({})), "unknown type");
    has(rule("doc_change", json!({ "action": "maybe" })), "invalid action");
    has(rule("doc_change", json!({ "users_hashes": [] })), "users_hashes");
    has(rule("doc_change", json!({ "dbid": "" })), "dbid");
    for op in ["doc_read", "doc_read_all", "doc_deposit"] {
        rule(op, json!({ "dbid": "inbox" })).unwrap();
        has(rule(op, json!({ "withfields": editors })), op);
    }
    for op in ["llm_use", "llm_voice"] {
        rule(op, json!({})).unwrap();
        has(rule(op, json!({ "dbid": "main" })), "tenant-wide");
        has(rule(op, json!({ "withfields": editors })), "withfields");
    }
    for op in ["doc_read", "doc_deposit"] {
        rule(op, json!({ "dbid": "mbusy_*" })).unwrap();
    }
    has(rule("doc_change", json!({ "dbid": "crm_*" })), "prefix pattern");
    rule("doc_deposit", json!({ "maxRecipients": 100, "docIdPrefixes": ["proposal_"] })).unwrap();
    for bad in [
        json!({ "maxRecipients": 0 }),
        json!({ "maxRecipients": 101 }),
        json!({ "maxRecipients": 1.5 }),
        json!({ "docIdPrefixes": ["a b"] }),
    ] {
        assert!(rule("doc_deposit", bad).is_err());
    }
    has(rule("doc_create", json!({ "maxRecipients": 3 })), "only valid on doc_deposit");
    has(rule("doc_create", json!({ "docIdPrefixes": ["x"] })), "only valid on doc_deposit");
}

// ts: AccessControlSchema › rejects an unknown operator
// ts: AccessControlSchema › rejects an unknown placeholder
// ts: AccessControlSchema › rejects when:before on doc_create (no before state exists)
// ts: AccessControlSchema › accepts unchanged without a value and rejects `when` on it
// ts: AccessControlSchema › validates the memberOfFieldGroup template
#[test]
fn conditions_are_checked() {
    let check = |v: Value, op: &str| check_clause(&v, op);
    has(check(json!({ "key": "x", "op": "matches", "value": "y" }), "doc_change"), "unknown operator");
    has(check(json!({ "key": "", "op": "exists" }), "doc_change"), "`key`");
    has(check(json!({ "key": "x", "op": "equals", "value": "${user.unknown}" }), "doc_change"), "unknown placeholder");
    has(check(json!({ "key": "x", "op": "exists", "when": "later" }), "doc_change"), "invalid `when`");
    let editors = json!({ "key": "e", "op": "containsAny", "value": "${user.usernames}", "when": "before" });
    check(editors.clone(), "doc_change").unwrap();
    has(check(editors, "doc_create"), "before");
    for op in ["doc_change", "doc_create"] {
        check(json!({ "key": "status", "op": "unchanged" }), op).unwrap();
    }
    for when in ["before", "after"] {
        has(check(json!({ "key": "status", "op": "unchanged", "when": when }), "doc_change"), "does not accept `when`");
    }
    let group = |value: Value| check(json!({ "key": "roomId", "op": "memberOfFieldGroup", "value": value }), "doc_change");
    group(json!("roomapprovers-{value}")).unwrap();
    group(json!("{value}")).unwrap();
    for bad in [Value::Null, json!(5), json!(["a-{value}"]), json!("${user.groups}")] {
        has(group(bad), "template string");
    }
    for bad in ["roomapprovers", "{value}-{value}"] {
        has(group(json!(bad)), "exactly once");
    }
}

// ts: AccessControlSchema › defaults snapshot to denied and the rest to allowed
// ts: AccessControlSchema › lets a DB policy override the tenant default
// ts: AccessControlSchema › propagates the master switch from either layer
// ts: AuthorScopedReadPolicy › defaults to all and layers per database
// ts: AuthorScopedReadPolicy › parses and validates the field
// ts: AuthorScopedReadPolicy › scope own: only an allow rule opens everything, deny overrides
// ts: AuthorScopedReadPolicy › no policy or the master switch: everyone reads everything
#[test]
fn a_database_overrides_the_tenant() {
    let rules = |tenant: Value, db: Option<Value>| Rules {
        default: Some(tenant),
        databases: db.into_iter().map(|v| ("inbox".to_string(), v)).collect(),
        rules: vec![],
    };
    let who = |h: &str| Who { hashes: [h.to_string(), "$everyone".into()].into(), ..Default::default() };
    let may = |r: &Rules, op: &str| r.decide(op, "inbox", &who("alice"), Content::Unknown).allowed;
    let r = rules(json!({}), None);
    assert!(["doc_create", "doc_change", "doc_delete", "doc_undelete", "doc_read"].iter().all(|op| may(&r, op)));
    assert!(!may(&r, "doc_snapshot"));
    let deny = json!({ "denyDocChange": true });
    assert!(
        !may(&rules(deny.clone(), None), "doc_change") && may(&rules(deny.clone(), Some(json!({ "denyDocChange": false }))), "doc_change")
    );
    let off = json!({ "disableAllAccessChecksAndPolicies": true });
    assert!(may(&rules(off.clone(), Some(deny.clone())), "doc_change"));
    let mut both = deny.clone();
    both["disableAllAccessChecksAndPolicies"] = json!(true);
    assert!(may(&rules(json!({}), Some(both)), "doc_change"));

    let own = json!({ "docReadScope": "own" });
    let all = |r: &Rules, h: &str| r.decide_read_all("inbox", &who(h)).allowed;
    assert!(all(&rules(json!({}), None), "alice") && all(&rules(own.clone(), Some(json!({ "docReadScope": "all" }))), "alice"));
    assert!(all(&rules(json!({ "docReadScope": "nonsense" }), None), "alice"));
    assert!(all(&Rules::default(), "alice") && all(&rules(off, Some(own.clone())), "alice"));
    let mut r = rules(json!({}), Some(own.clone()));
    assert!(!all(&r, "alice") && r.decide_read_all("main", &who("alice")).allowed);
    let rule = |id: &str, whom: &str, action: &str| json!({ "ruleId": id, "type": "doc_read_all", "dbid": "inbox", "action": action, "users_hashes": [whom] });
    r.rules = vec![rule("r", "alice", "allow")];
    assert!(all(&r, "alice") && !all(&r, "bob"));
    r.rules = vec![rule("r", "$everyone", "allow"), rule("d", "alice", "deny")];
    assert!(!all(&r, "alice") && all(&r, "bob"));

    check_policy(&own, false).unwrap();
    has(check_policy(&json!({ "docReadScope": "mine" }), false), "docReadScope");
    for bad in [
        json!({ "internalMail": "on" }),
        json!({ "guestMeetings": "rules" }),
        json!({ "freeBusyWeeksAhead": 53 }),
        json!({ "calendarShareMax": "none" }),
        json!({ "internalMailLimits": { "maxMailsPerHour": 0 } }),
        json!({ "guestTicketLimits": { "other": 1 } }),
        json!({ "personalDatabasePrefixes": ["Notes_"] }),
        json!({ "databaseCreationPolicy": "closed" }),
        json!({ "requireMetadataSignatureSince": -1 }),
    ] {
        has(check_policy(&bad, false), bad.as_object().unwrap().keys().next().unwrap());
    }
    has(check_policy(&json!({ "personalDatabasePrefixes": ["notes_"] }), true), "tenant-level");
}

// ts: LlmEndpointPolicy › keeps string patterns and the default endpoint, dropping malformed members
// ts: LlmEndpointPolicy › is part of the parsed default policy
// ts: LlmEndpointPolicy › rejects malformed blocks before they are written
// ts: LlmEndpointPolicy › parses and validates denyUse
// ts: LlmEndpointPolicy › parses the voice part leniently and keeps it in the llm block
// ts: LlmEndpointPolicy › validates the voice part before it is written
#[test]
fn language_models() {
    let some = |v: Value| read_llm(&v).unwrap();
    assert_eq!(
        some(
            json!({ "allowedEndpoints": [" https://llm.example.com/* ", 3, "", "http://localhost:*"], "defaultEndpoint": "https://llm.example.com/v1", "x": 1 })
        ),
        json!({ "allowedEndpoints": ["https://llm.example.com/*", "http://localhost:*"], "defaultEndpoint": "https://llm.example.com/v1" })
    );
    assert_eq!(some(json!({ "allowedEndpoints": "nope", "defaultEndpoint": 5, "denyUse": "yes", "voice": [] })), json!({}));
    assert_eq!(
        some(json!({ "allowedEndpoints": [], "denyUse": true, "voice": {} })),
        json!({ "allowedEndpoints": [], "denyUse": true, "voice": {} })
    );
    assert!(read_llm(&Value::Null).is_none() && read_llm(&json!(["x"])).is_none());
    assert_eq!(
        some(json!({ "voice": {
            "allowedProviders": [" openai-live ", "Gemini Live", 3, "gemini-live"],
            "allowedEndpoints": ["https://eu.api.openai.com/*", ""],
            "allowedRegions": ["eu", "EU", "x"],
            "localOnly": true,
            "denyUse": "no",
        } })),
        json!({ "voice": {
            "allowedProviders": ["openai-live", "gemini-live"],
            "allowedEndpoints": ["https://eu.api.openai.com/*"],
            "allowedRegions": ["eu"],
            "localOnly": true,
        } })
    );

    has(check_llm(&json!("x")), "must be an object");
    has(check_llm(&json!({ "allowedEndpoints": "https://a" })), "array");
    for bad in ["ftp://a", "https://a b", "**x", "https://"] {
        has(check_llm(&json!({ "allowedEndpoints": [bad] })), "http(s)");
    }
    for bad in ["https://u:p@a.example/v1", "https://a.example/v1?key=1", "https://a.example/#x", "a.example", "https:///v1"] {
        has(check_llm(&json!({ "defaultEndpoint": bad })), "defaultEndpoint");
    }
    has(check_llm(&json!({ "models": [] })), "not a known field");
    has(check_llm(&json!({ "denyUse": 1 })), "denyUse must be a boolean");
    for good in [
        json!({ "allowedEndpoints": ["https://llm.example.com/*", "http://localhost:*", "*"], "defaultEndpoint": "http://10.0.0.7:11434/v1" }),
        json!({}),
        json!({ "denyUse": true }),
        json!({ "voice": { "allowedProviders": [] } }),
        json!({ "voice": { "allowedProviders": ["openai-live", "local"], "allowedEndpoints": ["https://eu.api.openai.com/*"], "allowedRegions": ["eu", "local"], "localOnly": false, "denyUse": true } }),
    ] {
        check_policy(&json!({ "llm": good }), false).unwrap();
    }
    for (bad, part) in [
        (json!("x"), "must be an object"),
        (json!({ "languages": [] }), "not a known field"),
        (json!({ "allowedProviders": ["Open AI"] }), "provider kind"),
        (json!({ "allowedRegions": ["europe-west4"] }), "region token"),
        (json!({ "allowedEndpoints": ["wss://x"] }), "http(s)"),
        (json!({ "localOnly": "yes" }), "localOnly must be a boolean"),
        (json!({ "denyUse": 1 }), "denyUse must be a boolean"),
    ] {
        has(check_voice(&bad), part);
    }
}

// ts: MediaGatewayPolicy › accepts bare origins only
// ts: MediaGatewayPolicy › keeps strings and drops malformed members when reading
// ts: MediaGatewayPolicy › validates a block before it is written
// ts: EventGatewayPolicy › accepts bare https origins (http on loopback) only
// ts: EventGatewayPolicy › keeps strings and drops malformed members when reading
// ts: EventGatewayPolicy › validates a block before it is written
// ts: EventGatewayPolicy › accepts http on *.localhost for the gateway and the site addresses
// ts: EventGatewayPolicy › keeps the media gateway on exact loopback hosts for http
// ts: EventGatewayPolicy › validates the site addresses eventsUrl and bookingUrl like gatewayUrl
#[test]
fn gateways() {
    let both: [fn(&str) -> bool; 2] = [is_media_gateway, is_event_gateway];
    for ok in both {
        for good in
            ["https://x.example.com", "https://x.example.com:8443", "http://127.0.0.1:4310", "http://localhost:4310", "http://[::1]:8080"]
        {
            assert!(ok(good), "{good}");
        }
        for bad in [
            "http://x.example.com",
            "https://x.example.com/",
            "https://x.example.com/api",
            "https://user:pw@x.example.com",
            "https://x.example.com?x=1",
            "https://x.example.com#x",
            "wss://x.example.com",
            "x.example.com",
            "https://*.example.com",
            // A browser would write these differently.
            "https://X.example.com",
            "https://x.example.com:443",
            "http://localhost:80",
            "https://x.example.com:08443",
            "https://127.1",
            "https://",
            "http://localhost.example.com",
            "http://evil-localhost:4780",
            "http://*.localhost:4780",
            "http://gw.localhost:4780/",
        ] {
            assert!(!ok(bad), "{bad}");
        }
    }
    let local = ["http://e-acme.localhost:4780", "http://gw.localhost"];
    assert!(local.iter().all(|u| is_event_gateway(u) && !is_media_gateway(u)));
    assert!(["wss://media.example.com", "https://media.example.com", "ws://127.0.0.1:7880"].iter().all(|u| is_media_server(u)));
    assert!(["ws://media.example.com", "wss://media.example.com/rtc", "wss://*"].iter().all(|u| !is_media_server(u)));

    let (gw, media) = ("https://calls.example.com", "wss://media.example.com");
    assert_eq!(
        read_media(&json!({ "gatewayUrl": " https://calls.example.com ", "mediaUrls": [media, 3, " "] })),
        Some(json!({ "gatewayUrl": gw, "mediaUrls": [media] }))
    );
    assert_eq!(read_media(&json!({ "gatewayUrl": 5, "mediaUrls": "wss://a" })), Some(json!({})));
    assert_eq!(
        read_events(&json!({ "gatewayUrl": gw, "eventsUrl": " https://e.example.com ", "bookingUrl": 7, "other": "https://x.example" })),
        Some(json!({ "gatewayUrl": gw, "eventsUrl": "https://e.example.com" }))
    );
    assert!([read_media(&json!([gw])), read_media(&Value::Null), read_events(&json!([gw])), read_events(&Value::Null)]
        .iter()
        .all(Option::is_none));

    for good in [json!({}), json!({ "gatewayUrl": gw }), json!({ "gatewayUrl": gw, "mediaUrls": [media, "https://media.example.com"] })] {
        check_policy(&json!({ "media": good }), false).unwrap();
    }
    let many: Vec<String> = (0..11).map(|i| format!("wss://m{i}.example.com")).collect();
    for (bad, part) in [
        (json!(gw), "must be an object"),
        (json!({ "gatewayUrl": "http://calls.example.com" }), "gatewayUrl"),
        (json!({ "gatewayUrl": gw, "mediaUrls": media }), "array"),
        (json!({ "gatewayUrl": gw, "mediaUrls": ["wss://*.example.com"] }), "mediaUrls entry"),
        (json!({ "gatewayUrl": gw, "mediaUrls": many }), "at most 10"),
        (json!({ "mediaUrls": [media] }), "needs media.gatewayUrl"),
        (json!({ "gatewayUrl": gw, "secret": "x" }), "not a known field"),
    ] {
        has(check_media(&bad), part);
    }
    for good in [
        json!({}),
        json!({ "gatewayUrl": gw, "eventsUrl": "https://events.acme.org", "bookingUrl": "https://b-acme.example.com" }),
        json!({ "gatewayUrl": "http://localhost:4780", "eventsUrl": local[0] }),
        json!({ "gatewayUrl": "http://gw.localhost:4780" }),
    ] {
        check_policy(&json!({ "events": good }), false).unwrap();
    }
    for (bad, part) in [
        (json!(gw), "must be an object"),
        (json!({ "gatewayUrl": "http://events.example.com" }), "gatewayUrl"),
        (json!({ "gatewayUrl": gw, "secret": "x" }), "not a known field"),
        (json!({ "gatewayUrl": gw, "eventsUrl": "http://events.acme.org" }), "events.eventsUrl"),
        (json!({ "gatewayUrl": gw, "bookingUrl": "https://acme.org?x=1" }), "events.bookingUrl"),
        (json!({ "gatewayUrl": gw, "bookingUrl": 5 }), "events.bookingUrl"),
        (json!({ "eventsUrl": "https://events.acme.org" }), "need events.gatewayUrl"),
    ] {
        has(check_events(&bad), part);
    }
}

// ts: LlmEndpointPolicy › is null without a policy and without an llm block
// ts: LlmEndpointPolicy › round-trips the admin-written block and lifts it again with {}
// ts: LlmEndpointPolicy › is tenant-level only and applies even with the master switch on (as new tenants have it)
// ts: LlmEndpointPolicy › refuses to write an invalid block
// ts: LlmEndpointPolicy › round-trips the voice part
// ts: MediaGatewayPolicy › is null without a policy and without a media block
// ts: MediaGatewayPolicy › round-trips the admin-written block, keeps it across other writes and clears it with {}
// ts: MediaGatewayPolicy › is tenant-level only and applies even with the master switch on (as new tenants have it)
// ts: MediaGatewayPolicy › refuses to write an invalid block
// ts: EventGatewayPolicy › is null without a policy and without an events block
// ts: EventGatewayPolicy › round-trips the block next to media, keeps it across other writes and clears it with {}
// ts: EventGatewayPolicy › round-trips the site addresses and replaces the block as a whole
// ts: EventGatewayPolicy › is tenant-level only, applies with the master switch on, and refuses invalid origins
#[test]
fn services_in_the_policy() {
    let t = tenant();
    let set = |fields: &[(&str, Value)]| t.set_policy(admin(), None, fields);
    let none = || t.llm_policy().unwrap().is_none() && t.media_policy().unwrap().is_none() && t.events_policy().unwrap().is_none();
    assert!(none());
    set(&[]).unwrap();
    assert!(none());

    let llm = json!({ "allowedEndpoints": ["https://llm.example.com/v1", "http://localhost:*"], "defaultEndpoint": "https://llm.example.com/v1" });
    let media = json!({ "gatewayUrl": "https://calls.example.com", "mediaUrls": ["wss://media.example.com"] });
    let events =
        json!({ "gatewayUrl": "https://gw.example.com", "eventsUrl": "https://events.acme.org", "bookingUrl": "https://b.example.com" });
    set(&[("llm", llm.clone()), ("media", media.clone()), ("events", events.clone())]).unwrap();
    // Another field leaves them alone.
    set(&[("denyDocDelete", json!(true)), ("disableAllAccessChecksAndPolicies", json!(true))]).unwrap();
    assert_eq!(t.llm_policy().unwrap(), Some(llm));
    assert_eq!(t.media_policy().unwrap(), Some(media));
    assert_eq!(t.events_policy().unwrap(), Some(events));
    // A block is replaced as a whole.
    let voice = json!({ "voice": { "allowedProviders": ["openai-live"], "allowedRegions": ["eu"], "localOnly": false } });
    for next in [json!({ "allowedEndpoints": [] }), json!({}), json!({ "allowedEndpoints": ["*"] }), voice] {
        set(&[("llm", next.clone())]).unwrap();
        assert_eq!(t.llm_policy().unwrap(), Some(next));
    }
    let local = json!({ "gatewayUrl": "http://127.0.0.1:4310" });
    set(&[("media", local.clone()), ("events", local.clone())]).unwrap();
    assert_eq!((t.media_policy().unwrap(), t.events_policy().unwrap()), (Some(local.clone()), Some(local.clone())));
    set(&[("events", json!({}))]).unwrap();
    assert_eq!((t.media_policy().unwrap(), t.events_policy().unwrap()), (Some(local), None));
    set(&[("media", json!({}))]).unwrap();
    assert!(t.media_policy().unwrap().is_none());

    for (k, v, part) in [
        ("llm", json!({ "allowedEndpoints": ["javascript:alert(1)"] }), "http(s)"),
        ("llm", json!({ "voice": { "allowedRegions": ["Europe"] } }), "region token"),
        ("media", json!({ "gatewayUrl": "https://calls.example.com/path" }), "gatewayUrl"),
        ("media", json!({ "gatewayUrl": "https://calls.example.com", "mediaUrls": ["wss://*"] }), "mediaUrls entry"),
        ("events", json!({ "gatewayUrl": "https://events.example.com/path" }), "gatewayUrl"),
        ("events", json!({ "gatewayUrl": "https://e.example.com", "eventsUrl": "https://events.acme.org/web" }), "eventsUrl"),
    ] {
        has(set(&[(k, v)]), part);
        has(t.set_policy(admin(), Some("main"), &[(k, json!({}))]), "tenant-level");
    }
    assert!(t.media_policy().unwrap().is_none() && t.events_policy().unwrap().is_none());

    // Written by something that did not check.
    write_as_admin(
        &t,
        "acl_defaultpolicy",
        &[("form", json!("accesscontrol")), ("type", json!("defaultpolicy")), ("media", json!({ "gatewayUrl": "https://*.example.com" }))],
    );
    assert!(t.media_policy().unwrap().is_none());
}

// ts: LlmEndpointPolicy › allows everyone when nothing is configured
// ts: LlmEndpointPolicy › denyUse blocks members unless an allow rule matches one of their groups
// ts: LlmEndpointPolicy › a deny rule wins over an allow rule and over the open baseline
// ts: LlmEndpointPolicy › applies with the master switch on and leaves the database gates alone
// ts: LlmEndpointPolicy › rejects database-scoped llm_use rules
// ts: LlmEndpointPolicy › needs the assistant itself, and voice.denyUse plus llm_voice rules decide on top
#[test]
fn who_may_use_the_assistant() {
    let rule = |id, op, deny| Rule { id, op, deny, users: &[ME], ..Default::default() };
    let rule_of = |d: anyhow::Result<Decision>| d.map(|d| (d.allowed, d.rule.unwrap_or_default())).unwrap();
    let t = tenant();
    assert!(t.can_use_llm().unwrap().allowed && t.can_use_voice().unwrap().allowed);
    // Without any policy the rule still applies.
    t.set_rule(admin(), &rule("no", "llm_use", true)).unwrap();
    assert_eq!(rule_of(t.can_use_llm()), (false, "no".into()));
    t.set_rule(admin(), &rule("yes", "llm_use", false)).unwrap();
    assert!(!t.can_use_llm().unwrap().allowed);
    has(t.set_rule(admin(), &Rule { db: "main", ..rule("x", "llm_use", false) }), "tenant-wide");

    let t = tenant();
    let off = ("disableAllAccessChecksAndPolicies", json!(true));
    t.set_policy(admin(), None, &[("llm", json!({ "denyUse": true })), off]).unwrap();
    assert!(!t.can_use_llm().unwrap().allowed && t.open_db("main").is_ok());
    t.set_rule(admin(), &Rule { id: "ai", op: "llm_use", groups: &["AI-users"], ..Default::default() }).unwrap();
    assert!(!t.can_use_llm().unwrap().allowed);
    t.add_to_group(admin(), "ai-users", &[ME]).unwrap();
    assert_eq!(rule_of(t.can_use_llm()), (true, "ai".into()));

    t.set_policy(admin(), None, &[("llm", json!({ "voice": { "denyUse": true } }))]).unwrap();
    assert_eq!(t.can_use_voice().unwrap().reason, "denied by baseline policy for llm_voice");
    assert!(t.can_use_llm().unwrap().allowed);
    t.set_rule(admin(), &rule("voice", "llm_voice", false)).unwrap();
    assert_eq!(rule_of(t.can_use_voice()), (true, "voice".into()));
    t.set_rule(admin(), &rule("no", "llm_use", true)).unwrap();
    assert_eq!(rule_of(t.can_use_voice()), (false, "no".into()));
}

// ts: AccessControlAdminApi › creates, lists, filters, and deletes rules
// ts: AccessControlAdminApi › canDo predicts the current user's permission against the head policy
// ts: AccessControlAdminApi › wasAllowedAt evaluates against the directory state at a past trusted time
#[test]
fn rules_are_managed() {
    let t = tenant();
    assert!(t.can_do("doc_create", "crm", None).unwrap().allowed);
    t.set_policy(admin(), None, &[]).unwrap();
    t.set_rule(admin(), &Rule { id: "r-create", op: "doc_create", db: "crm", pseudo: &["$everyone"], ..Default::default() }).unwrap();
    t.set_rule(admin(), &Rule { id: "r-change", op: "doc_change", db: "hr", deny: true, pseudo: &["$everyone"], ..Default::default() })
        .unwrap();
    let all = Rule { id: "r-all", op: "doc_delete", users: &[ME], groups: &["Staff"], description: Some("why"), ..Default::default() };
    t.set_rule(admin(), &all).unwrap();
    let ids = |op: Option<&str>, db: Option<&str>| {
        let mut ids: Vec<String> = t.list_rules(op, db).unwrap().into_iter().map(|r| r.id).collect();
        ids.sort();
        ids
    };
    assert_eq!(ids(None, None), ["r-all", "r-change", "r-create"]);
    assert_eq!(
        (ids(Some("doc_create"), None), ids(None, Some("crm"))),
        (vec!["r-create".to_string()], vec!["r-all".into(), "r-create".into()])
    );
    let named = t.list_rules(Some("doc_delete"), None).unwrap().remove(0);
    assert_eq!((named.users.unwrap(), named.groups.unwrap()), (vec![ME.to_string()], vec!["Staff".to_string()]));
    assert_eq!(named.rule["description"], "why");
    // Written again without one, it has none.
    t.set_rule(admin(), &Rule { description: None, ..all }).unwrap();
    assert!(t.list_rules(Some("doc_delete"), None).unwrap()[0].rule.get("description").is_none());
    assert!(t.can_do("doc_create", "crm", None).unwrap().allowed && !t.can_do("doc_change", "hr", None).unwrap().allowed);
    t.delete_rule(admin(), "r-change").unwrap();
    t.delete_rule(admin(), "never-there").unwrap();
    assert_eq!(ids(None, None), ["r-all", "r-create"]);
    assert!(t.can_do("doc_change", "hr", None).unwrap().allowed);

    t.set_policy(admin(), None, &[("denyDocCreate", json!(true))]).unwrap();
    assert!(t.can_do("doc_create", "crm", None).unwrap().allowed && !t.can_do("doc_create", "hr", None).unwrap().allowed);
    let then = |at: i64| t.was_allowed_at("doc_create", ME, "hr", at, None).unwrap().allowed;
    assert_eq!((then(1), then(HEAD), then(now_ms() + 60_000)), (true, false, false));
    // What a document would look like decides rules about fields.
    let open = json!([{ "key": "status", "op": "equals", "value": "open", "when": "after" }]);
    t.set_rule(admin(), &Rule { id: "open", op: "doc_create", db: "hr", users: &[ME], fields: Some(&open), ..Default::default() }).unwrap();
    let with = |status: &str| t.can_do("doc_create", "hr", Some(&json!({ "status": status }))).unwrap();
    assert!(with("open").allowed && with("open").by_fields && !with("closed").allowed);
}

// ts: AccessControlAdminApi › adds and removes trusted witnesses
// ts: AccessControlAdminApi › adds/removes user keys and manages remote-wipe directives
// ts: AccessControlAdminApi › revokeUser removes a specific key but leaves the user's other keys active
// ts: AccessControlAdminApi › revokeUser with no keys fully revokes the user (and a stale scalar cannot resurrect access)
// ts: AccessControlAdminApi › a fully revoked user can be re-registered with the same keys
// ts: AccessControlAdminApi › revokeUser with requestDataWipe flags the removed device for remote wipe
// ts: AccessControlAdminApi › registers a device with a label and lists it via getUserKeyPairs
// ts: AccessControlAdminApi › setKeyPairLabel sets and clears a device label
// ts: AccessControlAdminApi › getUserKeyPairs reflects per-device remote-wipe status
#[test]
fn devices_are_managed() {
    let t = tenant();
    t.trust_witness(admin(), "WITNESS KEY", None).unwrap();
    assert!(t.directory().unwrap().is_witness_at("WITNESS KEY", HEAD));
    t.distrust_witness(admin(), "WITNESS KEY").unwrap();
    assert!(!t.directory().unwrap().is_witness_at("WITNESS KEY", HEAD));

    let alice = people().other.to_public();
    t.register_user(admin(), &alice, None).unwrap();
    let (first, second) = (alice.user_signing_public_key.as_str(), "LAPTOP SIGNING");
    let active = || t.user_devices(OTHER).unwrap();
    let granted = |k: &str| t.directory().unwrap().is_granted_at(k, HEAD);
    let laptop = Device::new(second, "LAPTOP ENCRYPTION", Some("Work laptop"));
    t.add_devices(admin(), OTHER, std::slice::from_ref(&laptop)).unwrap();
    assert_eq!(active().iter().map(|d| d.label.as_deref()).collect::<Vec<_>>(), [None, Some("Work laptop")]);
    assert_eq!(active()[1].encryption_public_key, "LAPTOP ENCRYPTION");
    t.request_wipe(admin(), OTHER, &[second]).unwrap();
    assert_eq!(t.profile(OTHER).unwrap().wipe, [second]);
    t.cancel_wipe(admin(), OTHER, &[second]).unwrap();
    assert!(t.profile(OTHER).unwrap().wipe.is_empty());

    for label in ["  Alice phone  ", "   "] {
        t.update_user(admin(), OTHER, &UserChange { labels: &[(first, label)], ..Default::default() }).unwrap();
        assert_eq!(active()[0].label.as_deref(), Some(label.trim()).filter(|l| !l.is_empty()));
    }

    t.revoke_user(admin(), OTHER, Some(&[second])).unwrap();
    assert!(granted(first) && !granted(second) && active().len() == 1);
    t.request_wipe(admin(), OTHER, &[second]).unwrap();
    assert_eq!(t.profile(OTHER).unwrap().wipe, [second]);
    t.revoke_user(admin(), OTHER, None).unwrap();
    assert!(!granted(first) && active().is_empty());
    // The oldest form still names the device but no longer counts.
    assert_eq!(t.grants(OTHER).unwrap()[0].1["userSigningPublicKey"], first);
    t.register_user(admin(), &alice, None).unwrap();
    assert!(granted(first) && active().len() == 1);
}

// ts: GrantAccess › should resolve tenant-readable user details by signing public key
// ts: GrantAccess › resolves each device signing key to its own paired encryption key
// ts: GrantAccess › should gracefully handle legacy grant documents without tenant-readable user details
// ts: GrantAccess › retains a revoked device on the grant doc (revoked + revokedAt), excluded from active keys (§6.5)
// ts: GrantAccess › updateUserGrant batches details + labels + revoke + restore and recomputes identity_hashes (§6.5)
#[test]
fn who_a_device_belongs_to() {
    let t = tenant();
    let alice = people().other.to_public();
    let key = alice.user_signing_public_key.as_str();
    t.register_user(admin(), &alice, None).unwrap();
    let change = |c: UserChange| t.update_user(admin(), OTHER, &c).unwrap();
    change(UserChange { details: Some(&[("email", "a@example.com"), ("blank", " "), ("username", "x")]), ..Default::default() });
    t.add_devices(admin(), OTHER, &[Device::new("SECOND SIGNING", "SECOND ENCRYPTION", None)]).unwrap();
    let h = t.holder(&key.replace('\n', "\r\n")).unwrap().unwrap();
    assert_eq!((h.username.as_str(), &h.device.encryption_public_key), (OTHER, &alice.user_encryption_public_key));
    let details = h.details.unwrap();
    assert_eq!(
        details.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>(),
        [("email", "a@example.com"), ("username", OTHER)]
    );
    assert!(h.identity_hashes.len() > 1 && h.identity_hashes_version == 1);
    assert_eq!(t.holder("SECOND SIGNING").unwrap().unwrap().device.encryption_public_key, "SECOND ENCRYPTION");
    assert!(t.holder("nobody").unwrap().is_none());

    let before = now_ms();
    let more = [("email", "new@example.com"), ("city", "Berlin")];
    change(UserChange { details: Some(&more), labels: &[(key, "Work laptop")], revoke: &[key, "SECOND SIGNING"], ..Default::default() });
    let p = t.profile(OTHER).unwrap();
    assert_eq!(p.details.unwrap().get("city").map(String::as_str), Some("Berlin"));
    assert!(p.active.is_empty() && t.user_devices(OTHER).unwrap().is_empty() && t.holder(key).unwrap().is_none());
    let old = &p.revoked[0];
    assert_eq!((old.signing_public_key.as_str(), old.label.as_deref(), old.revoked), (key, Some("Work laptop"), true));
    assert!((before..=now_ms() + 5).contains(&old.revoked_at.unwrap()));
    let grant = &t.grants(OTHER).unwrap()[0].1;
    assert_eq!((&grant["userKeyPairs"], &grant["userSigningPublicKeys"], &grant["identity_hashes_v"]), (&json!([]), &json!([]), &json!(1)));
    assert_eq!(grant["revokedUserKeyPairs"].as_array().unwrap().len(), 2);
    change(UserChange { restore: &[key], ..Default::default() });
    let p = t.profile(OTHER).unwrap();
    assert_eq!((p.active.len(), p.revoked.len(), p.active[0].signing_public_key.as_str()), (1, 1, key));

    // From before names were stored for members.
    let hash = grant["username_hash"].as_str().unwrap();
    let old = [
        ("form", json!("useroperation")),
        ("type", json!("grantaccess")),
        ("username_hash", json!(hash)),
        ("userSigningPublicKey", json!("OLD SIGNING")),
        ("userEncryptionPublicKey", json!("OLD ENCRYPTION")),
    ];
    write_as_admin(&t, "legacy", &old);
    let h = t.holder("OLD SIGNING").unwrap().unwrap();
    assert_eq!((h.username.as_str(), h.device.encryption_public_key.as_str(), h.details), (hash, "OLD ENCRYPTION", None));
    assert_eq!((h.identity_hashes, h.identity_hashes_version), (vec![hash.to_string()], 0));
}

fn names(all: &[&str]) -> Vec<String> {
    all.iter().map(|n| n.to_string()).collect()
}

// ts: AppDistributionAdminApi › distributes an app to a pushto user; an out-of-audience user gets it in notHave
// ts: AppDistributionAdminApi › distributes an app to a group; members get it, pull wins on overlap
// ts: AppDistributionAdminApi › reflects a version change on re-publish
// ts: AppDistributionAdminApi › rejects disjoint-set violations and missing grants
#[test]
fn apps_for_people_and_groups() {
    let t = tenant();
    let b = second_device(&t);
    let data = json!({ "label": "Todo", "entryUrl": "https://app-todo.example.com" });
    let app = App {
        id: "app-todo".into(),
        version: "1.0.0".into(),
        title: "Todo Manager".into(),
        comment: Some("Team todo app".into()),
        data,
        prepared_by: "someone".into(),
        audience: Audience { users: names(&[OTHER]), ..Default::default() },
    };
    t.publish_app(admin(), &app).unwrap();
    assert_eq!(t.apps().unwrap(), std::slice::from_ref(&app));
    copy_directory(&t, &b);
    let ids = |t: &Tenant, who: &str| {
        let a = t.apps_for(who).unwrap();
        (a.have.into_iter().map(|a| a.id).collect::<Vec<_>>(), a.not_have)
    };
    let (yes, no) = ((names(&["app-todo"]), vec![]), (vec![], names(&["app-todo"])));
    assert_eq!((ids(&b, OTHER), ids(&b, ME)), (yes.clone(), no.clone()));

    let next = App { version: "2.0.0".into(), data: json!({ "label": "Todo v2" }), comment: None, ..app.clone() };
    t.publish_app(admin(), &next).unwrap();
    assert_eq!(t.apps_for(OTHER).unwrap().have, [next]);

    t.add_to_group(admin(), "engineers", &[OTHER, ME]).unwrap();
    let audience = Audience { groups: names(&["Engineers"]), not_users: names(&[ME]), ..Default::default() };
    t.publish_app(admin(), &App { audience, ..app.clone() }).unwrap();
    copy_directory(&t, &b);
    assert_eq!((ids(&b, OTHER), ids(&b, ME)), (yes, no));

    let with = |audience: Audience| t.publish_app(admin(), &App { audience, ..app.clone() });
    has(with(Audience { users: names(&[OTHER]), not_users: names(&[OTHER]), ..Default::default() }), "disjoint");
    has(with(Audience { users: names(&["CN=ghost/O=x"]), ..Default::default() }), "no active grant");
    t.withdraw_app(admin(), "app-todo").unwrap();
    assert!(t.apps().unwrap().is_empty());
}

// ts: SyncSetupPolicyAdminApi › seeds an initial policy's databases to a pushto user; out-of-audience user gets nothing
// ts: SyncSetupPolicyAdminApi › locks databases for a permanent policy; an initial policy does not
// ts: SyncSetupPolicyAdminApi › targets a group; members get the databases, pullfrom releases the lock but keeps them
// ts: SyncSetupPolicyAdminApi › merges databases across policies with lock winning on overlap
// ts: SyncSetupPolicyAdminApi › rejects disjoint-set violations, empty database lists, and missing grants
#[test]
fn databases_to_sync() {
    let t = tenant();
    let b = second_device(&t);
    let setup = |id: &str, permanent: bool, dbs: &[&str], audience: Audience| {
        let s = SyncSetup {
            id: id.into(),
            permanent,
            title: "Onboarding databases".into(),
            databases: names(dbs),
            prepared_by: "someone".into(),
            audience,
            ..Default::default()
        };
        t.publish_sync_setup(admin(), &s).map(|()| s)
    };
    let to_other = || Audience { users: names(&[OTHER]), ..Default::default() };
    let plan = |who: &str| {
        copy_directory(&t, &b);
        b.sync_setup_for(who).unwrap()
    };
    let db = |id: &str, locked: bool| (id.to_string(), locked);
    let s = setup("a", false, &["contacts", "tasks"], to_other()).unwrap();
    assert_eq!(t.sync_setups().unwrap(), [s]);
    assert_eq!((plan(OTHER), plan(ME)), (vec![db("contacts", false), db("tasks", false)], vec![]));
    setup("b", true, &["contacts"], to_other()).unwrap();
    assert_eq!(plan(OTHER), [db("contacts", true), db("tasks", false)]);
    t.withdraw_sync_setup(admin(), "a").unwrap();
    assert_eq!(plan(OTHER), [db("contacts", true)]);

    t.add_to_group(admin(), "engineers", &[OTHER, ME]).unwrap();
    setup("b", true, &["contacts"], Audience { groups: names(&["engineers"]), not_users: names(&[ME]), ..Default::default() }).unwrap();
    assert_eq!((plan(OTHER), plan(ME)), (vec![db("contacts", true)], vec![db("contacts", false)]));

    let both = Audience { users: names(&[OTHER]), not_users: names(&[OTHER]), ..Default::default() };
    has(setup("c", false, &["x"], both), "disjoint");
    has(setup("c", false, &[" "], to_other()), "at least one database id");
    has(setup("c", false, &["x"], Audience { users: names(&["CN=ghost/O=x"]), ..Default::default() }), "no active grant");
}

/// A device that has the tenant's keys and nothing else.
fn with_keys(more: &[(&str, u8)]) -> KeyBag {
    let mut b = bag();
    for (id, k) in more {
        b.set(T, id, vec![*k; 32], Some(1000 + *k as i64)).unwrap();
    }
    b
}

// ts: ReadAccessControlAdminApi › distributes a key to a recipient; an out-of-audience user (and the admin) cannot receive it
// ts: ReadAccessControlAdminApi › distributes ALL versions of a rotated key, not just the latest
#[test]
fn a_key_for_reading() {
    use mindoodb_core::distribution::Share;
    let holder = Tenant::open(T, admin_pem(), &people().me, PW, with_keys(&[("team-key", 5), ("team-key", 7)]), None).unwrap();
    holder.register_user(admin(), &people().me.to_public(), None).unwrap();
    holder.register_user(admin(), &people().other.to_public(), None).unwrap();
    let versions = holder.key_versions("team-key");
    assert_eq!(versions.len(), 2);
    let to = holder.wrap_key_for_devices("team-key", OTHER).unwrap();
    assert!(to.wraps.len() == 1 && to.wraps.values().all(|w| w.len() == 2));
    // Published by someone who does not have the key.
    let host = Tenant::open(T, admin_pem(), &people().me, PW, bag(), None).unwrap();
    copy_directory(&holder, &host);
    host.publish_key(admin(), &Share { key_id: "team-key", versions, push: vec![to], ..Default::default() }).unwrap();
    let member = Tenant::open(T, admin_pem(), &people().other, PW, bag(), None).unwrap();
    copy_directory(&host, &member);
    let all = |t: &Tenant| t.keys().versions(T, "team-key").iter().map(|v| v.key[0]).collect::<Vec<_>>();
    assert!(all(&member).is_empty());
    assert_eq!(member.reconcile_keys().unwrap().imported, ["team-key"]);
    assert_eq!(all(&member), all(&holder));
    assert!(member.reconcile_keys().unwrap().imported.is_empty() && all(&member).len() == 2);
    assert!(host.reconcile_keys().unwrap().imported.is_empty() && all(&host).is_empty());
}
