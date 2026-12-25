//! Two endpoints that know nothing but each other's id.
use mdb_iroh::{IrohEndpoint, Reach};
use mindoodb_core::rpc::Endpoint;
use std::time::{Duration, Instant};

/// Needs a network, and that the system lets this program look into it.
#[test]
#[ignore]
fn devices_find_each_other() {
    let (a, b) = (IrohEndpoint::bind([41; 32], Reach::Network).unwrap(), IrohEndpoint::bind([42; 32], Reach::Network).unwrap());
    a.look_around().unwrap();
    b.look_around().unwrap();
    let sees = |x: &IrohEndpoint, y: &IrohEndpoint| x.nearby().iter().any(|id| id == y.id());
    let until = |what: &str, f: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !f() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
        eprintln!("{what}: {:?}", start.elapsed());
    };
    until("found", &|| sees(&a, &b) && sees(&b, &a));
    let start = Instant::now();
    let c = a.connect(&format!("iroh:{}", b.id())).unwrap();
    c.open().unwrap().send(b"hello").unwrap();
    assert_eq!(b.accept().unwrap().recv(Some(Duration::from_secs(5))).unwrap().unwrap(), b"hello");
    eprintln!("connected: {:?}", start.elapsed());
    b.close();
    until("gone", &|| !sees(&a, &b));
}
