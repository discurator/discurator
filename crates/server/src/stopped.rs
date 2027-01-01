//! Who stopped what ran (#1221): a job, a bulk job, a Transfer, a Scan, a
//! Rip, a Fill-in pull or a Link search.
//!
//! The API's state for each is `cancelled`, whoever ended it. `stopped_by`
//! beside it says who did, so that Users read "Stopped by User" or just
//! "Stopped". It is `null` for what wasn't stopped, and for what was
//! stopped before the server kept this (1.9).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Who stopped something that ran, or waited its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "stopped_by", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum StoppedBy {
    /// A User did: it, or the bulk job or Transfer it was part of.
    User,
    /// Discurator did, by itself: the server (a Mirror paused, or the hours
    /// it may copy in ended, the database was copied to another server, or
    /// more went into the trash a job was to empty), or an Agent that was shutting down.
    Server,
}

impl StoppedBy {
    /// How a log line says it, before "before it started" or "after 2 of 5
    /// operations".
    pub fn words(by: Option<Self>) -> &'static str {
        match by {
            Some(Self::User) => "stopped by User",
            Some(Self::Server) | None => "stopped",
        }
    }
}
