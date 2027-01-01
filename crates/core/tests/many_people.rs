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
