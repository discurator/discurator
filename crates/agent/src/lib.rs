//! The Discurator agent: rips discs and executes file operations in Media
//! libraries on the machine it runs on, as planned by the server (ADR 0006).
//!
//! It keeps the Agent WebSocket open: it connects with its token, says
//! hello, reports the machine's Drives (and reports them again when they
//! change) and where it allows Media libraries, answers the server's
//! heartbeat, carries out the jobs the server plans ([`executor`]), and
//! reconnects with backoff when the connection is lost. Discs are read
//! through [`disc::DiscReader`], and ripped by [`rip`]. It runs as a systemd
//! service (`packaging/`), configured by `/etc/discurator-agent/config.toml`
//! ([`config`]).
//!
//! It is a library as well as the program so the server's tests can run a
//! real Agent against a real server.

pub mod audio;
pub mod backoff;
pub mod check;
pub mod checksums;
pub mod config;
pub mod databases;
pub mod disc;
pub mod discs;
pub mod drives;
pub mod executor;
#[cfg(any(test, feature = "faults"))]
pub mod faults;
pub mod files;
#[cfg(any(test, feature = "fixtures"))]
pub mod fixtures;
pub mod flac;
pub mod library_roots;
pub mod loudness;
pub mod metadata_only;
pub mod notify;
pub mod read_disc;
pub mod relay;
pub mod rip;
pub mod rip_log;
pub mod ripping;
pub mod scan;
pub mod session;
pub mod staging;
pub mod tags;
#[doc(hidden)]
pub mod testing;
pub mod threads;
pub mod verify;

/// The agent's version: `DISCURATOR_VERSION` when it was built, as the RPM's
/// build sets it (the package's version), otherwise the crate's.
pub const VERSION: &str = match option_env!("DISCURATOR_VERSION") {
    Some(version) if !version.is_empty() => version,
    _ => env!("CARGO_PKG_VERSION"),
};

/// What this Agent says it can do in its hello.
pub const FEATURES: &[&str] = &[
    discurator_protocol::FEATURE_PICARD_EXTRA_TAGS,
    discurator_protocol::FEATURE_MIRRORS,
    discurator_protocol::FEATURE_METADATA_ONLY,
    discurator_protocol::FEATURE_DISCARD_PARTS,
];
