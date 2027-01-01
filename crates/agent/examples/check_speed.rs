//! Time checking a disc's files for an Imported Rip without a server
//! (#560): every FLAC file in a folder, in name order, decoded and checked
//! as one disc whose TOC their lengths make, as the `check_rip` operation
//! does, without the database lookups. It prints how long that took, how
//! many times faster than the audio plays, and a SHA-256 of the check's
//! JSON, which is the same for the same files whatever the threads.
//!
//! ```bash
//! cargo build --release -p discurator-agent --example check_speed
//! target/release/examples/check_speed make /tmp/disc 12 300
//! /usr/bin/time -l target/release/examples/check_speed /tmp/disc [<threads>]
//! ```
//!
//! `make` writes a disc of that many tracks of that many seconds each, as
//! a Rip's FLAC files are encoded (`staging::encode`): tones and noise,
//! each track whole CD sectors. Without a number of threads, or with 0, a
//! check uses as many as the CPUs it may use, as the Agent does.

use std::{
    path::{Path, PathBuf},
    time::Instant,
};

use discurator_agent::{check, staging, threads::Threads};
use discurator_protocol::{Expect, FileToRead, OperationOutcome};
use sha2::{Digest, Sha256};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [make, folder, tracks, seconds] if make == "make" => make_disc(
            Path::new(folder),
            tracks.parse().expect("a number of tracks"),
            seconds.parse().expect("a number of seconds"),
        ),
        [folder] => time_check(Path::new(folder), None),
        [folder, threads] => time_check(Path::new(folder), Some(threads.parse().expect("a count"))),
        _ => panic!(
            "check_speed make <folder> <tracks> <seconds>, or check_speed <folder> [threads]"
        ),
    }
}

fn make_disc(folder: &Path, tracks: usize, seconds: f64) {
    std::fs::create_dir_all(folder).unwrap();
    let samples = (seconds * 44_100.0) as usize / 588 * 588;
    for track in 1..=tracks {
        let mut noise = 0x2545_f491_4f6c_dd1du64 ^ track as u64;
        let mut pcm = Vec::with_capacity(samples * 4);
        let base = 110.0 + 37.0 * track as f64;
        for index in 0..samples {
            let t = index as f64 / 44_100.0;
            let swell = 0.6 + 0.4 * (t * 0.3).sin();
            let tone = (std::f64::consts::TAU * base * t).sin() * 0.30
                + (std::f64::consts::TAU * base * 1.5 * t).sin() * 0.15
                + (std::f64::consts::TAU * base * 2.01 * t).sin() * 0.08;
            for channel in 0..2 {
                noise ^= noise << 13;
                noise ^= noise >> 7;
                noise ^= noise << 17;
                let hiss = (noise >> 40) as f64 / (1u64 << 24) as f64 - 0.5;
                let value = (tone * swell + hiss * 0.05 * (1.0 + channel as f64 * 0.2)) * 32_000.0;
                pcm.extend((value as i16).to_le_bytes());
            }
        }
        let flac = staging::encode(&pcm).unwrap();
        std::fs::write(folder.join(format!("{track:02}.flac")), flac).unwrap();
    }
    println!(
        "wrote {tracks} tracks of {samples} samples under {}",
        folder.display()
    );
}

fn time_check(folder: &Path, threads: Option<usize>) {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "flac")
        })
        .collect();
    paths.sort();
    let files: Vec<FileToRead> = paths
        .iter()
        .map(|path| FileToRead {
            path: path.to_str().unwrap().to_owned(),
            expect: Expect::Sha256(discurator_agent::files::hash(path).unwrap().sha256),
        })
        .collect();
    let pairs: Vec<(&Path, &FileToRead)> = paths.iter().map(PathBuf::as_path).zip(&files).collect();
    let threads = Threads::new(threads);
    let started = Instant::now();
    let outcome = check::check(&pairs, None, None, threads);
    let took = started.elapsed().as_secs_f64();
    let OperationOutcome::Done {
        rip_check: Some(checked),
        ..
    } = outcome
    else {
        panic!("not checked: {outcome:?}");
    };
    let samples: u64 = checked.tracks.iter().map(|track| track.samples).sum();
    let playing = samples as f64 / 44_100.0;
    println!(
        "{threads} threads: {} tracks, {:.0} s of audio in {took:.2} s: {:.0}x; sha256 {}",
        checked.tracks.len(),
        playing,
        playing / took,
        hex(&Sha256::digest(serde_json::to_vec(&checked).unwrap())),
    );
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
