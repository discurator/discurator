//! Time a Scan of a folder without a server (#559): every file hashed and
//! its tags read, as the `scan` operation does, then how many files and
//! bytes, how fast, and a SHA-256 of every batch's JSON in order, which is
//! the same for the same tree whatever the threads.
//!
//! ```bash
//! cargo run --release -p discurator-agent --features fixtures --example synthetic_library -- \
//!     /tmp/library --sized 100 10 30
//! cargo build --release -p discurator-agent --example scan_speed
//! /usr/bin/time -l target/release/examples/scan_speed /tmp/library [<threads>]
//! ```
//!
//! Without a number of threads, or with 0, it uses as many as the CPUs it
//! may use, as the Agent does.

use std::{path::PathBuf, sync::atomic::AtomicBool, time::Instant};

use discurator_agent::{library_roots::LibraryRoots, scan, threads::Threads};
use sha2::{Digest, Sha256};

fn main() {
    let root = std::fs::canonicalize(PathBuf::from(
        std::env::args().nth(1).expect("the folder to scan"),
    ))
    .expect("a folder");
    let threads = Threads::new(
        std::env::args()
            .nth(2)
            .map(|count| count.parse().expect("a count")),
    );
    let roots = LibraryRoots::new([root.clone()]).unwrap();
    let mut digest = Sha256::new();
    let mut batches = 0;
    let started = Instant::now();
    let outcome = scan::scan(
        &roots,
        scan::Tree::all(root.to_str().unwrap(), &[]),
        threads,
        &AtomicBool::new(false),
        |batch| {
            batches += 1;
            digest.update(serde_json::to_vec(&batch).unwrap());
        },
    );
    let took = started.elapsed().as_secs_f64();
    let discurator_protocol::OperationOutcome::Done {
        scanned: Some(scanned),
        ..
    } = outcome
    else {
        panic!("the Scan didn't finish: {outcome:?}");
    };
    println!(
        "{threads} threads: {} files, {:.0} MB in {took:.1} s: {:.0} files/s, {:.0} MB/s; \
         {batches} batches, sha256 {}",
        scanned.files,
        scanned.bytes as f64 / 1e6,
        scanned.files as f64 / took,
        scanned.bytes as f64 / 1e6 / took,
        hex(&digest.finalize()),
    );
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
