//! HTTP routes, one module per area of the API.

pub mod adding;
pub mod agent_socket;
pub mod agents;
pub mod artist_snapshots;
pub mod artists;
pub mod auth;
pub mod bulk_jobs;
pub mod collections;
pub mod copies;
pub mod copy_photos;
pub mod device_sign_in;
pub mod discogs;
pub mod discogs_accounts;
pub mod discogs_connection;
pub mod discogs_sync;
pub mod drive_offsets;
pub mod drives;
pub mod events;
pub mod export;
pub mod fill_in;
pub mod follow_dry_runs;
pub mod health;
pub mod history;
pub mod holdings;
pub mod identity_provider;
pub mod images;
pub mod jobs;
pub mod locations;
pub mod managed_users;
pub mod media_libraries;
pub mod musicbrainz;
pub mod personal_tokens;
pub mod pull;
pub mod releases;
pub mod rip_sessions;
pub mod rips;
pub mod scans;
pub mod settings;
pub mod snapshots;
pub mod suggested_copies;
pub mod suggested_links;
pub mod suggested_merges;
pub mod taking_over;
pub mod texts;
pub mod transfers;
pub mod two_factor;
pub mod user_groups;
pub mod users;
pub mod version;

use crate::error::ApiError;

/// The most objects one request deletes from a list (#1304): five pages of
/// the largest size, picked by hand, so one request, and one undo, is enough.
const DELETE_MAX: usize = 1_000;

/// `BadRequest` unless `ids` are 1 to [`DELETE_MAX`]. `what` is what they
/// are the ids of: `Copies`.
fn check_picked(ids: &[i64], what: &str) -> Result<(), ApiError> {
    if ids.is_empty() || ids.len() > DELETE_MAX {
        return Err(ApiError::BadRequest(format!(
            "give 1 to {DELETE_MAX} {what} to delete"
        )));
    }
    Ok(())
}
