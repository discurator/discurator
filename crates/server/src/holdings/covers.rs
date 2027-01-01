//! A Holding's front cover: the sidecar beside its files, and the cover
//! embedded in each.
//!
//! [`refresh`] plans whatever brings a Holding's covers to the Release's
//! front image now, in jobs of their own (`holding_cover`), queued at once:
//!
//! - in a library that writes cover sidecars (`write_cover_sidecar`),
//!   `cover.<ext>` in the Holding's folder, written if it isn't this image
//!   already, and any other cover sidecar of the Holding moved to the trash
//!   (one of another format);
//! - in a library that embeds front covers (`embed_front_cover`), the
//!   image embedded in every track file that doesn't have this one, which
//!   rewrites it and records its new hashes. Only JPEG and PNG are
//!   embedded, as FLAC players expect.
//!
//! It runs once a Rip is finished into the Holding, and whenever the
//! Release's front image changes ([`refresh_release`]), so replacing a
//! cover re-embeds it and re-hashes the files. Without a front image
//! nothing is planned and what the files have stays. The image goes in each
//! operation inline, so the operations are split over as many jobs as keep
//! each under the plan limit; an image too big to embed even once is left
//! out, and logged.

use discurator_protocol::FileContent;

use super::{LibraryFileKind, lock_library, nudge};
use crate::{
    AppState,
    error::ApiError,
    events::LiveEvent,
    images,
    jobs::{
        self, JobKind, NewJob, PLAN_MAX_BYTES,
        planner::{self, PlanStep},
    },
    media_libraries,
};

/// The sidecar's name, without its extension.
pub const SIDECAR_NAME: &str = "cover";

/// What one operation's JSON comes to besides its image, at most: its path
/// (up to a few hundred bytes, escaped) and the rest of the object.
const OPERATION_OVERHEAD: usize = 4096;

/// Plan the jobs that bring the Holding `holding_id`'s covers to its
/// Release's front image, unless a cover job for it hasn't ended yet (it
/// is planned again when the front changes next), or a job is removing it.
/// The job ids.
pub async fn refresh(state: &AppState, holding_id: i64) -> Result<Vec<i64>, ApiError> {
    let db = &state.db;
    let Some(holding) = sqlx::query!(
        "SELECT release_id, media_library_id, folder FROM holdings WHERE id = $1",
        holding_id
    )
    .fetch_optional(db)
    .await?
    else {
        return Ok(Vec::new());
    };
    let Some(library) = media_libraries::get(db, holding.media_library_id).await? else {
        return Ok(Vec::new());
    };
    // A following library's covers come with its source's.
    if library.follows.is_some()
        || !library.root_allowed
        || !(library.write_cover_sidecar || library.embed_front_cover)
    {
        return Ok(Vec::new());
    }
    let Some(front) = images::front(&mut *db.acquire().await?, holding.release_id).await? else {
        return Ok(Vec::new());
    };
    let Some(path) = state.images.original_path(&front.sha256) else {
        tracing::warn!(
            holding = holding_id,
            "the server keeps no images (no data directory), so the Holding's cover isn't written"
        );
        return Ok(Vec::new());
    };
    let image = match tokio::fs::read(&path).await {
        Ok(image) => image,
        Err(error) => {
            tracing::error!(
                holding = holding_id,
                image = front.sha256,
                error = &error as &dyn std::error::Error,
                "couldn't read the Release's front image to write a Holding's cover"
            );
            return Ok(Vec::new());
        }
    };

    let mut tx = db.begin().await?;
    lock_library(&mut tx, library.id).await?;
    if sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
               WHERE hj.holding_id = $1 AND j.kind IN ('holding_cover', 'remove_holding')
                 AND j.state IN ('planned', 'queued', 'running')) AS "pending!""#,
        holding_id
    )
    .fetch_one(&mut *tx)
    .await?
    {
        return Ok(Vec::new());
    }
    let files = sqlx::query!(
        r#"SELECT path, kind AS "kind: LibraryFileKind", sha256, embedded_cover, audio_format
           FROM library_files WHERE holding_id = $1 ORDER BY path"#,
        holding_id
    )
    .fetch_all(&mut *tx)
    .await?;

    let content = FileContent::base64(image);
    let mut sidecar = Vec::new();
    if library.write_cover_sidecar {
        let extension = match front.mime_type.as_str() {
            "image/png" => "png",
            "image/webp" => "webp",
            "image/gif" => "gif",
            _ => "jpg",
        };
        let path = format!("{}/{SIDECAR_NAME}.{extension}", holding.folder);
        let mut current = None;
        for file in files
            .iter()
            .filter(|file| file.kind == LibraryFileKind::Cover)
        {
            if file.path == path {
                current = Some(file);
            } else {
                sidecar.push(PlanStep::Trash {
                    path: file.path.clone(),
                    sha256: Some(super::sha(&file.sha256)?),
                });
            }
        }
        match current {
            Some(file) if file.sha256 == front.sha256 => {}
            current => sidecar.push(PlanStep::WriteSidecar {
                path,
                content: content.clone(),
                sha256: current.map(|file| super::sha(&file.sha256)).transpose()?,
            }),
        }
    }
    let mut embeds = Vec::new();
    if library.embed_front_cover && matches!(front.mime_type.as_str(), "image/jpeg" | "image/png") {
        for file in files.iter().filter(|file| {
            // A file kept as it is gets no cover: its format isn't tagged.
            file.kind == LibraryFileKind::Track
                && file.audio_format.is_some()
                && file.embedded_cover.as_deref() != Some(&front.sha256)
        }) {
            embeds.push(PlanStep::EmbedCover {
                path: file.path.clone(),
                sha256: Some(super::sha(&file.sha256)?),
                image: content.clone(),
                mime_type: front.mime_type.clone(),
            });
        }
    }
    // Base64 is 4 bytes for every 3.
    let each = content.bytes().len().div_ceil(3) * 4 + OPERATION_OVERHEAD;
    let per_job = PLAN_MAX_BYTES / each;
    if per_job == 0 {
        tracing::warn!(
            holding = holding_id,
            image = front.sha256,
            bytes = content.bytes().len(),
            "the Release's front image is too big for a job, so the Holding's cover isn't written"
        );
        return Ok(Vec::new());
    }
    let mut batches: Vec<Vec<PlanStep>> = Vec::new();
    let mut steps = sidecar;
    for embed in embeds {
        if steps.len() >= per_job {
            batches.push(std::mem::take(&mut steps));
        }
        steps.push(embed);
    }
    if !steps.is_empty() {
        batches.push(steps);
    }

    let mut changes = Vec::with_capacity(batches.len());
    for steps in &batches {
        let operations = planner::plan_in(&mut tx, &library, steps).await?;
        let change = jobs::create_in(
            &mut tx,
            NewJob {
                kind: JobKind::HoldingCover,
                agent_id: library.agent_id,
                media_library_id: library.id,
                root_path: library.root_path.clone(),
                operations,
                created_by: None,
            },
            true,
        )
        .await?;
        sqlx::query!(
            "INSERT INTO holding_jobs (job_id, release_id, holding_id) VALUES ($1, $2, $3)",
            change.job_id,
            holding.release_id,
            holding_id,
        )
        .execute(&mut *tx)
        .await?;
        changes.push(change);
    }
    tx.commit().await?;
    for change in &changes {
        tracing::info!(
            holding = holding_id,
            job = change.job_id,
            "planned writing a Holding's cover"
        );
        state.events.publish(change.event());
    }
    if let Some(change) = changes.first() {
        state.events.publish(LiveEvent::HoldingsChanged {
            release_id: holding.release_id,
            media_library_id: library.id,
        });
        nudge(state, change.agent_id);
    }
    Ok(changes.iter().map(|change| change.job_id).collect())
}

/// [`refresh`] every Holding of the Release `release_id`, whose front image
/// just changed, in the background.
pub fn refresh_release(state: &AppState, release_id: i64) {
    let state = state.clone();
    tokio::spawn(async move {
        let holdings = match sqlx::query_scalar!(
            "SELECT id AS \"id!\" FROM ordinary_holdings WHERE release_id = $1 ORDER BY id",
            release_id
        )
        .fetch_all(&state.db)
        .await
        {
            Ok(holdings) => holdings,
            Err(error) => {
                tracing::error!(
                    release = release_id,
                    error = &error as &dyn std::error::Error,
                    "couldn't find the Holdings whose covers to write"
                );
                return;
            }
        };
        for holding in holdings {
            if let Err(error) = refresh(&state, holding).await {
                tracing::error!(
                    holding,
                    error = &error as &dyn std::error::Error,
                    "couldn't plan writing a Holding's cover"
                );
            }
        }
    });
}
