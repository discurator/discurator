//! What the lists of work share (#1233): Jobs, Bulk jobs and Transfers are
//! filtered by what they are about, by who started them, and sorted by time,
//! with the same parameters meaning the same on all three.
//!
//! What a text finds is looked up once per request ([`About::find`]) and
//! handed to the list's own query as ids: the folders and titles are few
//! beside the work done on them, and folding a text is what costs.

use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::listing::Order;

/// Who started a piece of work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StartedBy {
    /// A User (`created_by`).
    User,
    /// A Media library's schedule.
    Schedule,
    /// The server, by itself: `created_by` is `null` and no schedule did.
    /// Work of a User who has been deleted since counts as this too.
    Server,
}

impl StartedBy {
    /// As the lists' queries name it.
    fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Schedule => "schedule",
            Self::Server => "server",
        }
    }

    /// `these` to bind: empty for anybody.
    pub(crate) fn names(these: &[Self]) -> Vec<String> {
        these.iter().map(|by| by.name().to_owned()).collect()
    }
}

/// Whether the oldest come first: work is listed newest first unless asked.
pub(crate) fn oldest_first(order: Option<Order>) -> bool {
    order == Some(Order::Asc)
}

/// What a list's `q` finds, by id: what work can be about.
#[derive(Debug, Default)]
pub(crate) struct About {
    /// The text, trimmed. A list folds it for what only it has.
    pub q: String,
    /// Releases whose title contains it, the Original or a Variant.
    pub releases: Vec<i64>,
    /// Holdings of those Releases, and those whose folder contains it.
    pub holdings: Vec<i64>,
    /// Holdings that are gone, likewise.
    pub removed_holdings: Vec<i64>,
    /// Media libraries whose name contains it.
    pub libraries: Vec<i64>,
}

impl About {
    /// What `q` finds, ignoring case and accents as every list's search does
    /// (`search_fold`). `None` without a text: then everything matches.
    pub async fn find(db: &PgPool, q: Option<&str>) -> sqlx::Result<Option<Self>> {
        let Some(q) = q.map(str::trim).filter(|q| !q.is_empty()) else {
            return Ok(None);
        };
        let found = sqlx::query!(
            r#"WITH titled AS (
                   SELECT r.id FROM releases r
                   WHERE r.title_id IN (SELECT t.id FROM texts t
                                        WHERE strpos(t.original_folded, (SELECT search_fold($1))) > 0)
                      OR r.title_id IN (SELECT v.text_id FROM text_variants v
                                        WHERE strpos(v.value_folded, (SELECT search_fold($1))) > 0)
               )
               SELECT ARRAY(SELECT id FROM titled) AS "releases!",
                      ARRAY(SELECT h.id FROM holdings h
                            WHERE h.release_id IN (SELECT id FROM titled)
                               OR strpos(search_fold(h.folder), (SELECT search_fold($1))) > 0)
                          AS "holdings!",
                      ARRAY(SELECT h.id FROM removed_holdings h
                            WHERE h.release_id IN (SELECT id FROM titled)
                               OR strpos(search_fold(concat_ws(E'\n', h.folder, h.release_title)),
                                         (SELECT search_fold($1))) > 0)
                          AS "removed_holdings!",
                      ARRAY(SELECT l.id FROM media_libraries l
                            WHERE strpos(search_fold(l.name), (SELECT search_fold($1))) > 0)
                          AS "libraries!""#,
            q
        )
        .fetch_one(db)
        .await?;
        Ok(Some(Self {
            q: q.to_owned(),
            releases: found.releases,
            holdings: found.holdings,
            removed_holdings: found.removed_holdings,
            libraries: found.libraries,
        }))
    }
}
