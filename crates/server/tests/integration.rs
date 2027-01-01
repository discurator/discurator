//! The server's integration tests, as one test binary (#570): each file in
//! `tests/` is a module of it, and `support/` is compiled once for all of
//! them. Linking one binary instead of one per file is much of what a test
//! build costs. `Cargo.toml` turns off cargo's own discovery
//! (`autotests = false`), so a new file here needs its `mod` line below to
//! be built at all.
//!
//! A test's name starts with its file's module (`jobs::a_job_is_cancelled`),
//! so one file's tests are `cargo test -p discurator-server --test
//! integration jobs::`. That is a substring, as every filter is: it takes in
//! `bulk_jobs::` too, and `--exact` with a test's whole name runs just that
//! one. A file's `static`s and a global tracing subscriber are shared by
//! every test in the binary under `cargo test`, which runs them in one
//! process (nextest runs each test in a process of its own).

mod support;

mod access;
mod adding;
mod admins;
mod adopt;
mod agent_socket;
mod agents;
mod apple_music;
mod artist_matching;
mod artist_merge;
mod artists;
mod auth;
mod backup;
mod bulk_jobs;
mod combined_pull;
mod connect_provider;
mod copies;
mod copy_photos;
mod copying_limits;
mod damaged_copies;
mod demo;
mod device_sign_in;
mod disc_suggestions;
mod discogs;
mod discogs_accounts;
mod discogs_conditions;
mod discogs_copy_matches;
mod discogs_folders;
mod discogs_import;
mod discogs_import_filter;
mod discogs_oauth;
mod discogs_pull;
mod discogs_push;
mod display_preferences;
mod drive_offsets;
mod drives;
mod errors;
mod events;
mod export;
mod fill_in_pull;
mod follow_dry_runs;
mod following;
mod health;
mod history;
mod history_speed;
mod holdings;
mod images;
mod jobs;
mod large_removals;
mod listing;
mod locations;
mod managed_users;
mod mcp;
mod mcp_change;
mod mcp_found_albums;
mod mcp_read;
mod mcp_suggested_links;
mod media_libraries;
mod metadata_only;
mod mirrors;
mod mirrors_apart;
mod musicbrainz;
mod openapi;
mod part_files;
mod passwords;
mod personal_tokens;
mod pool;
mod release_urls;
mod releases;
mod repairs;
mod restores;
mod review_lists;
mod revisions;
mod rip_transfers;
mod rips;
mod scan_matching;
mod scans;
mod settings;
mod setup;
mod stopping;
mod suggested_links;
mod suggested_merges;
mod taking_over;
mod transfer_spool;
mod two_factor;
mod user_group_provider;
mod user_groups;
mod user_names;
mod web_app;
mod work_lists;
