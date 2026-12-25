//! Ported from RequestScheduler.
use mindoodb_core::gate::Gate;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MS: Duration = Duration::from_millis(1);

fn until(what: impl Fn() -> bool) {
    let start = Instant::now();
    while !what() {
        assert!(start.elapsed() < Duration::from_secs(10), "waited too long");
        std::thread::sleep(MS);
    }
}

// ts: RequestScheduler › never runs more than maxConcurrent tasks at once
#[test]
fn only_some_at_once() {
    let gate = Gate::new(3, Duration::MAX);
    let (running, peak, go) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..10 {
            s.spawn(|| {
                let _pass = gate.enter().unwrap();
                peak.fetch_max(running.fetch_add(1, SeqCst) + 1, SeqCst);
                until(|| go.load(SeqCst) == 1);
                running.fetch_sub(1, SeqCst);
            });
        }
        until(|| gate.waiting() == 7);
        assert_eq!((gate.running(), peak.load(SeqCst)), (3, 3));
        go.store(1, SeqCst);
    });
    assert_eq!((gate.running(), gate.waiting(), peak.load(SeqCst)), (0, 0, 3));
}

// ts: RequestScheduler › a queued task takes the slot a finished one releases
#[test]
fn first_come_first_served() {
    let gate = Gate::new(1, Duration::MAX);
    let (tx, started) = channel();
    let first = gate.enter().unwrap();
    std::thread::scope(|s| {
        for i in 0..5 {
            let (tx, gate) = (tx.clone(), &gate);
            s.spawn(move || {
                let _pass = gate.enter().unwrap();
                tx.send(i).unwrap();
            });
            until(|| gate.waiting() == i + 1);
        }
        assert!(started.try_recv().is_err());
        drop(first);
    });
    assert_eq!(started.try_iter().collect::<Vec<_>>(), [0, 1, 2, 3, 4]);
}

// ts: RequestScheduler › a pause holds back tasks that have not started
#[test]
fn a_pause() {
    let gate = Gate::new(4, Duration::MAX);
    let start = Instant::now();
    gate.pause(60 * MS);
    assert!(gate.is_paused());
    let pass = gate.enter().unwrap();
    assert!(start.elapsed() >= 60 * MS);
    assert!(!gate.is_paused());
    // Also for those that wait for others already.
    let gate = &Gate::new(1, Duration::MAX);
    let pass2 = gate.enter().unwrap();
    std::thread::scope(|s| {
        let waits = s.spawn(|| gate.enter().map(|_| Instant::now()).unwrap());
        until(|| gate.waiting() == 1);
        gate.pause(60 * MS);
        let paused = Instant::now();
        drop(pass2);
        assert!(waits.join().unwrap() - paused >= 50 * MS);
    });
    drop(pass);
}

// ts: RequestScheduler › a pause does not interrupt a task already in flight
#[test]
fn a_pause_is_for_later_ones() {
    let gate = Gate::new(2, Duration::MAX);
    let pass = gate.enter().unwrap();
    gate.pause(Duration::from_secs(10));
    let start = Instant::now();
    drop(pass);
    assert!(start.elapsed() < Duration::from_secs(1) && gate.running() == 0 && gate.is_paused());
}

// ts: RequestScheduler › a pause extends but never shortens an existing one
#[test]
fn the_longest_pause_counts() {
    let gate = Gate::default();
    gate.pause(Duration::from_secs(5));
    gate.pause(MS);
    std::thread::sleep(10 * MS);
    assert!(gate.is_paused());
}

// ts: RequestScheduler › a pause is capped however long Retry-After asks for
#[test]
fn not_longer_than_that() {
    let gate = Gate::new(1, 30 * MS);
    let start = Instant::now();
    gate.pause_as_told(Some(Duration::MAX));
    gate.enter().unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));
    gate.pause_as_told(None);
    assert!(gate.is_paused());
}

// ts: RequestScheduler › transports on one origin share a gate, different origins do not
#[test]
fn one_per_server() {
    let of = |url: &str| Gate::of(url);
    let a = of("https://sync.example.com/tenant-a");
    assert!(Arc::ptr_eq(&a, &of("https://sync.example.com/tenant-b")) && Arc::ptr_eq(&a, &of("HTTPS://Sync.Example.com:443")));
    assert!(!Arc::ptr_eq(&a, &of("https://other.example.com/tenant-a")) && !Arc::ptr_eq(&a, &of("http://sync.example.com/tenant-a")));
}
