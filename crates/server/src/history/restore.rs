//! Restoring a deleted object with its id (#542).
//!
//! Undoing a deletion's Change set makes each object again through its own
//! create route, as any creation is made, with its access checks,
//! validation, history and live events. The ids are the one thing a route
//! can't be asked for: [`scope`] runs the route with the ids the object (and
//! a Release's Media and Tracks) had, and the functions that insert them
//! ask [`id`], [`medium_id`] and [`track_id`] for theirs. Outside a scope
//! each answers `None`, and the row takes the next id of its table's own,
//! as ever. The tables' ids are `GENERATED ALWAYS AS IDENTITY`, so an insert
//! that may take one is written `OVERRIDING SYSTEM VALUE` with
//! `coalesce($n, nextval(...))`: one query either way.

use std::{collections::HashMap, future::Future};

use super::Kind;

/// The ids an object being restored had.
#[derive(Debug, Clone, Default)]
pub struct Restoring {
    /// What is being restored, and its id.
    pub object: Option<(Kind, i64)>,
    /// A Release's Media, by position.
    pub media: HashMap<i32, i64>,
    /// A Release's Tracks, by their Medium's (old) id and position.
    pub tracks: HashMap<(i64, i32), i64>,
}

tokio::task_local! {
    static RESTORING: Restoring;
}

/// Run `f`, a create route, as restoring `restoring`.
pub async fn scope<F: Future>(restoring: Restoring, f: F) -> F::Output {
    RESTORING.scope(restoring, f).await
}

/// The id a new `kind` takes: the one it had, while it is being restored.
pub fn id(kind: Kind) -> Option<i64> {
    RESTORING
        .try_with(|restoring| match restoring.object {
            Some((restored, id)) if restored == kind => Some(id),
            _ => None,
        })
        .ok()
        .flatten()
}

/// The id a new Medium at `position` takes, while a Release is restored.
pub fn medium_id(position: i32) -> Option<i64> {
    RESTORING
        .try_with(|restoring| restoring.media.get(&position).copied())
        .ok()
        .flatten()
}

/// The id a new Track at `position` of the Medium `medium_id` takes, while
/// a Release is restored.
pub fn track_id(medium_id: i64, position: i32) -> Option<i64> {
    RESTORING
        .try_with(|restoring| restoring.tracks.get(&(medium_id, position)).copied())
        .ok()
        .flatten()
}
