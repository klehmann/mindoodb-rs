//! A list that grows one person at a time, as the members of a club do. Whoever adds somebody, and everybody who gets that,
//! reads the directory again, so this must not put together the whole history of the list each time.
mod common;
use common::*;
use mindoodb_core::Tenant;
use std::time::Instant;

fn name(i: usize) -> String {
    format!("CN=person{i:04}/O=testtenant")
}

/// Prints times. MANY sets the number of people:
///   cargo test --release -p mindoodb-core --test many_people -- --ignored --nocapture
#[test]
#[ignore]
fn how_long_it_takes() {
    let most: usize = std::env::var("MANY").map_or(100, |v| v.parse().unwrap());
    let t = tenant();
    let admin = &people().admin_key;
    let mut from = Instant::now();
    for i in 1..=most {
        t.add_to_group(admin, "all", &[&name(i)]).unwrap();
        if i % (most / 5) == 0 {
            let each = from.elapsed().as_secs_f64() * 1e3 / (most / 5) as f64;
            let other = Tenant::open(T, admin_pem(), &people().other, PW, bag(), None).unwrap();
            copy_directory(&t, &other);
            let cold = Instant::now();
            assert_eq!(other.group_members("all").unwrap().len(), i);
            println!("{i:>4} people: {each:>8.1} ms for one more, {:>8.1} ms to read all", cold.elapsed().as_secs_f64() * 1e3);
            from = Instant::now();
        }
    }
    assert_eq!(t.group_members("all").unwrap().len(), most);
}

fn sizes(t: &Tenant) -> Vec<i64> {
    let db = t.open_db("directory").unwrap();
    let ids = db.store().all_ids().unwrap();
    let all = db.store().get(&ids).unwrap();
    let mut all: Vec<_> = all.into_iter().map(|e| (e.meta.receipt_order, e.meta.encrypted_size)).collect();
    all.sort();
    all.into_iter().map(|(_, size)| size).collect()
}

/// One more person is one more name to write, not the whole list.
#[test]
fn an_entry_does_not_grow_with_the_group() {
    let t = tenant();
    let admin = &people().admin_key;
    let all: Vec<String> = (1..=200).map(name).collect();
    t.add_to_group(admin, "all", &all.iter().map(String::as_str).collect::<Vec<_>>()).unwrap();
    let large = *sizes(&t).last().unwrap();
    t.add_to_group(admin, "all", &[&name(201)]).unwrap();
    let one_more = *sizes(&t).last().unwrap();
    assert!(one_more * 4 < large, "{one_more} bytes for one more person, {large} for the first 200");
    t.remove_from_group(admin, "all", &[&name(100)]).unwrap();
    let one_less = *sizes(&t).last().unwrap();
    assert!(one_less * 4 < large, "{one_less} bytes for one person less, {large} for the first 200");
    let members = t.group_members("all").unwrap();
    assert_eq!((members.len(), members.contains(&name(100)), members.contains(&name(201))), (200, false, true));
}

/// Two devices change the group before they hear of each other: nobody gets lost, and whoever both let in can be
/// removed again with one call.
#[test]
fn two_admins_at_once() {
    let (a, b) = (tenant(), Tenant::open(T, admin_pem(), &people().other, PW, bag(), None).unwrap());
    let admin = &people().admin_key;
    a.add_to_group(admin, "all", &[&name(1), &name(2)]).unwrap();
    copy_directory(&a, &b);
    assert_eq!(b.group_members("all").unwrap().len(), 2);
    a.add_to_group(admin, "all", &[&name(3), &name(5)]).unwrap();
    b.add_to_group(admin, "all", &[&name(4), &name(5)]).unwrap();
    b.remove_from_group(admin, "all", &[&name(1)]).unwrap();
    copy_directory(&a, &b);
    copy_directory(&b, &a);
    let members = |t: &Tenant| {
        let mut m = t.group_members("all").unwrap();
        m.sort();
        m.dedup();
        m
    };
    assert_eq!(members(&a), [2, 3, 4, 5].map(name));
    assert_eq!(members(&a), members(&b));
    a.remove_from_group(admin, "all", &[&name(5)]).unwrap();
    copy_directory(&a, &b);
    assert_eq!(members(&b), [2, 3, 4].map(name));
}
