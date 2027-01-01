//! Pressing details beside the Discogs release's identifiers (#865, ADR
//! 0020): what a Copy's Discs say of their pressing, read off them by the
//! User ([`crate::copies::Disc`]'s `matrix`, `mastering_sid`, `mould_sid`),
//! and what the Discogs release the Release is linked to lists, so a Copy
//! linked to the wrong pressing shows itself.
//!
//! The identifiers are read from the newest Snapshot of the linked Discogs
//! release when asked, never stored on the Release: its `Matrix / Runout`,
//! `Mastering SID Code` and `Mould SID Code` identifiers, with their
//! descriptions ("Variant 1, CD1"). A Disc's value agrees with an
//! identifier of its kind when they are equal ignoring case and whitespace;
//! each line of a Disc's matrix counts on its own, since one is written per
//! ring or side.

use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::{
    auth::User,
    copies,
    discogs::model,
    error::ApiError,
    snapshots::{self, ExternalId},
};

/// What a pressing identifier is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PressingKind {
    /// Matrix / runout.
    Matrix,
    MasteringSid,
    MouldSid,
}

impl PressingKind {
    /// Its type in a Discogs release's identifiers.
    fn from_discogs(kind: &str) -> Option<Self> {
        match kind.trim() {
            "Matrix / Runout" => Some(Self::Matrix),
            "Mastering SID Code" => Some(Self::MasteringSid),
            "Mould SID Code" => Some(Self::MouldSid),
            _ => None,
        }
    }
}

/// One of the Discogs release's pressing identifiers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct PressingIdentifier {
    pub kind: PressingKind,
    #[schema(example = "TOCP-65562 1 A1")]
    pub value: String,
    /// Which disc or variant it is of, as Discogs writes it.
    #[schema(example = "Variant 1, CD1")]
    pub description: Option<String>,
}

/// A Disc's Pressing details, and which identifiers they agree with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct DiscPressing {
    pub disc_id: i64,
    pub medium_id: i64,
    /// Its Medium's position.
    pub position: i16,
    pub matrix: Option<String>,
    pub mastering_sid: Option<String>,
    pub mould_sid: Option<String>,
    /// The identifiers its details agree with, by their place in
    /// `identifiers` (from 0).
    pub agrees: Vec<usize>,
}

/// The Discogs release's pressing identifiers, beside a Copy's Discs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Pressings {
    /// The Discogs release they are of; `null` when the Release isn't linked
    /// to one.
    pub discogs_id: Option<i64>,
    /// The Snapshot they are read from; `null` when none was fetched yet.
    pub snapshot_id: Option<i64>,
    /// In the order Discogs lists them.
    pub identifiers: Vec<PressingIdentifier>,
    /// With `copy_id`, each of that Copy's Discs in position order; empty
    /// otherwise.
    pub discs: Vec<DiscPressing>,
}

/// A value as compared: lower case, without whitespace.
fn folded(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The identifiers `release` lists of pressings.
pub fn identifiers(release: &model::Release) -> Vec<PressingIdentifier> {
    release
        .identifiers
        .iter()
        .filter_map(|identifier| {
            let value = identifier.value.trim();
            (!value.is_empty()).then_some(())?;
            Some(PressingIdentifier {
                kind: PressingKind::from_discogs(&identifier.kind)?,
                value: value.to_owned(),
                description: Some(identifier.description.trim())
                    .filter(|description| !description.is_empty())
                    .map(str::to_owned),
            })
        })
        .collect()
}

/// Which of `identifiers` a Disc's details agree with.
pub fn agreeing(
    identifiers: &[PressingIdentifier],
    matrix: Option<&str>,
    mastering_sid: Option<&str>,
    mould_sid: Option<&str>,
) -> Vec<usize> {
    let lines: Vec<String> = matrix
        .into_iter()
        .flat_map(str::lines)
        .map(folded)
        .filter(|line| !line.is_empty())
        .collect();
    identifiers
        .iter()
        .enumerate()
        .filter(|(_, identifier)| {
            let theirs = folded(&identifier.value);
            match identifier.kind {
                PressingKind::Matrix => lines.contains(&theirs),
                PressingKind::MasteringSid => {
                    mastering_sid.is_some_and(|ours| folded(ours) == theirs)
                }
                PressingKind::MouldSid => mould_sid.is_some_and(|ours| folded(ours) == theirs),
            }
        })
        .map(|(index, _)| index)
        .collect()
}

/// The Release `release_id`'s pressing identifiers, and the Copy
/// `copy_id`'s Discs beside them. `NotFound` without the Release, or a Copy
/// of it that `user` may see.
pub async fn of(
    db: &PgPool,
    user: &User,
    release_id: i64,
    copy_id: Option<i64>,
) -> Result<Pressings, ApiError> {
    let discogs_id =
        sqlx::query_scalar!("SELECT discogs_id FROM releases WHERE id = $1", release_id)
            .fetch_optional(db)
            .await?
            .ok_or(ApiError::NotFound)?;
    let copy = match copy_id {
        None => None,
        Some(copy_id) => {
            let copy = copies::get(db, user, copy_id).await?;
            if copy.release.id != release_id {
                return Err(ApiError::NotFound);
            }
            Some(copy)
        }
    };
    let snapshot = match discogs_id {
        Some(id) => snapshots::latest(db, release_id, &ExternalId::Discogs(id)).await?,
        None => None,
    };
    let identifiers = match &snapshot {
        Some(snapshot) => {
            let release: model::Release = serde_json::from_value(snapshot.payload.clone())
                .map_err(|error| ApiError::Internal(error.into()))?;
            identifiers(&release)
        }
        None => Vec::new(),
    };
    let discs = copy
        .map(|copy| {
            copy.discs
                .into_iter()
                .map(|disc| DiscPressing {
                    agrees: agreeing(
                        &identifiers,
                        disc.matrix.as_deref(),
                        disc.mastering_sid.as_deref(),
                        disc.mould_sid.as_deref(),
                    ),
                    disc_id: disc.id,
                    medium_id: disc.medium_id,
                    position: disc.position,
                    matrix: disc.matrix,
                    mastering_sid: disc.mastering_sid,
                    mould_sid: disc.mould_sid,
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Pressings {
        discogs_id,
        snapshot_id: snapshot.map(|snapshot| snapshot.id),
        identifiers,
        discs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identifier(kind: PressingKind, value: &str) -> PressingIdentifier {
        PressingIdentifier {
            kind,
            value: value.to_owned(),
            description: None,
        }
    }

    #[test]
    fn values_agree_ignoring_case_and_whitespace_each_matrix_line_on_its_own() {
        let theirs = [
            identifier(PressingKind::Matrix, "TOCP-65562  1 A1"),
            identifier(PressingKind::Matrix, "TOCP-65563 1 A1"),
            identifier(PressingKind::MasteringSid, "IFPI L555"),
            identifier(PressingKind::MouldSid, "IFPI 45A1"),
        ];
        assert_eq!(
            agreeing(
                &theirs,
                Some("tocp-65562 1 a1\nTOCP-65563 1A1"),
                Some("ifpi l555"),
                None
            ),
            [0, 1, 2]
        );
        // A SID code isn't a matrix.
        assert_eq!(
            agreeing(&theirs, Some("IFPI 45A1"), None, None),
            Vec::<usize>::new()
        );
        assert_eq!(agreeing(&theirs, None, None, Some("IFPI 45a1")), [3]);
    }
}
