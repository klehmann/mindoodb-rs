//! The steps of the history say at every time the same as the directory does that verdicts use.
mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;
use mindoodb_core::crypto::Witness;
use mindoodb_core::past::{at_time, What};
use mindoodb_core::rights::Rule;
use mindoodb_core::{clock, now_ms};
use serde_json::{json, Value};
use std::collections::BTreeSet;

const T0: i64 = 1_767_225_600_000;
const MIN: i64 = 60_000;

fn names(v: Option<&Value>) -> BTreeSet<String> {
    v.and_then(Value::as_object).into_iter().flat_map(|m| m.keys().cloned()).collect()
}

#[test]
fn steps_and_states_agree() {
    let (t, admin) = (tenant(), &people().admin_key);
    let (ben, eva) = (crew::identity(1).to_public(), crew::identity(2).to_public());
    let old_witness = Witness::from_seed(&[9; 32]).unwrap().public_pem;
    let rule = |id, deny| Rule { id, op: "doc_change", db: "deals", deny, groups: &["sales"], ..Default::default() };
    let changes: [&dyn Fn() -> anyhow::Result<()>; 13] = [
        &|| t.trust_witness(admin, &Witness::from_seed(&[7; 32]).unwrap().public_pem, None),
        &|| t.register_user(admin, &ben, Some("Laptop")),
        &|| t.trust_witness(admin, &old_witness, Some("https://old.example")),
        &|| t.add_to_group(admin, "Sales", &[&ben.username]),
        &|| t.set_policy(admin, None, &[("denyDocDelete", json!(true))]),
        &|| t.set_policy(admin, Some("deals"), &[("denyDocChange", json!(true))]),
        &|| t.set_rule(admin, &rule("one", false)),
        &|| t.set_rule(admin, &rule("two", true)),
        &|| t.register_user(admin, &eva, None),
        &|| t.add_to_group(admin, "sales", &[&eva.username]),
        &|| t.delete_rule(admin, "one"),
        &|| t.revoke_user(admin, &ben.username, None).and_then(|_| t.distrust_witness(admin, &old_witness)),
        &|| t.delete_group(admin, "sales"),
    ];
    for (i, change) in changes.iter().enumerate() {
        let now = T0 + i as i64 * MIN;
        clock::fix(Some(now));
        change().unwrap();
        stamp(&t, "directory", now);
    }
    let last = T0 + changes.len() as i64 * MIN;
    clock::fix(None);

    let (d, steps) = (t.directory().unwrap(), t.directory_past().unwrap());
    assert!(steps.is_sorted_by_key(|s| s.at));
    let no_space = |all: BTreeSet<String>| all.iter().map(|k| k.split_whitespace().collect::<String>()).collect::<BTreeSet<_>>();
    for at in (T0 - MIN..=last).step_by(MIN as usize / 2) {
        let (then, state) = (at_time(&steps, at), d.state_at(at));
        assert_eq!(no_space(names(then.get("trustedWitnessKeys"))), state.witnesses, "{at}");
        let users = then.get("usersByHash").and_then(Value::as_object).into_iter().flatten().map(|(_, u)| u);
        let keys = users.flat_map(|u| u["signingKeys"].as_array().unwrap()).map(|k| k.as_str().unwrap().to_string());
        assert_eq!(no_space(keys.collect()), state.devices, "{at}");
        assert_eq!(names(then.get("groupsByName")), state.groups.keys().cloned().collect(), "{at}");
        for (name, members) in &state.groups {
            let found = then["groupsByName"][name]["memberHashes"].as_array().unwrap().iter();
            assert_eq!(found.map(|m| m.as_str().unwrap().to_string()).collect::<BTreeSet<_>>(), *members, "{at}");
        }
        assert_eq!(then.get("defaultPolicy").is_some(), state.rules.default.is_some(), "{at}");
        assert_eq!(names(then.get("dbPolicies")), state.rules.databases.keys().cloned().collect(), "{at}");
        let rules = then.get("rulesByType").and_then(|r| r["doc_change"].as_array()).cloned().unwrap_or_default();
        let ids = |all: &[Value]| all.iter().map(|r| r["ruleId"].as_str().unwrap().to_string()).collect::<BTreeSet<_>>();
        assert_eq!(ids(&rules), ids(&state.rules.rules), "{at}");
    }
    // What a field cannot mean is not shown.
    let odd = [
        ("form", json!("accesscontrol")),
        ("type", json!("defaultpolicy")),
        ("denyDocDelete", json!(true)),
        ("docReadScope", json!("odd")),
    ];
    let other = tenant();
    write_as_admin(&other, "acl_defaultpolicy", &odd);
    let policy = other.directory_past().unwrap().into_iter().rfind(|s| s.what == What::DefaultPolicy).unwrap().now.unwrap();
    assert_eq!((&policy["denyDocDelete"], &policy["docReadScope"]), (&json!(true), &Value::Null));
    let ben_now = &at_time(&steps, last)["usersByHash"];
    assert!(ben_now.as_object().unwrap().values().any(|u| u["active"] == false && u["revokedSigningKeys"].as_array().unwrap().len() == 2));

    // Without a receipt a change counts from now on.
    let before = now_ms();
    t.add_to_group(admin, "New", &[&eva.username]).unwrap();
    let steps = t.directory_past().unwrap();
    let new = steps.last().unwrap();
    assert_eq!((new.what, new.name.as_str()), (What::GroupsByName, "new"));
    assert!(new.at >= before);
}
