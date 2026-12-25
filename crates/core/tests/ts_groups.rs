//! Groups of people and of other groups. Ported from GroupManagement.
mod common;
use common::*;

const ALICE: &str = "CN=alice/O=testtenant";
const BOB: &str = "CN=bob/O=testtenant";
const CHARLIE: &str = "CN=charlie/O=testtenant";

use serde_json::Value;

fn admin() -> &'static mindoodb_core::Identity {
    &people().admin_key
}
fn is_in(t: &mindoodb_core::Tenant, who: &str, group: &str) -> bool {
    t.names_of(who).unwrap().iter().any(|n| n == group)
}
fn documents(t: &mindoodb_core::Tenant) -> usize {
    t.open_db("directory").unwrap().list(&[]).unwrap().iter().filter(|d| !d.deleted && !d.id.contains('_')).count()
}

// ts: GroupManagement › should return empty array when no groups exist
// ts: GroupManagement › should create a group and add users
// ts: GroupManagement › should handle case-insensitive group names
// ts: GroupManagement › should add users to existing group
// ts: GroupManagement › should not add duplicate users to group
// ts: GroupManagement › should remove users from group
// ts: GroupManagement › should handle removing non-existent users gracefully
// ts: GroupManagement › should delete a group
// ts: GroupManagement › should handle deleting non-existent group gracefully
// ts: GroupManagement › should update cache after adding users to group
// ts: GroupManagement › should update cache after removing users from group
// ts: GroupManagement › should update cache after deleting group
// ts: GroupManagement › should merge members from multiple group documents with same name
// ts: GroupManagement › keeps one document per group when users are added in consecutive calls
#[test]
fn members_come_and_go() {
    let t = tenant();
    let before = documents(&t);
    assert!(t.groups().unwrap().is_empty());
    t.delete_group(admin(), "none").unwrap();
    t.remove_from_group(admin(), "none", &[ALICE]).unwrap();
    assert!(t.groups().unwrap().is_empty() && t.group_members("none").unwrap().is_empty());

    t.add_to_group(admin(), "Developers", &[ALICE]).unwrap();
    assert_eq!(t.group_members("DEVELOPERS").unwrap(), [ALICE]);
    t.add_to_group(admin(), "developers", &[BOB, CHARLIE]).unwrap();
    t.add_to_group(admin(), "developers", &[ALICE, ALICE]).unwrap();
    assert_eq!(t.group_members("developers").unwrap(), [ALICE, BOB, CHARLIE]);
    assert_eq!((t.groups().unwrap(), documents(&t)), (vec!["developers".to_string()], before + 1));

    t.remove_from_group(admin(), "developers", &[BOB, "CN=nobody/O=testtenant"]).unwrap();
    assert_eq!(t.group_members("developers").unwrap(), [ALICE, CHARLIE]);
    t.delete_group(admin(), "Developers").unwrap();
    assert!(t.groups().unwrap().is_empty() && t.group_members("developers").unwrap().is_empty());
}

// ts: GroupManagement › should support groups containing other groups
// ts: GroupManagement › should return username variants with wildcards
// ts: GroupManagement › should include groups user belongs to directly
// ts: GroupManagement › should include groups user belongs to via nested groups
// ts: GroupManagement › should update usernames list after adding user to group
// ts: GroupManagement › should update usernames list after removing user from group
// ts: GroupManagement › should handle complex nested group structures
// ts: GroupManagement › should detect and handle cycles in nested groups
// ts: GroupManagement › should reflect group changes in getUserNamesList immediately
#[test]
fn groups_in_groups() {
    let t = tenant();
    let names = t.names_of("CN=john/OU=team1/O=example.com").unwrap();
    assert_eq!(names, ["CN=john/OU=team1/O=example.com", "*/OU=team1/O=example.com", "*/O=example.com", "*"]);

    assert!(!is_in(&t, ALICE, "developers"));
    t.add_to_group(admin(), "developers", &[ALICE]).unwrap();
    t.add_to_group(admin(), "designers", &[BOB]).unwrap();
    t.add_to_group(admin(), "engineering", &["developers", "designers"]).unwrap();
    t.add_to_group(admin(), "division", &["engineering"]).unwrap();
    assert_eq!(t.group_members("engineering").unwrap(), ["developers", "designers"]);
    assert!(["developers", "engineering", "division"].iter().all(|g| is_in(&t, ALICE, g)) && !is_in(&t, ALICE, "designers"));
    t.remove_from_group(admin(), "developers", &[ALICE]).unwrap();
    assert!(["developers", "engineering", "division"].iter().all(|g| !is_in(&t, ALICE, g)));

    t.add_to_group(admin(), "group1", &[ALICE, "group2"]).unwrap();
    t.add_to_group(admin(), "group2", &["group1"]).unwrap();
    assert!(is_in(&t, ALICE, "group1") && is_in(&t, ALICE, "group2"));
}

// ts: GroupManagement › keeps the members of all same-name documents when a later pass sees only one of them
// ts: GroupManagement › removes a user from every document of a group, not only the latest one
#[test]
fn made_twice_while_offline() {
    let a = tenant();
    let b = second_device(&a);
    let before = documents(&a);
    a.add_to_group(admin(), "developers", &[ALICE]).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(3));
    b.add_to_group(admin(), "Developers", &[ALICE, BOB]).unwrap();
    copy_directory(&b, &a);
    assert_eq!((a.group_members("developers").unwrap(), documents(&a)), (vec![ALICE.to_string(), BOB.to_string()], before + 2));

    // The other device goes on with its own.
    b.add_to_group(admin(), "developers", &[CHARLIE]).unwrap();
    copy_directory(&b, &a);
    assert_eq!(a.group_members("developers").unwrap(), [ALICE, BOB, CHARLIE]);
    assert!(is_in(&a, ALICE, "developers"));

    a.remove_from_group(admin(), "developers", &[ALICE]).unwrap();
    assert_eq!(a.group_members("developers").unwrap(), [BOB, CHARLIE]);
    assert!(!is_in(&a, ALICE, "developers"));
    a.delete_group(admin(), "developers").unwrap();
    assert!(a.groups().unwrap().is_empty());
}

// ts: GroupMailAddress › sets, reads, lists and removes a group's mail address
// ts: GroupMailAddress › refuses an invalid address and an unknown group
// ts: GroupMailAddress › keeps the address out of the group document's plain fields
#[test]
fn mail_for_a_group() {
    let t = tenant();
    t.add_to_group(admin(), "Sales", &[ALICE, BOB]).unwrap();
    t.add_to_group(admin(), "Support", &[CHARLIE]).unwrap();
    assert_eq!(t.group_mail("sales").unwrap(), None);
    t.set_group_mail(admin(), "Sales", Some(" Sales@Example.COM ")).unwrap();
    assert_eq!(t.group_mail("SALES").unwrap().as_deref(), Some("sales@example.com"));
    assert_eq!(t.group_mails().unwrap(), [("sales".to_string(), "sales@example.com".to_string())]);
    assert_eq!(t.group_members("sales").unwrap(), [ALICE, BOB]);

    let db = t.open_db("directory").unwrap();
    let all = db.doc_ids(&[]).unwrap().into_iter().map(|id| db.get(&id).unwrap().to_json().unwrap());
    let raw = all.into_iter().find(|v| v["groupName"] == "sales").unwrap();
    assert!(matches!(raw["mail_encrypted"], Value::String(_)) && !raw.to_string().contains("sales@example.com"));
    // Members come and go without it.
    t.add_to_group(admin(), "sales", &[CHARLIE]).unwrap();
    assert!(t.group_mail("sales").unwrap().is_some());

    for bad in ["not-an-address", "a@b", "a b@example.com", "a@b@example.com", "a@example.", "@example.com"] {
        assert!(why(t.set_group_mail(admin(), "sales", Some(bad))).contains("is not a mail address"), "{bad}");
    }
    assert!(why(t.set_group_mail(admin(), "nobody", Some("x@example.com"))).contains("does not exist"));
    t.set_group_mail(admin(), "sales", None).unwrap();
    assert!(t.group_mail("sales").unwrap().is_none() && t.group_mails().unwrap().is_empty());
    assert_eq!(t.group_members("sales").unwrap().len(), 3);
}
