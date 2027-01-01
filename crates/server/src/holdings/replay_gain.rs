//! ReplayGain for a Holding: its tracks' loudness measured by the Agent,
//! and the gains written as tags.
//!
//! Two jobs, since the server can't hear the audio and the Agent decides
//! nothing (ADR 0006):
//!
//! 1. [`measure`] plans a `holding_loudness` job, queued at once: one
//!    `measure_loudness` of every track file of the Holding, as the server
//!    knows it. The Holding is the album, every Medium of it, as players
//!    and taggers group an album by its tags. The Agent decodes the files
//!    and measures them as ReplayGain 2.0 does (EBU R 128, which rsgain
//!    uses), and reports each file's loudness and peak and the album's.
//! 2. Once that job succeeds, [`write`] plans a `holding_replay_gain` job,
//!    queued at once: a `write_tags` on each file measured, with the gains
//!    worked out from the measurements ([`tags`]). Like every tag write it
//!    must leave the audio as it was, and its new hashes are recorded. A
//!    file that has changed since it was measured is left out.
//!
//! Neither is planned while another job on the Holding's files hasn't
//! ended (409).

use discurator_protocol::{Expect, LoudnessMeasure, Operation, OperationOutcome, VorbisComment};
use sqlx::types::Json;

use super::{
    lock_library,
    verify::{holding_and_library, queued, refuse_while_pending},
};
use crate::{
    AppState,
    error::ApiError,
    following,
    jobs::{
        self, JobKind, NewJob,
        planner::{self, PlanFile, PlanStep},
    },
    media_libraries,
};

/// ReplayGain 2.0's reference loudness, in LUFS: a track this loud gets a
/// gain of 0 dB.
pub const REFERENCE_LUFS: f64 = -18.0;

/// The comments this writes. One without a value is removed.
pub const TRACK_GAIN: &str = "REPLAYGAIN_TRACK_GAIN";
pub const TRACK_PEAK: &str = "REPLAYGAIN_TRACK_PEAK";
pub const ALBUM_GAIN: &str = "REPLAYGAIN_ALBUM_GAIN";
pub const ALBUM_PEAK: &str = "REPLAYGAIN_ALBUM_PEAK";

/// Plan and queue the job that measures the Holding `holding_id`'s tracks.
/// Its id. `NotFound` for no such Holding; 409 when it has no track files,
/// or a job that changes its files hasn't ended; 422 when its library's
/// Agent doesn't allow the root.
pub async fn measure(
    state: &AppState,
    holding_id: i64,
    created_by: Option<i64>,
) -> Result<i64, ApiError> {
    let (holding, library) = holding_and_library(state, holding_id).await?;
    following::refuse_change(&library)?;
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library.id).await?;
    refuse_while_pending(&mut tx, holding_id).await?;
    // In the order of the album: Media, then Tracks; files of no Track last.
    let files = sqlx::query!(
        "SELECT f.path, f.sha256 FROM library_files f
         LEFT JOIN tracks t ON t.id = f.track_id
         LEFT JOIN media m ON m.id = t.medium_id
         WHERE f.holding_id = $1 AND f.kind = 'track' AND f.audio_format IS NOT NULL
         ORDER BY m.position NULLS LAST, t.position NULLS LAST, f.path",
        holding_id
    )
    .fetch_all(&mut *tx)
    .await?;
    if files.is_empty() {
        return Err(ApiError::Conflict(
            "the Holding has no track files the Agent decodes (FLAC, MP3, M4A, Ogg Vorbis, \
             Opus) to measure"
                .to_owned(),
        ));
    }
    let mut read = Vec::with_capacity(files.len());
    for file in files {
        read.push(PlanFile {
            path: file.path,
            sha256: Some(super::sha(&file.sha256)?),
        });
    }
    let operations = planner::plan_in(
        &mut tx,
        &library,
        &[PlanStep::MeasureLoudness { files: read }],
    )
    .await?;
    let change = jobs::create_in(
        &mut tx,
        NewJob {
            kind: JobKind::HoldingLoudness,
            agent_id: library.agent_id,
            media_library_id: library.id,
            root_path: library.root_path.clone(),
            operations,
            created_by,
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
    tx.commit().await?;
    tracing::info!(
        holding = holding_id,
        job = change.job_id,
        "planned measuring a Holding's loudness"
    );
    queued(state, change, holding.release_id);
    Ok(change.job_id)
}

/// Plan and queue the job that writes the ReplayGain the job `measured`
/// (a `holding_loudness` job that succeeded) found into the Holding
/// `holding_id`'s files. `None` when there is nothing to write.
pub(super) async fn write(
    state: &AppState,
    measured: i64,
    holding_id: i64,
) -> Result<Option<i64>, ApiError> {
    let job = sqlx::query!(
        r#"SELECT j.media_library_id, j.root_path, j.created_by,
                  j.operations AS "operations: Json<Vec<Operation>>",
                  r.outcome AS "outcome: Json<OperationOutcome>"
           FROM jobs j JOIN job_results r ON r.job_id = j.id AND r.operation = 0
           WHERE j.id = $1"#,
        measured
    )
    .fetch_optional(&state.db)
    .await?;
    let Some(job) = job else { return Ok(None) };
    let (Some(library_id), Some(root)) = (job.media_library_id, job.root_path) else {
        return Ok(None);
    };
    let (
        Some(Operation::MeasureLoudness { files }),
        OperationOutcome::Done {
            loudness: Some(loudness),
            ..
        },
    ) = (job.operations.0.first(), job.outcome.0)
    else {
        tracing::warn!(job = measured, "a loudness job without its measurements");
        return Ok(None);
    };
    if loudness.tracks.len() != files.len() {
        tracing::warn!(
            job = measured,
            files = files.len(),
            measured = loudness.tracks.len(),
            "the Agent measured another number of files than it was given"
        );
        return Ok(None);
    }
    let Some(library) = media_libraries::get(&state.db, library_id).await? else {
        return Ok(None);
    };
    if library.root_path != root {
        // Measured at another root: those paths aren't this library's now.
        return Ok(None);
    }
    let release_id =
        sqlx::query_scalar!("SELECT release_id FROM holdings WHERE id = $1", holding_id)
            .fetch_optional(&state.db)
            .await?
            .ok_or(ApiError::NotFound)?;

    let prefix = format!("{}/", root.trim_end_matches('/'));
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library.id).await?;
    let mut steps = Vec::with_capacity(files.len());
    for (file, track) in files.iter().zip(&loudness.tracks) {
        let (Some(path), Expect::Sha256(measured_sha)) =
            (file.path.strip_prefix(&prefix), &file.expect)
        else {
            continue;
        };
        let now = sqlx::query!(
            "SELECT sha256, audio_format FROM library_files WHERE holding_id = $1 AND path = $2",
            holding_id,
            path
        )
        .fetch_optional(&mut *tx)
        .await?;
        if now.as_ref().map(|now| now.sha256.as_str()) != Some(measured_sha.to_string().as_str()) {
            tracing::warn!(
                job = measured,
                path,
                "a file changed or went after its loudness was measured, so it gets no ReplayGain"
            );
            continue;
        }
        let opus = now.and_then(|now| now.audio_format).as_deref() == Some("opus");
        let (set, remove) = if opus {
            r128_tags(track, &loudness.album)
        } else {
            tags(track, &loudness.album)
        };
        steps.push(PlanStep::WriteTags {
            path: path.to_owned(),
            sha256: Some(*measured_sha),
            set,
            remove,
        });
    }
    if steps.is_empty() {
        return Ok(None);
    }
    let operations = planner::plan_in(&mut tx, &library, &steps).await?;
    let change = jobs::create_in(
        &mut tx,
        NewJob {
            kind: JobKind::HoldingReplayGain,
            agent_id: library.agent_id,
            media_library_id: library.id,
            root_path: library.root_path.clone(),
            operations,
            created_by: job.created_by,
        },
        true,
    )
    .await?;
    sqlx::query!(
        "INSERT INTO holding_jobs (job_id, release_id, holding_id) VALUES ($1, $2, $3)",
        change.job_id,
        release_id,
        holding_id,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        holding = holding_id,
        job = change.job_id,
        measured,
        "planned writing a Holding's ReplayGain"
    );
    queued(state, change, release_id);
    Ok(Some(change.job_id))
}

/// The ReplayGain comments for a track measured as `track` on an album
/// measured as `album`, and the names to remove: a gain for silence (no
/// loudness) isn't written, and a stale one is removed. Gains as rsgain
/// writes them (`-7.89 dB`), peaks to six decimals (`0.988831`).
pub fn tags(track: &LoudnessMeasure, album: &LoudnessMeasure) -> (Vec<VorbisComment>, Vec<String>) {
    let mut set = Vec::new();
    let mut remove = Vec::new();
    for (gain_name, peak_name, measure) in [
        (TRACK_GAIN, TRACK_PEAK, track),
        (ALBUM_GAIN, ALBUM_PEAK, album),
    ] {
        match measure.integrated.filter(|loudness| loudness.is_finite()) {
            Some(loudness) => set.push(VorbisComment::new(gain_name, gain(loudness))),
            None => remove.push(gain_name.to_owned()),
        }
        let peak = if measure.sample_peak.is_finite() {
            measure.sample_peak.max(0.0)
        } else {
            0.0
        };
        set.push(VorbisComment::new(peak_name, format!("{peak:.6}")));
    }
    (set, remove)
}

/// Opus's own gains (RFC 7845, 5.2.1): `R128_TRACK_GAIN` and
/// `R128_ALBUM_GAIN`, each the gain in dB in Q7.8 (256ths of a dB, as a
/// whole number) that brings the track to -23 LUFS, EBU R 128's reference,
/// on top of the header's output gain, which is left alone (the measure is
/// of the audio as decoded, the output gain applied). Opus has no peak
/// tags. The `REPLAYGAIN_*` comments, which an Opus file mustn't have, are
/// removed.
pub fn r128_tags(
    track: &LoudnessMeasure,
    album: &LoudnessMeasure,
) -> (Vec<VorbisComment>, Vec<String>) {
    let mut set = Vec::new();
    let mut remove: Vec<String> = [TRACK_GAIN, TRACK_PEAK, ALBUM_GAIN, ALBUM_PEAK]
        .map(str::to_owned)
        .to_vec();
    for (name, measure) in [(R128_TRACK_GAIN, track), (R128_ALBUM_GAIN, album)] {
        match measure.integrated.filter(|loudness| loudness.is_finite()) {
            Some(loudness) => {
                let q78 = ((R128_REFERENCE_LUFS - loudness) * 256.0)
                    .round()
                    .clamp(f64::from(i16::MIN), f64::from(i16::MAX));
                set.push(VorbisComment::new(name, format!("{}", q78 as i16)));
            }
            None => remove.push(name.to_owned()),
        }
    }
    (set, remove)
}

/// Opus's track gain comment.
const R128_TRACK_GAIN: &str = "R128_TRACK_GAIN";
/// Opus's album gain comment.
const R128_ALBUM_GAIN: &str = "R128_ALBUM_GAIN";
/// EBU R 128's reference, which Opus's gains are to.
const R128_REFERENCE_LUFS: f64 = -23.0;

/// The gain that brings `loudness` (LUFS) to the reference.
fn gain(loudness: f64) -> String {
    let gain = REFERENCE_LUFS - loudness;
    // -0.00 reads oddly.
    let gain = if gain.abs() < 0.005 { 0.0 } else { gain };
    format!("{gain:.2} dB")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(integrated: Option<f64>, sample_peak: f64) -> LoudnessMeasure {
        LoudnessMeasure {
            integrated,
            sample_peak,
        }
    }

    #[test]
    fn gains_bring_the_loudness_to_minus_18_lufs() {
        let (set, remove) = tags(&measure(Some(-9.84), 0.9888314), &measure(Some(-20.5), 1.0));
        assert_eq!(
            set,
            [
                VorbisComment::new(TRACK_GAIN, "-8.16 dB"),
                VorbisComment::new(TRACK_PEAK, "0.988831"),
                VorbisComment::new(ALBUM_GAIN, "2.50 dB"),
                VorbisComment::new(ALBUM_PEAK, "1.000000"),
            ]
        );
        assert!(remove.is_empty());
        let (set, _) = tags(&measure(Some(-18.001), 0.5), &measure(Some(-18.0), 0.5));
        assert_eq!(set[0].value, "0.00 dB");
        assert_eq!(set[2].value, "0.00 dB");
    }

    #[test]
    fn opus_gets_q7_8_gains_to_minus_23_lufs() {
        let (set, remove) = r128_tags(&measure(Some(-9.84), 0.98), &measure(Some(-23.0), 1.0));
        assert_eq!(
            set,
            [
                VorbisComment::new(R128_TRACK_GAIN, "-3369"),
                VorbisComment::new(R128_ALBUM_GAIN, "0"),
            ]
        );
        assert_eq!(remove, [TRACK_GAIN, TRACK_PEAK, ALBUM_GAIN, ALBUM_PEAK]);
        let (set, remove) = r128_tags(&measure(None, 0.0), &measure(Some(-30.0), 0.1));
        assert_eq!(set, [VorbisComment::new(R128_ALBUM_GAIN, "1792")]);
        assert!(remove.contains(&R128_TRACK_GAIN.to_owned()));
    }

    #[test]
    fn silence_gets_a_peak_and_no_gain() {
        let (set, remove) = tags(&measure(None, 0.0), &measure(Some(-12.0), 0.7));
        assert_eq!(
            set,
            [
                VorbisComment::new(TRACK_PEAK, "0.000000"),
                VorbisComment::new(ALBUM_GAIN, "-6.00 dB"),
                VorbisComment::new(ALBUM_PEAK, "0.700000"),
            ]
        );
        assert_eq!(remove, [TRACK_GAIN]);
    }
}
