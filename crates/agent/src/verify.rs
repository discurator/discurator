//! Checking a Rip against AccurateRip and CTDB, and giving it its Verdict
//! (ADR 0003, GLOSSARY: Verdict).
//!
//! A Rip session (#53) does it in three steps: it starts the lookups
//! ([`Databases::lookup`](crate::databases::Databases::lookup)) as soon as
//! it has the TOC, so they run while the disc is read; it rips into a
//! [`Checksummer`](crate::checksums::Checksummer) (beside the FLAC encoder,
//! as a pair of [`TrackOutput`](crate::rip::TrackOutput)s); and when both
//! are done, [`verify`] turns the checksums and the answers into a
//! [`RipVerification`], which goes into the rip log (#51) and to the server
//! in the Rip's `rip` message (`discurator_protocol::RipReport`).
//!
//! **Matching.** A track matches a database when the database has one of
//! its checksums: AccurateRip v1 or v2, or CTDB's CRC32, as ripped. If none
//! does but the database has checksums for the track, AccurateRip v1 and the
//! CTDB CRC32 are tried again at every shift within
//! [`OFFSET_RANGE`](crate::checksums::OFFSET_RANGE), for another pressing
//! of the disc; the shift with the most agreeing rips wins, the nearest
//! of equals. CTDB's own per-entry offsets and parity aren't used.
//!
//! **AccurateRip v2 at a pressing offset** (#673). v2 can't be shifted from
//! a track's ends as v1 can ([`crate::checksums`]), but most AccurateRip
//! submissions of the last decade are v2, so another pressing's rips
//! usually match only that. Once a shift is known, from CTDB's matches or
//! AccurateRip v1's, [`verify_with`] works out v2 at it (at most the two
//! shifts most tracks matched at) for each track AccurateRip has but didn't
//! match as ripped, from the track's whole audio, which its caller reads
//! again: an Imported Rip's decoded files ([`crate::check`]), or a fresh
//! Rip's FLAC files ([`crate::ripping`]). A v2 that matches makes the track
//! Matched at that offset, its confidence both versions' there together.
//!
//! The confidence of a match is the number of rips that agree: both
//! AccurateRip versions' together. One is enough, for either database: a
//! rip of another copy of the disc that came out the same, bit for bit, is
//! independent evidence. riprip discounts CTDB matches below two because
//! anyone can submit to CTDB; the Agent never submits, so a match is never
//! with itself.
//!
//! The Verdict is [`Verdict::of`]'s, whose docs have the rule.

use std::{borrow::Cow, collections::BTreeMap};

use discurator_protocol::{RipVerification, TrackMatch, TrackVerification, Verdict};

use crate::{
    checksums::{Checksummed, DiscChecksums},
    databases::{Answer, Lookups},
};

/// Check a Rip's checksums against what the databases answered, without
/// AccurateRip v2 at other offsets.
pub fn verify(checksums: &DiscChecksums, lookups: &Lookups) -> RipVerification {
    verify_with(checksums, lookups, |_| None)
}

/// [`verify`], and AccurateRip v2 at the pressing offsets the other matches
/// found (the module docs), with `audio` giving a track's whole audio as
/// ripped when asked, or `None` when it can't be had.
pub fn verify_with<'a>(
    checksums: &DiscChecksums,
    lookups: &Lookups,
    mut audio: impl FnMut(&Checksummed) -> Option<Cow<'a, [u8]>>,
) -> RipVerification {
    let mut tracks = first_look(checksums, lookups);
    let shifts = shifts(&tracks);
    if !shifts.is_empty() {
        for (n, (track, verification)) in checksums.tracks().iter().zip(&mut tracks).enumerate() {
            let Some(known) = lookups.accuraterip.track(track.index) else {
                continue;
            };
            if matches!(
                verification.accuraterip,
                TrackMatch::Matched { offset: 0, .. }
            ) {
                continue;
            }
            let Some(audio) = audio(track) else {
                continue;
            };
            let v1s = checksums.accuraterip_shifted(n);
            let found = shifts
                .iter()
                .filter_map(|&offset| {
                    let v2 = checksums.accuraterip_v2_at(n, &audio, offset)?;
                    let v2_confidence = known.get(&v2).copied()?;
                    let v1 = v1s.iter().find(|(at, _)| *at == offset).map(|(_, v1)| *v1);
                    let v1_confidence = v1
                        .filter(|&v1| v1 != v2)
                        .and_then(|v1| known.get(&v1).copied())
                        .unwrap_or(0);
                    Some((offset, v1_confidence + v2_confidence))
                })
                .max_by_key(|&(offset, confidence)| {
                    (confidence, std::cmp::Reverse(offset.unsigned_abs()))
                });
            let Some((offset, confidence)) = found else {
                continue;
            };
            let better = match verification.accuraterip {
                TrackMatch::Matched {
                    confidence: had, ..
                } => confidence > had,
                _ => true,
            };
            if better {
                tracing::debug!(
                    track = track.number,
                    offset,
                    confidence,
                    "AccurateRip v2 matched at a pressing offset"
                );
                verification.accuraterip = TrackMatch::Matched { confidence, offset };
            }
        }
    }
    let accuraterip = lookups.accuraterip.lookup();
    let ctdb = lookups.ctdb.lookup();
    RipVerification::new(accuraterip, ctdb, tracks)
}

/// The pressing offsets the tracks matched at, other than 0, in either
/// database: the two most tracks matched at, the nearest of equals.
fn shifts(tracks: &[TrackVerification]) -> Vec<i32> {
    let mut counts: BTreeMap<i32, usize> = BTreeMap::new();
    for track in tracks {
        for matched in [&track.accuraterip, &track.ctdb] {
            if let TrackMatch::Matched { offset, .. } = matched
                && *offset != 0
            {
                *counts.entry(*offset).or_default() += 1;
            }
        }
    }
    let mut shifts: Vec<(i32, usize)> = counts.into_iter().collect();
    shifts.sort_by_key(|&(offset, count)| (std::cmp::Reverse(count), offset.unsigned_abs()));
    shifts
        .into_iter()
        .take(2)
        .map(|(offset, _)| offset)
        .collect()
}

/// Each track as ripped, and v1 and CTDB at other offsets.
fn first_look(checksums: &DiscChecksums, lookups: &Lookups) -> Vec<TrackVerification> {
    checksums
        .tracks()
        .iter()
        .enumerate()
        .map(|(n, track)| {
            let accuraterip = matching(&lookups.accuraterip, track.index, || {
                let as_ripped = [
                    track.checksums.accuraterip_v1,
                    track.checksums.accuraterip_v2,
                ];
                (as_ripped, checksums.accuraterip_shifted(n))
            });
            let ctdb = matching(&lookups.ctdb, track.index, || {
                ([track.checksums.ctdb; 2], checksums.ctdb_shifted(n))
            });
            TrackVerification {
                number: track.number,
                // Until every match is in ([`verify_with`]).
                verdict: Verdict::Suspect,
                checksums: track.checksums,
                clean: track.clean,
                accuraterip,
                ctdb,
            }
        })
        .collect()
}

/// How a track's checksums fare in one database's answer. `checksums`
/// gives them as ripped (both AccurateRip versions, or CTDB's twice), and
/// the one that is checked at other offsets at each offset; it is only
/// worked out when the database has the track.
fn matching(
    answer: &Answer,
    index: usize,
    checksums: impl FnOnce() -> ([u32; 2], Vec<(i32, u32)>),
) -> TrackMatch {
    let Some(known) = answer.track(index) else {
        return TrackMatch::Absent;
    };
    let ([first, second], shifted) = checksums();
    let confidence = |crc: u32| known.get(&crc).copied().unwrap_or(0);
    let as_ripped = confidence(first)
        + if second == first {
            0
        } else {
            confidence(second)
        };
    if as_ripped > 0 {
        return TrackMatch::Matched {
            confidence: as_ripped,
            offset: 0,
        };
    }
    best(known, shifted).map_or(TrackMatch::Mismatched, |(offset, confidence)| {
        TrackMatch::Matched { confidence, offset }
    })
}

/// The shift with the most agreeing rips, the nearest of equals.
fn best(known: &BTreeMap<u32, u32>, shifted: Vec<(i32, u32)>) -> Option<(i32, u32)> {
    shifted
        .into_iter()
        .filter_map(|(offset, crc)| Some((offset, *known.get(&crc)?)))
        .max_by_key(|&(offset, confidence)| (confidence, std::cmp::Reverse(offset.unsigned_abs())))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;

    use axum::http::StatusCode;
    use discurator_protocol::Lookup;

    use super::*;
    use crate::{
        checksums::{
            ACCURATERIP_SKIP_END, ACCURATERIP_SKIP_START, CTDB_SKIP, Checksummer, accuraterip,
            crc32,
        },
        databases::tests::{Answers, FakeDatabases, accuraterip_answer, ctdb_answer, paths},
        disc::{
            Cancel, DiscReader, Toc,
            fake::{ErrorKind, ErrorRule, tests::Fixture},
        },
        rip::{RipOptions, RipPlan, RippedTrack, TrackOutput, rip},
    };

    /// What the databases would hold for a disc: each audio track's
    /// AccurateRip v1 and v2 and CTDB checksums, worked out from the
    /// fixture's WAV directly (not from a rip of it), with its audio
    /// shifted `shift` samples later for another pressing.
    pub(crate) fn published(fixture: &Fixture, toc: &Toc, shift: i64) -> Vec<(u32, u32, u32)> {
        let audio: Vec<u8> = toc
            .audio_tracks()
            .flat_map(|track| {
                let sectors = toc.track_sectors(track.number).unwrap();
                let samples = u64::from(sectors.start) * 588..u64::from(sectors.end) * 588;
                let first = toc.audio_sectors().start;
                let disc = u64::from(first) * 588..u64::from(toc.audio_end()) * 588;
                samples
                    .flat_map(|sample| {
                        let source = sample as i64 + shift;
                        if disc.contains(&(source as u64)) && source >= 0 {
                            fixture.source(source as u64..source as u64 + 1).to_vec()
                        } else {
                            vec![0; 4]
                        }
                    })
                    .collect::<Vec<u8>>()
            })
            .collect();
        let tracks: Vec<_> = toc.audio_tracks().collect();
        let first = toc.audio_tracks().next().unwrap().start;
        let disc_samples = u64::from(toc.audio_end() - first) * 588;
        let mut at = 0;
        tracks
            .iter()
            .enumerate()
            .map(|(index, track)| {
                let samples = toc.track_sectors(track.number).unwrap().len() * 588;
                let bytes = &audio[at * 4..(at + samples) * 4];
                at += samples;
                let (first, last) = (index == 0, index + 1 == tracks.len());
                let (v1, v2) = accuraterip(
                    bytes,
                    if first { ACCURATERIP_SKIP_START } else { 0 },
                    if last { ACCURATERIP_SKIP_END } else { 0 },
                );
                let rest = (disc_samples % CTDB_SKIP as u64) as usize;
                let ctdb = crc32(
                    bytes,
                    if first { CTDB_SKIP } else { 0 },
                    if last { CTDB_SKIP + rest } else { 0 },
                );
                (v1, v2, ctdb)
            })
            .collect()
    }

    /// Rip the fixture with its read offset, and verify it against the
    /// fake databases.
    async fn rip_and_verify(fixture: &Fixture, answers: Answers) -> RipVerification {
        rip_and_verify_both(fixture, answers).await.0
    }

    /// [`rip_and_verify`], with the tracks' audio for AccurateRip v2 at a
    /// pressing offset, and without it.
    async fn rip_and_verify_both(
        fixture: &Fixture,
        answers: Answers,
    ) -> (RipVerification, RipVerification) {
        let toc = fixture.reader().toc().unwrap();
        let plan = RipPlan {
            toc: toc.clone(),
            read_offset: fixture.disc.read_offset,
            tracks: Vec::new(),
            options: RipOptions {
                chunk_sectors: 8,
                max_rereads: 3,
                ..RipOptions::default()
            },
        };
        let fake = FakeDatabases::start(answers).await;
        let databases = fake.databases();
        // The lookups run while the disc is read, as in a Rip session.
        let lookups = tokio::spawn({
            let toc = toc.clone();
            async move { databases.lookup(&toc).await }
        });
        // Each track's audio is kept, as its file would be, for AccurateRip
        // v2 at another pressing's offset.
        let mut both = (Checksummer::new(&toc), Kept::default());
        let mut reader = fixture.reader();
        rip(
            &mut reader,
            &plan,
            &mut both,
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
        let (checksummer, kept) = both;
        let lookups = lookups.await.unwrap();
        let checksums = checksummer.finish();
        let without = verify(&checksums, &lookups);
        let with = verify_with(&checksums, &lookups, |track| {
            kept.0
                .get(&track.number)
                .map(|audio| Cow::Borrowed(audio.as_slice()))
        });
        (with, without)
    }

    /// Each track's audio, by number, as a Rip's files keep it.
    #[derive(Default)]
    struct Kept(BTreeMap<u8, Vec<u8>>);

    impl TrackOutput for Kept {
        fn track(&mut self, track: &RippedTrack) -> anyhow::Result<()> {
            self.0.insert(track.report.number, track.audio.clone());
            Ok(())
        }
    }

    /// A five-track disc after a hidden track, in a Drive with the ripping
    /// machine's +6 read offset, and the paths its lookups ask for.
    fn disc(name: &str) -> (Fixture, Toc, String, String) {
        let mut fixture = Fixture::new(name, 10, &[60, 45, 70, 40, 52]);
        fixture.disc.read_offset = 6;
        let toc = fixture.reader().toc().unwrap();
        let (accuraterip, ctdb) = paths(&toc);
        (fixture, toc, accuraterip, ctdb)
    }

    fn statuses(verification: &RipVerification) -> Vec<(&TrackMatch, &TrackMatch, bool)> {
        verification
            .tracks
            .iter()
            .map(|track| (&track.accuraterip, &track.ctdb, track.clean))
            .collect()
    }

    fn matched(confidence: u32, offset: i32) -> TrackMatch {
        TrackMatch::Matched { confidence, offset }
    }

    #[tokio::test]
    async fn a_disc_both_databases_have_rips_accurate() {
        let (fixture, toc, accuraterip, ctdb) = disc("verify-accurate");
        let published = published(&fixture, &toc, 0);
        // AccurateRip has a v1 submission and a v2 one, and some junk; CTDB
        // has this pressing and another.
        let v1: Vec<(u8, u32)> = published.iter().map(|track| (7, track.0)).collect();
        let v2: Vec<(u8, u32)> = published.iter().map(|track| (3, track.1)).collect();
        let junk: Vec<(u8, u32)> = published.iter().map(|_| (2, 0xdead_beef)).collect();
        let crcs: Vec<u32> = published.iter().map(|track| track.2).collect();
        let answers = Answers::default()
            .with(
                accuraterip,
                StatusCode::OK,
                accuraterip_answer(&toc, &[v1, v2, junk]),
            )
            .with(
                ctdb,
                StatusCode::OK,
                ctdb_answer(&[(40, crcs), (2, vec![1, 2, 3, 4, 5])]),
            );
        let verification = rip_and_verify(&fixture, answers).await;
        assert_eq!(verification.verdict, Verdict::Accurate);
        assert_eq!(verification.accuraterip, Lookup::Found);
        assert_eq!(verification.ctdb, Lookup::Found);
        for (track, expected) in verification.tracks.iter().zip(&published) {
            assert_eq!(track.accuraterip, matched(10, 0), "track {}", track.number);
            assert_eq!(track.ctdb, matched(40, 0), "track {}", track.number);
            assert!(track.clean);
            assert_eq!(
                (
                    track.checksums.accuraterip_v1,
                    track.checksums.accuraterip_v2,
                    track.checksums.ctdb
                ),
                *expected
            );
        }
        assert_eq!(
            verification
                .tracks
                .iter()
                .map(|track| track.number)
                .collect::<Vec<_>>(),
            [1, 2, 3, 4, 5]
        );
    }

    #[tokio::test]
    async fn another_pressing_s_checksums_match_at_its_offset() {
        let (fixture, toc, accuraterip, ctdb) = disc("verify-pressing");
        // The databases' pressing has its audio 30 samples later than this
        // one: AccurateRip has only v2 for it (as ripped), CTDB its CRC32.
        let later = published(&fixture, &toc, 30);
        let v2: Vec<(u8, u32)> = later.iter().map(|track| (9, track.1)).collect();
        let v1: Vec<(u8, u32)> = later.iter().map(|track| (4, track.0)).collect();
        let answers = Answers::default()
            .with(
                accuraterip,
                StatusCode::OK,
                accuraterip_answer(&toc, &[v1, v2]),
            )
            .with(
                ctdb,
                StatusCode::OK,
                ctdb_answer(&[(6, later.iter().map(|track| track.2).collect())]),
            );
        let (verification, without) = rip_and_verify_both(&fixture, answers).await;
        assert_eq!(verification.verdict, Verdict::Accurate);
        for track in &verification.tracks {
            // Both versions' rips at the shift (#673).
            assert_eq!(track.accuraterip, matched(13, 30), "track {}", track.number);
            assert_eq!(track.ctdb, matched(6, 30), "track {}", track.number);
        }
        // Without the audio, v2 isn't checked shifted, and only v1's count.
        for track in &without.tracks {
            assert_eq!(track.accuraterip, matched(4, 30), "track {}", track.number);
        }
    }

    #[tokio::test]
    async fn accuraterip_v2_alone_matches_at_the_offset_ctdb_found() {
        // As seen on 1.4.0 (#673): CTDB matches another pressing, and
        // AccurateRip has only v2 submissions of it, so v1 can't find the
        // shift and v2 as ripped doesn't match.
        let (fixture, toc, accuraterip, ctdb) = disc("verify-v2-shift");
        let earlier = published(&fixture, &toc, -103);
        let v2: Vec<(u8, u32)> = earlier.iter().map(|track| (12, track.1)).collect();
        let crcs: Vec<u32> = earlier.iter().map(|track| track.2).collect();
        let answers = Answers::default()
            .with(
                accuraterip.clone(),
                StatusCode::OK,
                accuraterip_answer(&toc, std::slice::from_ref(&v2)),
            )
            .with(ctdb.clone(), StatusCode::OK, ctdb_answer(&[(5, crcs)]));
        let (verification, without) = rip_and_verify_both(&fixture, answers).await;
        for track in &verification.tracks {
            assert_eq!(
                track.accuraterip,
                matched(12, -103),
                "track {}",
                track.number
            );
            assert_eq!(track.ctdb, matched(5, -103), "track {}", track.number);
        }
        assert_eq!(verification.verdict, Verdict::Accurate);
        for track in &without.tracks {
            assert_eq!(
                track.accuraterip,
                TrackMatch::Mismatched,
                "track {}",
                track.number
            );
        }

        // With no other match to say where to look, v2 isn't tried shifted.
        let answers = Answers::default()
            .with(accuraterip, StatusCode::OK, accuraterip_answer(&toc, &[v2]))
            .with(ctdb, StatusCode::NOT_FOUND, String::new());
        let verification = rip_and_verify(&fixture, answers).await;
        for track in &verification.tracks {
            assert_eq!(
                track.accuraterip,
                TrackMatch::Mismatched,
                "track {}",
                track.number
            );
        }
    }

    #[test]
    fn the_shifts_tried_are_the_two_most_tracks_matched_at() {
        let track = |accuraterip: TrackMatch, ctdb: TrackMatch| TrackVerification {
            number: 1,
            verdict: Verdict::Suspect,
            checksums: discurator_protocol::TrackChecksums {
                accuraterip_v1: 0,
                accuraterip_v2: 0,
                ctdb: 0,
            },
            clean: true,
            accuraterip,
            ctdb,
        };
        let tracks = [
            track(matched(1, 0), matched(1, -103)),
            track(TrackMatch::Mismatched, matched(1, -103)),
            track(matched(1, 30), matched(1, 6)),
            track(TrackMatch::Absent, matched(1, -6)),
        ];
        // -103 twice; then 6 and -6 once each, as near as each other, and
        // 30 further: the first of the nearest (by the sort's stability).
        let tried = shifts(&tracks);
        assert_eq!(tried.len(), 2);
        assert_eq!(tried[0], -103);
        assert_eq!(tried[1].abs(), 6);
        assert!(shifts(&[track(matched(1, 0), TrackMatch::Absent)]).is_empty());
    }

    #[tokio::test]
    async fn a_clean_disc_neither_database_has_rips_secure() {
        let (fixture, _toc, _, ctdb) = disc("verify-secure");
        // AccurateRip 404s; CTDB answers with no entries.
        let answers = Answers::default().with(ctdb, StatusCode::OK, ctdb_answer(&[]));
        let verification = rip_and_verify(&fixture, answers).await;
        assert_eq!(verification.verdict, Verdict::Secure);
        assert_eq!(verification.accuraterip, Lookup::NotFound);
        assert_eq!(verification.ctdb, Lookup::NotFound);
        assert!(
            statuses(&verification)
                .iter()
                .all(|status| *status == (&TrackMatch::Absent, &TrackMatch::Absent, true))
        );
    }

    #[tokio::test]
    async fn recoverable_errors_and_partial_answers_still_rip_secure() {
        let (mut fixture, toc, accuraterip, _) = disc("verify-partial");
        // Errors that rereading gets past.
        fixture.disc.errors = vec![ErrorRule {
            start: 100,
            count: 4,
            times: Some(2),
            kind: ErrorKind::Unreadable,
        }];
        // AccurateRip's submissions only covered tracks 1 and 2.
        let published = published(&fixture, &toc, 0);
        let mut v1: Vec<(u8, u32)> = published.iter().map(|track| (5, track.0)).collect();
        for track in &mut v1[2..] {
            *track = (0, 0);
        }
        let answers =
            Answers::default().with(accuraterip, StatusCode::OK, accuraterip_answer(&toc, &[v1]));
        let verification = rip_and_verify(&fixture, answers).await;
        assert_eq!(verification.verdict, Verdict::Secure);
        let absent = TrackMatch::Absent;
        assert_eq!(
            statuses(&verification),
            [
                (&matched(5, 0), &absent, true),
                (&matched(5, 0), &absent, true),
                (&absent, &absent, true),
                (&absent, &absent, true),
                (&absent, &absent, true),
            ]
        );
    }

    #[tokio::test]
    async fn unrecoverable_errors_rip_suspect() {
        let (mut fixture, _toc, _, _) = disc("verify-errors");
        // Sector 150 is in track 3 (sectors 115 to 185), and never reads.
        fixture.disc.errors = vec![ErrorRule {
            start: 150,
            count: 1,
            times: None,
            kind: ErrorKind::Unreadable,
        }];
        let verification = rip_and_verify(&fixture, Answers::default()).await;
        assert_eq!(verification.verdict, Verdict::Suspect);
        let clean: Vec<bool> = verification
            .tracks
            .iter()
            .map(|track| track.clean)
            .collect();
        assert_eq!(clean, [true, true, false, true, true]);
    }

    #[tokio::test]
    async fn unrecoverable_errors_the_databases_confirm_rip_accurate() {
        let (mut fixture, toc, accuraterip, _) = disc("verify-confirmed");
        // The bad sector is in track 1's first five sectors, which
        // AccurateRip leaves out.
        fixture.disc.errors = vec![ErrorRule {
            start: 12,
            count: 1,
            times: None,
            kind: ErrorKind::Unreadable,
        }];
        let published = published(&fixture, &toc, 0);
        let v1: Vec<(u8, u32)> = published.iter().map(|track| (2, track.0)).collect();
        let answers =
            Answers::default().with(accuraterip, StatusCode::OK, accuraterip_answer(&toc, &[v1]));
        let verification = rip_and_verify(&fixture, answers).await;
        assert!(!verification.tracks[0].clean);
        assert_eq!(verification.tracks[0].accuraterip, matched(2, 0));
        assert_eq!(verification.verdict, Verdict::Accurate);
    }

    #[tokio::test]
    async fn a_mismatch_against_a_database_rips_suspect() {
        let (fixture, toc, accuraterip, ctdb) = disc("verify-mismatch");
        let published = published(&fixture, &toc, 0);
        // AccurateRip has track 4 different; CTDB has every track, but
        // track 4 different as well. The rip itself is clean.
        let mut v1: Vec<(u8, u32)> = published.iter().map(|track| (8, track.0)).collect();
        v1[3].1 ^= 1;
        let mut crcs: Vec<u32> = published.iter().map(|track| track.2).collect();
        crcs[3] ^= 1;
        let answers = Answers::default()
            .with(accuraterip, StatusCode::OK, accuraterip_answer(&toc, &[v1]))
            .with(ctdb, StatusCode::OK, ctdb_answer(&[(3, crcs)]));
        let verification = rip_and_verify(&fixture, answers).await;
        assert_eq!(verification.verdict, Verdict::Suspect);
        let fourth = &verification.tracks[3];
        assert!(fourth.clean);
        assert_eq!(fourth.accuraterip, TrackMatch::Mismatched);
        assert_eq!(fourth.ctdb, TrackMatch::Mismatched);
        assert_eq!(verification.tracks[2].accuraterip, matched(8, 0));
    }

    #[tokio::test]
    async fn a_failed_lookup_rips_suspect_unless_the_other_database_confirms_it_all() {
        let (fixture, toc, accuraterip, ctdb) = disc("verify-failed");
        // AccurateRip is down, and CTDB doesn't have the disc: a clean rip
        // might still contradict AccurateRip, so it waits for the User.
        let answers = Answers::default()
            .with(accuraterip.clone(), StatusCode::BAD_GATEWAY, "")
            .with(ctdb.clone(), StatusCode::OK, ctdb_answer(&[]));
        let verification = rip_and_verify(&fixture, answers).await;
        assert_eq!(verification.verdict, Verdict::Suspect);
        assert_eq!(
            verification.accuraterip,
            Lookup::Failed {
                message: "AccurateRip answered 502 Bad Gateway".to_owned()
            }
        );
        assert_eq!(verification.ctdb, Lookup::NotFound);
        assert!(verification.tracks.iter().all(|track| track.clean));

        // CTDB has every track: AccurateRip being down doesn't matter.
        let crcs = published(&fixture, &toc, 0)
            .iter()
            .map(|track| track.2)
            .collect();
        let answers = Answers::default()
            .with(accuraterip, StatusCode::BAD_GATEWAY, "")
            .with(ctdb, StatusCode::OK, ctdb_answer(&[(12, crcs)]));
        let verification = rip_and_verify(&fixture, answers).await;
        assert_eq!(verification.verdict, Verdict::Accurate);
    }

    #[test]
    fn the_strongest_nearest_shift_wins() {
        let known = BTreeMap::from([(1, 2), (2, 5), (3, 5)]);
        // The most rips, however far.
        let shifted = vec![(-40, 3), (-2, 1), (0, 9), (39, 1)];
        assert_eq!(best(&known, shifted), Some((-40, 5)));
        // The nearest of as many.
        let shifted = vec![(-40, 3), (-12, 2), (0, 9), (10, 2), (39, 2)];
        assert_eq!(best(&known, shifted), Some((10, 5)));
        assert_eq!(best(&known, vec![(0, 9)]), None);
    }

    /// Two outputs at once, as a Rip session has the checksums and the FLAC
    /// encoder.
    #[test]
    fn a_rip_feeds_two_outputs() {
        #[derive(Default)]
        struct Count(usize);
        impl TrackOutput for Count {
            fn track(&mut self, _: &RippedTrack) -> anyhow::Result<()> {
                self.0 += 1;
                Ok(())
            }
        }
        let fixture = Fixture::new("verify-pair", 0, &[20, 20]);
        let toc = fixture.reader().toc().unwrap();
        let plan = RipPlan {
            toc: toc.clone(),
            read_offset: 0,
            tracks: Vec::new(),
            options: RipOptions::default(),
        };
        let mut both = (Checksummer::new(&toc), Count::default());
        rip(
            &mut fixture.reader(),
            &plan,
            &mut both,
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(both.1.0, 2);
        assert_eq!(both.0.finish().tracks().len(), 2);
    }
}
