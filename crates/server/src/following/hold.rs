//! Holding the Transfer that sends files to a Mirror (`transfers.held`): its
//! jobs are stopped, the file under way ending where it is
//! ([`super::speed::Line`]), and what has arrived stays, in the spool and
//! beside its destination, so that it carries on from there.
//!
//! It is held for as long as one of these is so ([`HeldFor`]), which is
//! looked at from the rows ([`look`]) before a library's next job is planned,
//! when a Transfer is carried on, and every little while ([`due`]):
//!
//! - it isn't in the hours its library may copy in ([`super::hours`], #1175);
//! - its library is paused, and waits for an Administrator ([`super::pause`]);
//! - its library rests, since one of its jobs was stopped by hand (#1287).
//!   When it rests because nothing gets there, its Transfer has failed.

use chrono::Local;
use sqlx::PgConnection;

use super::hours::CopyingHours;
use crate::{AppState, error::ApiError, holdings::lock_library, stopped::StoppedBy, transfers};

/// Why a Transfer is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeldFor {
    /// Its library is paused.
    Admin,
    /// Its library rests.
    Rest,
    Hours,
}

impl HeldFor {
    /// As its library's rows say, the reason that ends last by itself first.
    /// One that has ended leaves the hours, until it is let go on.
    pub(crate) fn of(paused: bool, rests: bool) -> Self {
        if paused {
            Self::Admin
        } else if rests {
            Self::Rest
        } else {
            Self::Hours
        }
    }

    /// Why its files don't go, for people.
    pub(crate) fn why(self) -> &'static str {
        match self {
            Self::Admin => "the Media library is paused, and waits for an Administrator",
            Self::Rest => "one of its Jobs was stopped, and it goes on in a while",
            Self::Hours => "the hours the Media library may copy in have ended",
        }
    }
}

/// Why the Transfer `transfer_id` is held; `None` for one that isn't.
pub(crate) async fn of(db: &mut PgConnection, transfer_id: i64) -> sqlx::Result<Option<HeldFor>> {
    let row = sqlx::query!(
        r#"SELECT coalesce(f.paused IS NOT NULL, false) AS "paused!",
                  coalesce(f.rests_until > now(), false) AS "rests!"
           FROM transfers t
           LEFT JOIN following_libraries f ON f.media_library_id = t.target_media_library_id
           WHERE t.id = $1 AND t.held"#,
        transfer_id
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(|row| HeldFor::of(row.paused, row.rests)))
}

/// The libraries whose Transfer is to be held now or no longer, all of them
/// or only `of`.
async fn turned(state: &AppState, of: Option<i64>) -> sqlx::Result<Vec<Turned>> {
    let rows = sqlx::query!(
        r#"SELECT f.media_library_id, f.copy_from, f.copy_to, t.id AS transfer_id, t.held,
                  l.agent_id <> s.agent_id AS "apart!",
                  f.paused IS NOT NULL OR coalesce(f.rests_until > now(), false) AS "waits!"
           FROM following_libraries f
           JOIN media_libraries l ON l.id = f.media_library_id
           JOIN media_libraries s ON s.id = f.source_media_library_id
           JOIN transfers t ON t.target_media_library_id = f.media_library_id
                AND t.kind = 'follow' AND t.state = 'copying'
           WHERE $1::bigint IS NULL OR f.media_library_id = $1"#,
        of
    )
    .fetch_all(&state.db)
    .await?;
    let now = state.following.now();
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let hours = CopyingHours::of(row.copy_from, row.copy_to).filter(|_| row.apart);
            let hold = row.waits || hours.is_some_and(|hours| !hours.open(&Local, now));
            (hold != row.held).then_some(Turned {
                library_id: row.media_library_id,
                transfer_id: row.transfer_id,
                hold,
            })
        })
        .collect())
}

struct Turned {
    library_id: i64,
    transfer_id: i64,
    hold: bool,
}

/// Which following libraries have a Transfer under way that is to be held
/// now, or to go on.
pub(super) async fn due(state: &AppState) -> sqlx::Result<Vec<i64>> {
    let turned = turned(state, None).await?;
    Ok(turned.into_iter().map(|turned| turned.library_id).collect())
}

/// Hold what is being sent to the library `library_id`, or let it go on, as
/// is to be now.
pub(crate) async fn look(state: &AppState, library_id: i64) -> Result<(), ApiError> {
    for turned in turned(state, Some(library_id)).await? {
        let mut tx = state.db.begin().await?;
        lock_library(&mut tx, library_id).await?;
        sqlx::query!(
            "UPDATE transfers SET held = $2, updated_at = now()
             WHERE id = $1 AND state = 'copying'",
            turned.transfer_id,
            turned.hold
        )
        .execute(&mut *tx)
        .await?;
        let why = of(&mut tx, turned.transfer_id).await?;
        let jobs = sqlx::query_scalar!(
            r#"SELECT DISTINCT job_id AS "job_id!" FROM transfer_files
               WHERE transfer_id = $1 AND job_id IS NOT NULL"#,
            turned.transfer_id
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        tracing::info!(
            library = library_id,
            transfer = turned.transfer_id,
            held = turned.hold,
            why = why.map(HeldFor::why),
            "what is sent to a Mirror was held, or goes on"
        );
        if turned.hold {
            for job_id in jobs {
                transfers::stop(state, job_id, StoppedBy::Server).await?;
            }
        }
    }
    Ok(())
}
