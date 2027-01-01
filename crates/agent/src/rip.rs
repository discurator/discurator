//! The rip pipeline: reading a disc's tracks through a [`DiscReader`] into
//! offset-corrected, verified PCM, one track at a time.
//!
//! **Test and copy.** Each track is read twice, a test pass and then a copy
//! pass, in chunks of [`RipOptions::chunk_sectors`]. A chunk is good when
//! both reads came back clean (no problems reported, no C2 errors) and
//! agree (the same CRC32). A chunk that isn't is read again, up to
//! [`RipOptions::max_rereads`] times, until a clean read agrees with an
//! earlier clean one. A chunk that never does is kept as best it can be (the
//! reading most clean reads agreed on, else the one with the fewest
//! problems) and its bad samples are reported with the track
//! ([`Unrecoverable`]), by position. Two whole passes, rather than reading
//! each chunk twice in a row, keep the drive's cache from answering the
//! second read.
//!
//! **Streams.** A pass reads its track as one stream
//! ([`DiscReader::read_stream`]), in order, and cuts the chunks out of it as
//! they arrive, so the reader starts once a pass and not once a chunk:
//! starting a read costs a seek, and starting for every chunk made a real
//! drive read many times slower (#321). Each pass is a stream of its
//! own, so the copy pass is still a read of its own. A reread reads just
//! its chunk ([`DiscReader::read`]). [`Progress`] comes at the start of
//! each pass and as each of its chunks is read.
//!
//! **Speed.** Before each pass the pipeline asks the drive for
//! [`RipOptions::speed`], and measures how fast the pass reads where the
//! disc is clean. A pass that reads slowly for the drive stops at the next
//! chunk, asks again and reads on from there ([`speed`]). Each pass's
//! requests and rates are in its track's report ([`TrackReport::passes`]).
//!
//! **Offsets.** A Drive with read offset `+n` has at each position the
//! sample `n` before it, so the rip of sample `s` reads the drive at
//! `s + n`. What that puts before sector 0 or past the end of the audio
//! (into the lead-in or lead-out, which most drives can't read) is silence,
//! as AccurateRip expects, unless the reader overreads there
//! ([`Capabilities::overread`](crate::disc::Capabilities::overread), #821):
//! then it is read like the rest, in both passes. AccurateRip and CTDB
//! leave those samples out, so it changes the audio, never the Verdict.
//!
//! **Hidden track one.** Audio before track 1 ([`Toc::htoa`]) is ripped as
//! track [`HTOA`], 0, first, when the plan rips every track or names it. A
//! Rip of every track leaves it out when it is digital silence (and read
//! cleanly), as most are: a few sectors of gap, not a hidden track.
//! Neither database has checksums for it, so it has none.
//!
//! **Hooks.** Each track goes to a [`TrackOutput`] as it is done, with its
//! audio and its [`TrackReport`]: the AccurateRip and CTDB checksums
//! (`checksums::Checksummer`) and the FLAC encoder (#51) go there, as a
//! pair. The Rip's Verdict comes from the checksums and the tracks'
//! problems (`verify`).
//!
//! **Threads.** [`rip`] blocks; [`spawn`] runs it on a blocking thread,
//! with progress in a `watch` channel and a [`Cancel`] to stop it, and gives
//! the reader and the output back when it ends. That is the seam the Rip
//! session (#53) uses.

pub mod speed;

use std::{
    ops::Range,
    time::{Duration, Instant},
};

use tokio::{sync::watch, task::JoinHandle};

use crate::disc::{
    C2_BYTES, Cancel, DiscReader, Problem, ProblemKind, ReadError, ReadRequest, SAMPLE_BYTES,
    SECTOR_BYTES, SECTOR_SAMPLES, Sectors, Speed, Toc,
};

use self::speed::{Meter, PassSpeed, SlowPass, SpeedEvent, Then};

/// The number a hidden track one (audio before track 1) is ripped as.
pub const HTOA: u8 = 0;

/// The sectors of track `number`, or of the hidden track one for [`HTOA`].
fn sectors_of(toc: &Toc, number: u8) -> Option<Range<u32>> {
    if number == HTOA {
        toc.htoa()
    } else {
        toc.track_sectors(number)
    }
}

/// What to rip, and how.
#[derive(Debug, Clone)]
pub struct RipPlan {
    pub toc: Toc,
    /// The Drive's read offset in samples (the server's `Drive.offset`).
    pub read_offset: i32,
    /// The audio tracks to rip, in order, with [`HTOA`] for a hidden track
    /// one; when empty, every one, and a hidden track one unless it is
    /// silence.
    pub tracks: Vec<u8>,
    pub options: RipOptions,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RipOptions {
    /// Sectors compared at a time: the smallest stretch a bad read costs
    /// rereading.
    pub chunk_sectors: u32,
    /// How often to read a chunk again, after the test and copy passes,
    /// before giving up on it.
    pub max_rereads: u32,
    /// The read speed to ask the drive for before every pass.
    pub speed: Speed,
    /// How a pass that reads slowly is noticed and asked again.
    pub slow: SlowPass,
}

impl Default for RipOptions {
    fn default() -> Self {
        Self {
            chunk_sectors: 32,
            max_rereads: 20,
            speed: Speed::default(),
            slow: SlowPass::default(),
        }
    }
}

/// How far a Rip is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub track: u8,
    pub pass: Pass,
    /// Sectors of this pass done, and in all, updated as each chunk is read.
    /// A reread pass covers only the chunks being read again.
    pub done: u32,
    pub total: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    Test,
    Copy,
    Reread,
}

/// How a track's rip went.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackReport {
    pub number: u8,
    pub sectors: Range<u32>,
    /// CRC32 of the track as the test pass read it, and of the audio kept,
    /// as rip logs have them. They differ when rereading fixed something.
    pub test_crc: u32,
    pub copy_crc: u32,
    /// Chunks read again, and the rereads that took.
    pub reread_chunks: u32,
    pub rereads: u32,
    /// How long the rereads took, emptying the drive's cache before each
    /// included: unlike a pass's time, which is the reader's own.
    pub reread_took: Duration,
    /// What couldn't be read right, in order. Empty for a verified track.
    pub problems: Vec<Unrecoverable>,
    /// How fast the test pass and the copy pass read, and what the drive
    /// was asked.
    pub passes: Vec<PassSpeed>,
}

/// Samples of a track that no two clean reads agreed on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unrecoverable {
    /// Positions in the track's audio, from 0 at its start.
    pub samples: Range<u64>,
    pub kind: UnrecoverableKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnrecoverableKind {
    /// The drive never read them.
    Unreadable,
    /// The reader never vouched for them (C2 errors, say).
    Unverified,
    /// They read clean, but differently every time.
    Inconsistent,
}

/// A ripped track: its audio, offset-corrected, as 16-bit little-endian
/// stereo, and how the rip went.
#[derive(Debug, Clone)]
pub struct RippedTrack {
    pub report: TrackReport,
    pub audio: Vec<u8>,
}

impl RippedTrack {
    /// Digital silence, read cleanly.
    fn is_silence(&self) -> bool {
        self.report.problems.is_empty() && self.audio.iter().all(|&byte| byte == 0)
    }
}

/// Where ripped tracks go: checksums, encoding (#51). Called on the
/// rip's thread, in track order, as each track is done.
pub trait TrackOutput: Send {
    fn track(&mut self, track: &RippedTrack) -> anyhow::Result<()>;
}

/// Both outputs, in order: the checksums (`checksums::Checksummer`) and the
/// encoder, say. The second doesn't get a track the first failed on.
impl<A: TrackOutput, B: TrackOutput> TrackOutput for (A, B) {
    fn track(&mut self, track: &RippedTrack) -> anyhow::Result<()> {
        self.0.track(track)?;
        self.1.track(track)
    }
}

/// An output that may not be there: an encoder only when the Rip is
/// staged, say.
impl<T: TrackOutput> TrackOutput for Option<T> {
    fn track(&mut self, track: &RippedTrack) -> anyhow::Result<()> {
        match self {
            Some(output) => output.track(track),
            None => Ok(()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RipError {
    #[error("the Rip was stopped")]
    Cancelled,
    #[error("track {0} isn't an audio track on the disc")]
    NoSuchTrack(u8),
    #[error("reading track {track}: {error}")]
    Read { track: u8, error: ReadError },
    #[error("keeping track {track}: {error:#}")]
    Output { track: u8, error: anyhow::Error },
}

/// Rip `plan`'s tracks from `reader` into `output`, on this thread.
pub fn rip(
    reader: &mut dyn DiscReader,
    plan: &RipPlan,
    output: &mut dyn TrackOutput,
    cancel: &Cancel,
    progress: &mut dyn FnMut(Progress),
) -> Result<Vec<TrackReport>, RipError> {
    let every = plan.tracks.is_empty();
    let tracks: Vec<u8> = if every {
        let htoa = plan.toc.htoa().map(|_| HTOA);
        htoa.into_iter()
            .chain(plan.toc.audio_tracks().map(|track| track.number))
            .collect()
    } else {
        plan.tracks.clone()
    };
    if let Some(&missing) = tracks
        .iter()
        .find(|&&number| sectors_of(&plan.toc, number).is_none())
    {
        return Err(RipError::NoSuchTrack(missing));
    }
    // What the reader reads outside the disc it knows once it is prepared.
    reader.prepare().map_err(|error| match error {
        ReadError::Cancelled => RipError::Cancelled,
        error => RipError::Read {
            track: tracks[0],
            error,
        },
    })?;
    let capabilities = reader.capabilities();
    let c2 = capabilities.c2;
    let audio = plan.toc.audio_sectors();
    let overread = capabilities.overread;
    let readable = i64::from(audio.start) - i64::from(overread.lead_in)
        ..i64::from(audio.end) + i64::from(overread.lead_out);
    if overread != Default::default() {
        tracing::debug!(
            lead_in = overread.lead_in,
            lead_out = overread.lead_out,
            "the drive reads outside the disc: a read offset's samples there are read, not silence"
        );
    }
    let mut chunks = Chunks {
        reader,
        readable,
        offset: i64::from(plan.read_offset),
        c2,
        cancel,
        speed: plan.options.speed,
        slow: plan.options.slow.clone(),
        gave_up: false,
    };
    let mut reports = Vec::with_capacity(tracks.len());
    for number in tracks {
        let ripped =
            rip_track(&mut chunks, plan, number, progress).map_err(|error| match error {
                ReadError::Cancelled => RipError::Cancelled,
                error => RipError::Read {
                    track: number,
                    error,
                },
            })?;
        if every && number == HTOA && ripped.is_silence() {
            tracing::debug!(
                sectors = ripped.report.sectors.len(),
                "the audio before track 1 is silence"
            );
            continue;
        }
        output.track(&ripped).map_err(|error| RipError::Output {
            track: number,
            error,
        })?;
        reports.push(ripped.report);
    }
    Ok(reports)
}

fn rip_track(
    chunks: &mut Chunks<'_>,
    plan: &RipPlan,
    number: u8,
    progress: &mut dyn FnMut(Progress),
) -> Result<RippedTrack, ReadError> {
    let sectors = sectors_of(&plan.toc, number).expect("checked before");
    let track = u64::from(sectors.start) * SECTOR_SAMPLES..u64::from(sectors.end) * SECTOR_SAMPLES;
    let size = u64::from(plan.options.chunk_sectors.max(1)) * SECTOR_SAMPLES;
    let spans: Vec<Range<u64>> = (track.start..track.end)
        .step_by(size as usize)
        .map(|start| start..(start + size).min(track.end))
        .collect();
    let total = sectors.len() as u32;
    // Progress at the start of a pass, and as each chunk of it is read.
    let mut report = |pass, done: u64| {
        progress(Progress {
            track: number,
            pass,
            done: ((done - track.start) / SECTOR_SAMPLES) as u32,
            total,
        });
    };

    let mut test = Vec::with_capacity(spans.len());
    let mut test_crc = crc32fast::Hasher::new();
    report(Pass::Test, track.start);
    let test_speed = chunks.pass(number, Pass::Test, &spans, &mut |index, read| {
        test_crc.update(&read.audio);
        test.push(read.clean().then_some(read.crc));
        report(Pass::Test, spans[index].end);
        Ok(())
    })?;

    let mut audio = Vec::with_capacity((track.end - track.start) as usize * SAMPLE_BYTES);
    let mut pending = Vec::new();
    report(Pass::Copy, track.start);
    let copy_speed = chunks.pass(number, Pass::Copy, &spans, &mut |index, read| {
        audio.extend_from_slice(&read.audio);
        if !(read.clean() && test[index] == Some(read.crc)) {
            pending.push((index, read));
        }
        report(Pass::Copy, spans[index].end);
        Ok(())
    })?;

    let mut problems = Vec::new();
    let mut rereads = 0;
    let reread_chunks = pending.len() as u32;
    let reread_total = pending
        .iter()
        .map(|(index, _)| ((spans[*index].end - spans[*index].start) / SECTOR_SAMPLES) as u32)
        .sum();
    let mut reread_done = 0;
    let rereading = Instant::now();
    for (index, copy) in pending {
        let span = &spans[index];
        progress(Progress {
            track: number,
            pass: Pass::Reread,
            done: reread_done,
            total: reread_total,
        });
        reread_done += ((span.end - span.start) / SECTOR_SAMPLES) as u32;
        // The CRCs of clean reads so far, and every read's audio.
        let mut clean: Vec<u32> = test[index].into_iter().collect();
        clean.extend(copy.clean().then_some(copy.crc));
        let mut reads = vec![copy];
        let mut agreed = None;
        for _ in 0..plan.options.max_rereads {
            let read = chunks.read(span)?;
            rereads += 1;
            if read.clean() {
                if clean.contains(&read.crc) {
                    agreed = Some(read);
                    break;
                }
                clean.push(read.crc);
            }
            reads.push(read);
        }
        let kept = match agreed {
            Some(read) => read,
            None => {
                let (kept, bad) = settle(reads, span.start);
                problems.extend(bad.into_iter().map(|(samples, kind)| Unrecoverable {
                    samples: samples.start - track.start..samples.end - track.start,
                    kind,
                }));
                kept
            }
        };
        let at = (span.start - track.start) as usize * SAMPLE_BYTES;
        audio[at..at + kept.audio.len()].copy_from_slice(&kept.audio);
    }
    let reread_took = rereading.elapsed();
    problems.sort_by_key(|problem| (problem.samples.start, problem.kind));
    // Bad stretches running across chunks are one.
    problems.dedup_by(|next, previous| {
        let joins = next.kind == previous.kind && next.samples.start <= previous.samples.end;
        if joins {
            previous.samples.end = previous.samples.end.max(next.samples.end);
        }
        joins
    });

    Ok(RippedTrack {
        report: TrackReport {
            number,
            sectors,
            test_crc: test_crc.finalize(),
            copy_crc: crc32fast::hash(&audio),
            reread_chunks,
            rereads,
            reread_took,
            problems,
            passes: vec![test_speed, copy_speed],
        },
        audio,
    })
}

/// The read to keep of a chunk no two clean reads agreed on, and its bad
/// samples, by position on the disc: what the reader reported for it, and
/// where the other reads differ from it.
fn settle(
    mut reads: Vec<ChunkRead>,
    start: u64,
) -> (ChunkRead, Vec<(Range<u64>, UnrecoverableKind)>) {
    // Most clean reads agreeing (here at most one each, since two would have
    // been taken), then the fewest problem samples; the latest of equals.
    let rank = |read: &ChunkRead| {
        let bad: u64 = read
            .problems
            .iter()
            .map(|(samples, _)| samples.end - samples.start)
            .sum();
        (read.clean(), std::cmp::Reverse(bad))
    };
    let best = (0..reads.len())
        .max_by_key(|&index| rank(&reads[index]))
        .expect("a chunk has been read");
    let kept = reads.swap_remove(best);
    let mut bad: Vec<(Range<u64>, UnrecoverableKind)> = kept
        .problems
        .iter()
        .map(|(samples, kind)| {
            let kind = match kind {
                ProblemKind::Unreadable => UnrecoverableKind::Unreadable,
                ProblemKind::Unverified => UnrecoverableKind::Unverified,
            };
            (samples.clone(), kind)
        })
        .collect();
    // Samples where another read differs, outside what the kept one already
    // reports.
    let reported = |sample: u64| {
        kept.problems
            .iter()
            .any(|(samples, _)| samples.contains(&sample))
    };
    let mut differ: Vec<Range<u64>> = Vec::new();
    let samples = kept.audio.len() / SAMPLE_BYTES;
    for index in 0..samples {
        let bytes = index * SAMPLE_BYTES..(index + 1) * SAMPLE_BYTES;
        let position = start + index as u64;
        if reads
            .iter()
            .any(|read| read.audio[bytes.clone()] != kept.audio[bytes.clone()])
            && !reported(position)
        {
            match differ.last_mut() {
                Some(last) if last.end == position => last.end += 1,
                _ => differ.push(position..position + 1),
            }
        }
    }
    // A clean read nothing confirmed, and nothing to compare it with.
    if differ.is_empty() && kept.clean() {
        differ.push(start..start + samples as u64);
    }
    bad.extend(
        differ
            .into_iter()
            .map(|samples| (samples, UnrecoverableKind::Inconsistent)),
    );
    (kept, bad)
}

/// Reads chunks of corrected samples through a reader, applying the read
/// offset.
struct Chunks<'a> {
    reader: &'a mut dyn DiscReader,
    /// The sectors that can be read as audio: the disc's, and what the
    /// reader overreads outside it (#821).
    readable: Range<i64>,
    offset: i64,
    c2: bool,
    cancel: &'a Cancel,
    /// The speed to ask for before every pass.
    speed: Speed,
    slow: SlowPass,
    /// Asking again didn't make a slow pass faster, so the Rip doesn't ask
    /// again.
    gave_up: bool,
}

/// One read of a chunk.
struct ChunkRead {
    /// The chunk's audio, corrected.
    audio: Vec<u8>,
    crc: u32,
    /// What the reader reported, and C2 errors, by corrected position on the
    /// disc.
    problems: Vec<(Range<u64>, ProblemKind)>,
}

impl ChunkRead {
    fn clean(&self) -> bool {
        self.problems.is_empty()
    }
}

/// The drive's sectors a chunk needs: its corrected samples are the drive's
/// `low..high`, read as `request`.
struct Need {
    low: i64,
    high: i64,
    request: ReadRequest,
}

impl Chunks<'_> {
    /// What reading the corrected samples `span` takes from the drive: its
    /// `span + offset`, but for what is outside what can be read, which is
    /// silence. Nothing when all of it is.
    fn need(&self, span: &Range<u64>) -> Option<Need> {
        let samples = SECTOR_SAMPLES as i64;
        let low = (span.start as i64 + self.offset).max(self.readable.start * samples);
        let high = (span.end as i64 + self.offset).min(self.readable.end * samples);
        if low >= high {
            return None;
        }
        let first = low.div_euclid(samples);
        let end = (high + samples - 1).div_euclid(samples);
        Some(Need {
            low,
            high,
            request: ReadRequest {
                start: first as i32,
                count: (end - first) as u32,
                c2: self.c2,
            },
        })
    }

    /// Read the corrected samples `span` on their own: a reread.
    fn read(&mut self, span: &Range<u64>) -> Result<ChunkRead, ReadError> {
        self.cancel.check()?;
        let Some(need) = self.need(span) else {
            return Ok(silence(span));
        };
        let mut run = Run::new(need.request.start);
        run.push(self.reader.read(&need.request, self.cancel)?)?;
        if run.end() != need.request.sectors().end {
            return Err(ReadError::Drive(format!(
                "the reader returned {} sectors for {} from {}",
                run.end() - run.start,
                need.request.count,
                need.request.start
            )));
        }
        Ok(cut(self.offset, span, &need, &run))
    }

    /// Read the corrected samples `spans`, which follow on from each other,
    /// as one stream of the disc: `pass` over track `track`. `each` gets
    /// each span's read, in order, as soon as the stream has read it.
    ///
    /// It asks the drive for the speed first, and measures the stream. A
    /// slow first stretch stops the stream at the next chunk, asks again,
    /// and starts a new stream there (`speed`).
    fn pass(
        &mut self,
        track: u8,
        pass: Pass,
        spans: &[Range<u64>],
        each: &mut dyn FnMut(usize, ChunkRead) -> Result<(), ReadError>,
    ) -> Result<PassSpeed, ReadError> {
        self.cancel.check()?;
        let mut report = PassSpeed::new(pass);
        let needs: Vec<Option<Need>> = spans.iter().map(|span| self.need(span)).collect();
        // The readable sectors are one run, so the spans that need any are
        // too: silence, then sectors, then silence.
        let mut next = 0;
        while next < spans.len() && needs[next].is_none() {
            each(next, silence(&spans[next]))?;
            next += 1;
        }
        let piece = ((spans[0].end - spans[0].start) / SECTOR_SAMPLES) as u32;
        let offset = self.offset;
        let slow = self.slow.clone();
        let mut asks = vec![self.speed];
        // Whether the drive can be asked at all: an image can't.
        let mut can_ask = false;
        let mut retries = 0;
        while let Some(Some(first)) = needs.get(next) {
            for speed in asks.drain(..) {
                let answer = self.reader.ask_speed(speed);
                can_ask |= answer.is_some();
                report.events.push(SpeedEvent::Asked { speed, answer });
            }
            let end = needs
                .iter()
                .flatten()
                .last()
                .expect("a span needs sectors")
                .request
                .sectors()
                .end;
            let stream = ReadRequest {
                start: first.request.start,
                count: (end - first.request.start) as u32,
                c2: self.c2,
            };
            let mut run = Run::new(stream.start);
            let mut meter = Meter::new(&slow);
            let mut judged = false;
            let mut stop = false;
            let gave_up = self.gave_up;
            let result = self
                .reader
                .read_stream(&stream, piece, self.cancel, &mut |sectors| {
                    let count = (sectors.audio.len() / SECTOR_BYTES) as u32;
                    let clean = sectors.problems.is_empty()
                        && sectors.retries == 0
                        && sectors
                            .c2
                            .as_ref()
                            .is_none_or(|c2| c2.iter().all(|&byte| byte == 0));
                    report.sectors += count;
                    report.took += sectors.took;
                    // The lead-in reads at the speed of the disc's start.
                    let at = sectors.start.max(0) as u32;
                    let rate = meter.read(at, count, sectors.took, clean);
                    run.push(sectors)?;
                    while let Some(Some(need)) = needs.get(next) {
                        if run.end() < need.request.sectors().end {
                            break;
                        }
                        each(next, cut(offset, &spans[next], need, &run))?;
                        next += 1;
                        if let Some(Some(need)) = needs.get(next) {
                            run.drop_before(need.request.start);
                        }
                    }
                    let Some(rate) = rate else {
                        return Ok(());
                    };
                    let limit = slow.limit(rate.start);
                    report.events.push(SpeedEvent::Rate { rate, limit });
                    tracing::debug!(
                        track,
                        ?pass,
                        start = rate.start,
                        sectors = rate.sectors,
                        times = format!("{:.1}", rate.times()),
                        limit = limit.map(|limit| limit.to_string()),
                        "a stretch of clean reading"
                    );
                    if judged || limit.is_none_or(|limit| rate.times() >= limit.times()) {
                        judged = true;
                        return Ok(());
                    }
                    judged = true;
                    // Nothing left to read is nothing to ask again for.
                    let left = needs.get(next).is_some_and(Option::is_some);
                    let then = if !left {
                        Then::Ended
                    } else if !can_ask {
                        Then::CantAsk
                    } else if gave_up {
                        Then::GaveUpEarlier
                    } else if retries < slow.retries {
                        Then::AskAgain
                    } else {
                        Then::CarryOn
                    };
                    report.events.push(SpeedEvent::Slow(then));
                    let message = match then {
                        Then::AskAgain => "the pass reads slowly: asking for the speed again",
                        Then::CarryOn => {
                            "the pass still reads slowly: carrying on, and not asking again"
                        }
                        Then::GaveUpEarlier | Then::CantAsk | Then::Ended => {
                            "the pass reads slowly"
                        }
                    };
                    tracing::info!(
                        track,
                        ?pass,
                        start = rate.start,
                        times = format!("{:.1}", rate.times()),
                        limit = limit.map(|limit| limit.to_string()),
                        "{message}"
                    );
                    if then == Then::AskAgain {
                        stop = true;
                        return Err(ReadError::Drive(
                            "stopped to ask for the speed again".into(),
                        ));
                    }
                    Ok(())
                });
            if report.events.contains(&SpeedEvent::Slow(Then::CarryOn)) {
                self.gave_up = true;
            }
            match result {
                Err(_) if stop => {
                    retries += 1;
                    asks = vec![speed::reset(self.speed), self.speed];
                }
                Err(error) => return Err(error),
                Ok(()) => break,
            }
        }
        while next < spans.len() {
            if needs[next].is_some() {
                return Err(ReadError::Drive(format!(
                    "the reader's stream ended before the chunk at sample {}",
                    spans[next].start
                )));
            }
            each(next, silence(&spans[next]))?;
            next += 1;
        }
        Ok(report)
    }
}

/// A chunk that is all outside what can be read.
fn silence(span: &Range<u64>) -> ChunkRead {
    let audio = vec![0; (span.end - span.start) as usize * SAMPLE_BYTES];
    ChunkRead {
        crc: crc32fast::hash(&audio),
        audio,
        problems: Vec::new(),
    }
}

/// The corrected samples `span`, read with the read offset `offset`, from
/// `run`, which holds the sectors they `need`.
fn cut(offset: i64, span: &Range<u64>, need: &Need, run: &Run) -> ChunkRead {
    let Need { low, high, .. } = *need;
    let mut audio = vec![0; (span.end - span.start) as usize * SAMPLE_BYTES];
    let base = i64::from(run.start) * SECTOR_SAMPLES as i64;
    let byte = |sample: i64| (sample - base) as usize * SAMPLE_BYTES;
    let into = (low - (span.start as i64 + offset)) as usize * SAMPLE_BYTES;
    audio[into..into + byte(high) - byte(low)].copy_from_slice(&run.audio[byte(low)..byte(high)]);
    let corrected = |sample: i64| (sample - offset) as u64;
    let mut problems = Vec::new();
    for problem in &run.problems {
        let from = (problem.samples.start as i64).max(low);
        let to = (problem.samples.end as i64).min(high);
        if from < to {
            problems.push((corrected(from)..corrected(to), problem.kind));
        }
    }
    if let Some(c2) = &run.c2 {
        let mut flagged: Option<Range<i64>> = None;
        for sample in low..high {
            // A sample's four bytes are half of one pointer byte.
            let at = byte(sample);
            let mask = if at % 8 == 0 { 0xF0 } else { 0x0F };
            if c2[at / 8] & mask == 0 {
                continue;
            }
            match &mut flagged {
                Some(run) if run.end == sample => run.end += 1,
                _ => {
                    if let Some(run) = flagged.take() {
                        problems.push((
                            corrected(run.start)..corrected(run.end),
                            ProblemKind::Unverified,
                        ));
                    }
                    flagged = Some(sample..sample + 1);
                }
            }
        }
        if let Some(run) = flagged {
            problems.push((
                corrected(run.start)..corrected(run.end),
                ProblemKind::Unverified,
            ));
        }
    }
    problems.sort_by_key(|(samples, kind)| (samples.start, *kind));
    ChunkRead {
        crc: crc32fast::hash(&audio),
        audio,
        problems,
    }
}

/// Sectors a reader returned, one after another, kept while the chunks cut
/// from them still need them.
struct Run {
    start: i32,
    audio: Vec<u8>,
    c2: Option<Vec<u8>>,
    problems: Vec<Problem>,
}

impl Run {
    fn new(start: i32) -> Self {
        Self {
            start,
            audio: Vec::new(),
            c2: None,
            problems: Vec::new(),
        }
    }

    /// The sector after the last one in it.
    fn end(&self) -> i32 {
        self.start + (self.audio.len() / SECTOR_BYTES) as i32
    }

    /// Add the next sectors the reader returned.
    fn push(&mut self, sectors: Sectors) -> Result<(), ReadError> {
        if sectors.start != self.end() || !sectors.audio.len().is_multiple_of(SECTOR_BYTES) {
            return Err(ReadError::Drive(format!(
                "the reader returned {} bytes from sector {} where sector {} was next",
                sectors.audio.len(),
                sectors.start,
                self.end()
            )));
        }
        let count = sectors.audio.len() / SECTOR_BYTES;
        if let Some(c2) = &sectors.c2
            && c2.len() != count * C2_BYTES
        {
            return Err(ReadError::Drive(format!(
                "the reader returned {} bytes of C2 pointers for {count} sectors",
                c2.len()
            )));
        }
        let first = self.audio.is_empty();
        self.c2 = match (self.c2.take(), sectors.c2) {
            (Some(mut kept), Some(c2)) => {
                kept.extend_from_slice(&c2);
                Some(kept)
            }
            (None, Some(c2)) if first => Some(c2),
            (None, None) => None,
            _ => {
                return Err(ReadError::Drive(
                    "the reader returned C2 pointers for only some sectors".to_owned(),
                ));
            }
        };
        self.audio.extend_from_slice(&sectors.audio);
        self.problems.extend(sectors.problems);
        Ok(())
    }

    /// Forget the sectors before `start`, which no chunk still needs.
    fn drop_before(&mut self, start: i32) {
        let drop = (start - self.start).clamp(0, self.end() - self.start) as u32;
        if drop == 0 {
            return;
        }
        self.audio.drain(..drop as usize * SECTOR_BYTES);
        if let Some(c2) = &mut self.c2 {
            c2.drain(..drop as usize * C2_BYTES);
        }
        self.start += drop as i32;
        let from = u64::try_from(self.start).unwrap_or(0) * SECTOR_SAMPLES;
        self.problems.retain(|problem| problem.samples.end > from);
    }
}

/// A Rip running on a blocking thread.
pub struct RipHandle<O> {
    progress: watch::Receiver<Option<Progress>>,
    cancel: Cancel,
    task: JoinHandle<Finished<O>>,
}

/// A Rip that ended, with the reader and output it had.
pub struct Finished<O> {
    pub reader: Box<dyn DiscReader>,
    pub output: O,
    pub result: Result<Vec<TrackReport>, RipError>,
}

/// Start ripping `plan` from `reader` into `output` on a blocking thread.
pub fn spawn<O: TrackOutput + 'static>(
    mut reader: Box<dyn DiscReader>,
    plan: RipPlan,
    mut output: O,
) -> RipHandle<O> {
    let (sender, progress) = watch::channel(None);
    let cancel = Cancel::default();
    let task = tokio::task::spawn_blocking({
        let cancel = cancel.clone();
        move || {
            let result = rip(
                reader.as_mut(),
                &plan,
                &mut output,
                &cancel,
                &mut |progress| {
                    sender.send_replace(Some(progress));
                },
            );
            Finished {
                reader,
                output,
                result,
            }
        }
    });
    RipHandle {
        progress,
        cancel,
        task,
    }
}

impl<O> RipHandle<O> {
    /// The latest progress, which changes as the Rip goes.
    pub fn progress(&self) -> watch::Receiver<Option<Progress>> {
        self.progress.clone()
    }

    /// Stop the Rip at its next read. It ends with [`RipError::Cancelled`].
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// What [`cancel`](Self::cancel)s it, for whoever doesn't hold the
    /// handle.
    pub fn canceller(&self) -> Cancel {
        self.cancel.clone()
    }

    /// Wait for the Rip to end.
    pub async fn finish(self) -> Finished<O> {
        self.task
            .await
            .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use discurator_protocol::{RipPass, UsualRate};

    use crate::disc::{
        Capabilities, Codes, Sectors,
        fake::{ErrorKind, ErrorRule, FakeSpeed, JitterRule, tests::Fixture},
    };

    /// Keeps every track.
    #[derive(Default)]
    struct Keep(Vec<RippedTrack>);

    impl TrackOutput for Keep {
        fn track(&mut self, track: &RippedTrack) -> anyhow::Result<()> {
            self.0.push(track.clone());
            Ok(())
        }
    }

    fn plan(fixture: &Fixture, read_offset: i32, chunk_sectors: u32, max_rereads: u32) -> RipPlan {
        let toc = fixture.reader().toc().unwrap();
        RipPlan {
            toc,
            read_offset,
            tracks: Vec::new(),
            options: RipOptions {
                chunk_sectors,
                max_rereads,
                ..RipOptions::default()
            },
        }
    }

    fn rip_all(fixture: &Fixture, plan: &RipPlan) -> Result<Vec<RippedTrack>, RipError> {
        let mut keep = Keep::default();
        rip(
            &mut fixture.reader(),
            plan,
            &mut keep,
            &Cancel::default(),
            &mut |_| {},
        )?;
        Ok(keep.0)
    }

    /// What a perfect rip of track `number` is: the WAV, with silence where
    /// the offset reaches off the disc.
    fn expected(fixture: &Fixture, plan: &RipPlan, number: u8) -> Vec<u8> {
        let sectors = sectors_of(&plan.toc, number).unwrap();
        let readable = plan.toc.audio_sectors();
        let readable = i64::from(readable.start) * 588..i64::from(readable.end) * 588;
        (u64::from(sectors.start) * 588..u64::from(sectors.end) * 588)
            .flat_map(|sample| {
                if readable.contains(&(sample as i64 + i64::from(plan.read_offset))) {
                    fixture.source(sample..sample + 1).to_vec()
                } else {
                    vec![0; 4]
                }
            })
            .collect()
    }

    #[test]
    fn a_clean_disc_rips_exactly_whatever_the_read_offset() {
        for (htoa, offset) in [
            (0, 0),
            (0, 6),
            (0, -6),
            (0, 700),
            (0, -1300),
            (20, -1300),
            (20, 6),
        ] {
            let mut fixture = Fixture::new("rip-clean", htoa, &[40, 75, 33]);
            fixture.disc.read_offset = offset;
            let plan = plan(&fixture, offset, 8, 4);
            let tracks = rip_all(&fixture, &plan).unwrap();
            // The hidden track one is noise, so it is ripped.
            let first = if htoa > 0 { HTOA } else { 1 };
            let numbers: Vec<u8> = tracks.iter().map(|track| track.report.number).collect();
            assert_eq!(numbers, (first..=3).collect::<Vec<_>>());
            for (track, number) in tracks.iter().zip(first..) {
                let expected = expected(&fixture, &plan, number);
                assert!(track.audio == expected, "track {number}, offset {offset}");
                let report = &track.report;
                assert_eq!(report.number, number);
                assert_eq!(report.problems, [], "offset {offset}");
                assert_eq!(report.rereads, 0);
                assert_eq!(report.copy_crc, crc32fast::hash(&expected));
                assert_eq!(report.test_crc, report.copy_crc);
            }
            // Only the edges of the disc are silenced.
            let silenced = offset.unsigned_abs() as usize * 4;
            let disc: Vec<u8> = tracks
                .iter()
                .flat_map(|track| track.audio.clone())
                .collect();
            let wav = &fixture.pcm;
            if offset > 0 {
                assert_eq!(disc[..disc.len() - silenced], wav[..wav.len() - silenced]);
            } else {
                assert_eq!(disc[silenced..], wav[silenced..]);
            }
        }
    }

    #[test]
    fn a_silent_hidden_track_one_is_left_out_unless_asked_for() {
        let mut fixture = Fixture::new("rip-htoa", 20, &[40, 33]);
        fixture.silence(0..20);
        let mut plan = plan(&fixture, 0, 8, 4);
        let numbers = |tracks: Vec<RippedTrack>| -> Vec<u8> {
            tracks.iter().map(|track| track.report.number).collect()
        };
        assert_eq!(numbers(rip_all(&fixture, &plan).unwrap()), [1, 2]);
        plan.tracks = vec![HTOA, 2];
        let tracks = rip_all(&fixture, &plan).unwrap();
        assert_eq!(tracks[0].report.sectors, 0..20);
        assert!(tracks[0].audio == vec![0; 20 * SECTOR_BYTES]);
        assert_eq!(numbers(tracks), [HTOA, 2]);
        // A disc without one has no track 0.
        let fixture = Fixture::new("rip-no-htoa", 0, &[40, 33]);
        let mut plan = self::plan(&fixture, 0, 8, 4);
        plan.tracks = vec![HTOA];
        assert!(matches!(
            rip_all(&fixture, &plan),
            Err(RipError::NoSuchTrack(HTOA))
        ));
    }

    #[test]
    fn jitter_and_recoverable_errors_rip_exactly() {
        let mut fixture = Fixture::new("rip-recover", 0, &[40, 75, 33]);
        fixture.disc.read_offset = 6;
        fixture.disc.errors = vec![
            // Fails the test and the copy pass, in track 1.
            ErrorRule {
                start: 10,
                count: 3,
                times: Some(2),
                kind: ErrorKind::Unreadable,
            },
            // Garbage with C2 errors, across a chunk boundary in track 2.
            ErrorRule {
                start: 63,
                count: 2,
                times: Some(3),
                kind: ErrorKind::C2,
            },
        ];
        fixture.disc.jitter = vec![
            // The test pass is shifted, across tracks 2 and 3.
            JitterRule {
                start: 112,
                count: 6,
                shift: 5,
                times: 1,
            },
            // And in track 1, the other way.
            JitterRule {
                start: 30,
                count: 1,
                shift: -2,
                times: 1,
            },
        ];
        let plan = plan(&fixture, 6, 8, 20);
        let tracks = rip_all(&fixture, &plan).unwrap();
        for (track, number) in tracks.iter().zip(1..) {
            assert!(
                track.audio == expected(&fixture, &plan, number),
                "track {number}"
            );
            assert_eq!(track.report.problems, [], "track {number}");
            assert!(track.report.rereads > 0, "track {number}");
        }
        // Jitter only spoiled the test pass.
        let third = &tracks[2].report;
        assert_ne!(third.test_crc, third.copy_crc);
    }

    #[test]
    fn unrecoverable_errors_are_reported_per_track_where_they_are() {
        let mut fixture = Fixture::new("rip-unrecoverable", 0, &[40, 75, 33]);
        fixture.disc.read_offset = 6;
        let always = |start, count, kind| ErrorRule {
            start,
            count,
            times: None,
            kind,
        };
        fixture.disc.errors = vec![
            always(12, 3, ErrorKind::Unreadable),
            // Across tracks 1 and 2, which start at sector 40.
            always(38, 4, ErrorKind::Unreadable),
            always(60, 1, ErrorKind::C2),
        ];
        let plan = plan(&fixture, 6, 8, 3);
        let tracks = rip_all(&fixture, &plan).unwrap();
        let problem = |samples: Range<u64>, kind| Unrecoverable { samples, kind };
        // A drive sector `s` is corrected samples 588s - 6 to 588(s + 1) - 6.
        assert_eq!(
            tracks[0].report.problems,
            [
                problem(12 * 588 - 6..15 * 588 - 6, UnrecoverableKind::Unreadable),
                problem(38 * 588 - 6..40 * 588, UnrecoverableKind::Unreadable),
            ]
        );
        let second = 40 * 588;
        assert_eq!(
            tracks[1].report.problems,
            [
                problem(0..42 * 588 - 6 - second, UnrecoverableKind::Unreadable),
                problem(
                    60 * 588 - 6 - second..61 * 588 - 6 - second,
                    UnrecoverableKind::Unverified
                ),
            ]
        );
        assert_eq!(tracks[2].report.problems, []);
        // Everything else is still exact.
        for (track, number) in tracks.iter().zip(1..) {
            let expected = expected(&fixture, &plan, number);
            for index in 0..track.audio.len() / 4 {
                let bad = track
                    .report
                    .problems
                    .iter()
                    .any(|problem| problem.samples.contains(&(index as u64)));
                let bytes = index * 4..index * 4 + 4;
                assert!(
                    bad || track.audio[bytes.clone()] == expected[bytes],
                    "track {number}, sample {index}"
                );
            }
        }
    }

    /// Rip every track of the fixture's disc with the native reader, over
    /// the simulated drive of `profile`.
    fn rip_native(
        fixture: &Fixture,
        plan: &RipPlan,
        profile: discurator_drive::sim::Profile,
    ) -> Result<Vec<RippedTrack>, RipError> {
        let (mut reader, _) = crate::disc::native::tests::fixture_reader(fixture, profile);
        let mut keep = Keep::default();
        rip(
            &mut reader,
            plan,
            &mut keep,
            &Cancel::default(),
            &mut |_| {},
        )?;
        Ok(keep.0)
    }

    #[test]
    fn the_native_reader_rips_a_clean_disc_exactly_whatever_the_read_offset() {
        for (htoa, offset) in [(0, 0), (0, 6), (0, -6), (0, 700), (0, -1300), (20, 6)] {
            let mut fixture = Fixture::new("rip-native-clean", htoa, &[40, 75, 33]);
            fixture.disc.read_offset = offset;
            let plan = plan(&fixture, offset, 8, 4);
            let tracks =
                rip_native(&fixture, &plan, discurator_drive::sim::Profile::good()).unwrap();
            let first = if htoa > 0 { HTOA } else { 1 };
            assert_eq!(tracks.len(), usize::from(4 - first));
            for (track, number) in tracks.iter().zip(first..) {
                let expected = expected(&fixture, &plan, number);
                assert!(track.audio == expected, "track {number}, offset {offset}");
                assert_eq!(track.report.problems, [], "track {number}, offset {offset}");
                assert_eq!(track.report.rereads, 0);
                assert_eq!(track.report.test_crc, track.report.copy_crc);
            }
        }
    }

    #[test]
    fn a_drive_that_overreads_rips_the_edges_from_the_lead_in_and_lead_out() {
        use discurator_drive::sim::{Overread, Profile, SimDisc};
        let sectors = discurator_drive::overread::SECTORS;
        let outside = sectors as usize * SECTOR_BYTES;
        for offset in [-6, 6, -700, 700] {
            let mut fixture = Fixture::new("rip-native-overread", 0, &[40, 75, 33]);
            fixture.disc.read_offset = offset;
            let plan = plan(&fixture, offset, 8, 4);
            let (mut disc, _) = fixture.reader().sim_disc().unwrap();
            disc.lead_in_audio = SimDisc::noise(sectors, 21);
            disc.lead_out_audio = SimDisc::noise(sectors, 22);
            let rip_with = |profile| {
                let (mut reader, _) = crate::disc::native::tests::reader(disc.clone(), profile);
                let mut keep = Keep::default();
                rip(
                    &mut reader,
                    &plan,
                    &mut keep,
                    &Cancel::default(),
                    &mut |_| {},
                )
                .unwrap();
                keep.0
            };
            let overreading = |repeats| Profile {
                overread: Overread {
                    lead_in: sectors,
                    lead_out: sectors,
                    repeats,
                },
                ..Profile::good()
            };
            let whole = |tracks: &[RippedTrack]| -> Vec<u8> {
                tracks
                    .iter()
                    .flat_map(|track| track.audio.clone())
                    .collect()
            };
            let silent = whole(&rip_with(Profile::good()));
            // A drive that only repeats the program area rips as one that
            // refuses.
            assert!(
                whole(&rip_with(overreading(true))) == silent,
                "offset {offset}"
            );
            let tracks = rip_with(overreading(false));
            let read = whole(&tracks);
            // They differ only in the samples the offset puts outside, which
            // are the lead-in's last or the lead-out's first.
            let edge = offset.unsigned_abs() as usize * SAMPLE_BYTES;
            let end = read.len();
            if offset < 0 {
                assert!(read[edge..] == silent[edge..], "offset {offset}");
                assert!(silent[..edge].iter().all(|&byte| byte == 0));
                assert!(
                    read[..edge] == disc.lead_in_audio[outside - edge..],
                    "offset {offset}"
                );
            } else {
                assert!(
                    read[..end - edge] == silent[..end - edge],
                    "offset {offset}"
                );
                assert!(silent[end - edge..].iter().all(|&byte| byte == 0));
                assert!(
                    read[end - edge..] == disc.lead_out_audio[..edge],
                    "offset {offset}"
                );
            }
            // Both passes read them alike.
            for track in &tracks {
                assert_eq!(track.report.problems, [], "offset {offset}");
                assert_eq!(track.report.rereads, 0, "offset {offset}");
                assert_eq!(track.report.test_crc, track.report.copy_crc);
            }
        }
    }

    #[test]
    fn the_native_reader_s_errors_are_reported_where_they_are() {
        let mut fixture = Fixture::new("rip-native-errors", 0, &[40, 75, 33]);
        fixture.disc.read_offset = 6;
        fixture.disc.errors = vec![
            // Fails twice, then reads: recovered by the reader itself.
            ErrorRule {
                start: 20,
                count: 2,
                times: Some(2),
                kind: ErrorKind::Unreadable,
            },
            // Never reads, across tracks 1 and 2.
            ErrorRule {
                start: 38,
                count: 4,
                times: None,
                kind: ErrorKind::Unreadable,
            },
            // Garbage at every read, without C2 (the native reader doesn't
            // ask for it yet): the passes never agree.
            ErrorRule {
                start: 60,
                count: 1,
                times: None,
                kind: ErrorKind::C2,
            },
        ];
        let plan = plan(&fixture, 6, 8, 3);
        // A drive without a cache, and two whose cache must be defeated, or
        // the garbage would agree with itself.
        use discurator_drive::sim::Profile;
        for profile in [Profile::good(), Profile::caching(), Profile::plextor_like()] {
            let model = profile.model.clone();
            let tracks = rip_native(&fixture, &plan, profile).unwrap();
            let problem = |samples: Range<u64>, kind| Unrecoverable { samples, kind };
            assert_eq!(
                tracks[0].report.problems,
                [problem(
                    38 * 588 - 6..40 * 588,
                    UnrecoverableKind::Unreadable
                )]
            );
            let second = 40 * 588;
            let problems = &tracks[1].report.problems;
            assert_eq!(
                problems[0],
                problem(0..42 * 588 - 6 - second, UnrecoverableKind::Unreadable)
            );
            // The garbage sector: Unverified where honest C2 flags it, and
            // Inconsistent where C2 comes a sector late, since its reads
            // never agree; and C2 a sector late flags the next sector too,
            // which costs rereads but not its audio.
            let garbage = 60 * 588 - 6 - second..61 * 588 - 6 - second;
            let (kind, extra) = match model.as_str() {
                "PLEXTOR-LIKE" => (UnrecoverableKind::Inconsistent, 1),
                _ => (UnrecoverableKind::Unverified, 0),
            };
            assert_eq!(problems.len(), 2 + extra, "{model}: {problems:?}");
            assert_eq!(problems[1].kind, kind, "{model}: {problems:?}");
            assert!(
                problems[1].samples.start >= garbage.start
                    && problems[1].samples.end <= garbage.end,
                "{model}: {problems:?}"
            );
            assert_eq!(tracks[2].report.problems, []);
            // Everything else is exact, the recovered sectors included.
            for (track, number) in tracks.iter().zip(1..) {
                let expected = expected(&fixture, &plan, number);
                for index in 0..track.audio.len() / 4 {
                    let bad = track
                        .report
                        .problems
                        .iter()
                        .any(|problem| problem.samples.contains(&(index as u64)));
                    let bytes = index * 4..index * 4 + 4;
                    assert!(
                        bad || track.audio[bytes.clone()] == expected[bytes],
                        "{model}: track {number}, sample {index}"
                    );
                }
            }
        }
    }

    #[test]
    fn audio_sectors_the_drive_refuses_are_unreadable_and_the_rip_goes_on() {
        // As on #952's disc: a drive that won't read a few sectors near the
        // end of the hidden track as CD-DA, and reads the rest.
        use discurator_drive::sim::{Fault, FaultKind, Profile};
        let mut fixture = Fixture::new("rip-native-refused", 20, &[40, 75, 33]);
        fixture.disc.read_offset = 6;
        let plan = plan(&fixture, 6, 8, 3);
        let profile = Profile {
            faults: vec![Fault {
                sectors: 14..17,
                kind: FaultKind::Refused { any_reads: false },
            }],
            ..Profile::good()
        };
        let tracks = rip_native(&fixture, &plan, profile).unwrap();
        let numbers: Vec<u8> = tracks.iter().map(|track| track.report.number).collect();
        assert_eq!(numbers, [HTOA, 1, 2, 3]);
        // A drive sector `s` is corrected samples 588s - 6 to 588(s + 1) - 6.
        assert_eq!(
            tracks[0].report.problems,
            [Unrecoverable {
                samples: 14 * 588 - 6..17 * 588 - 6,
                kind: UnrecoverableKind::Unreadable,
            }]
        );
        for (track, number) in tracks.iter().zip(HTOA..) {
            let expected = expected(&fixture, &plan, number);
            if number == HTOA {
                let refused = (14 * 588 - 6) * 4..(17 * 588 - 6) * 4;
                assert!(track.audio[refused.clone()].iter().all(|&byte| byte == 0));
                assert!(track.audio[..refused.start] == expected[..refused.start]);
                assert!(track.audio[refused.end..] == expected[refused.end..]);
            } else {
                assert_eq!(track.report.problems, [], "track {number}");
                assert!(track.audio == expected, "track {number}");
            }
        }
    }

    #[test]
    fn reads_that_never_agree_are_inconsistent() {
        // Clean reads, but the drive jitters at every one of them.
        let mut fixture = Fixture::new("rip-inconsistent", 0, &[20]);
        fixture.disc.jitter = (1..=6)
            .map(|times| JitterRule {
                start: 4,
                count: 1,
                shift: 1,
                times,
            })
            .collect();
        let plan = plan(&fixture, 0, 8, 3);
        let tracks = rip_all(&fixture, &plan).unwrap();
        let problems = &tracks[0].report.problems;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].kind, UnrecoverableKind::Inconsistent);
        // Within sector 4, where the reads differ.
        assert!(problems[0].samples.start >= 4 * 588 && problems[0].samples.end <= 5 * 588);
    }

    #[test]
    fn a_rip_stops_when_cancelled() {
        let fixture = Fixture::new("rip-cancel", 0, &[40, 40]);
        let plan = plan(&fixture, 0, 8, 3);
        let cancel = Cancel::default();
        let mut seen = Vec::new();
        let result = rip(
            &mut fixture.reader(),
            &plan,
            &mut Keep::default(),
            &cancel,
            &mut |progress| {
                seen.push(progress);
                if progress.pass == Pass::Copy {
                    cancel.cancel();
                }
            },
        );
        assert!(matches!(result, Err(RipError::Cancelled)));
        assert_eq!(seen.last().unwrap().pass, Pass::Copy);
        assert_eq!(seen.first().unwrap().pass, Pass::Test);
        assert!(
            seen.iter()
                .all(|progress| progress.track == 1 && progress.total == 40)
        );
    }

    #[test]
    fn a_track_that_isn_t_there_or_can_t_be_kept_fails_the_rip() {
        let fixture = Fixture::new("rip-fail", 0, &[20]);
        let mut plan = plan(&fixture, 0, 8, 3);
        plan.tracks = vec![1, 2];
        assert!(matches!(
            rip_all(&fixture, &plan),
            Err(RipError::NoSuchTrack(2))
        ));

        struct Full;
        impl TrackOutput for Full {
            fn track(&mut self, _: &RippedTrack) -> anyhow::Result<()> {
                anyhow::bail!("the disk is full")
            }
        }
        plan.tracks = vec![1];
        let error = rip(
            &mut fixture.reader(),
            &plan,
            &mut Full,
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "keeping track 1: the disk is full");
    }

    /// The fake, streaming in pieces of its own size whatever it is asked
    /// for, and counting its streams.
    struct Pieces {
        reader: crate::disc::fake::FakeReader,
        size: u32,
        streams: u32,
    }

    impl DiscReader for Pieces {
        fn capabilities(&self) -> Capabilities {
            self.reader.capabilities()
        }
        fn toc(&mut self) -> Result<Toc, ReadError> {
            self.reader.toc()
        }
        fn codes(&mut self, toc: &Toc) -> Result<Codes, ReadError> {
            self.reader.codes(toc)
        }
        fn read(&mut self, request: &ReadRequest, cancel: &Cancel) -> Result<Sectors, ReadError> {
            self.reader.read(request, cancel)
        }
        fn read_stream(
            &mut self,
            request: &ReadRequest,
            _piece: u32,
            cancel: &Cancel,
            each: &mut dyn FnMut(Sectors) -> Result<(), ReadError>,
        ) -> Result<(), ReadError> {
            self.streams += 1;
            let size = self.size;
            self.reader.read_stream(request, size, cancel, each)
        }
    }

    #[test]
    fn a_pass_is_one_stream_cut_into_chunks_whatever_its_pieces() {
        let mut fixture = Fixture::new("rip-pieces", 10, &[40, 75, 33]);
        fixture.disc.read_offset = 6;
        // Fails the test and the copy pass, and C2 errors across a chunk
        // boundary.
        fixture.disc.errors = vec![
            ErrorRule {
                start: 30,
                count: 3,
                times: Some(2),
                kind: ErrorKind::Unreadable,
            },
            ErrorRule {
                start: 73,
                count: 2,
                times: Some(2),
                kind: ErrorKind::C2,
            },
        ];
        for (offset, size) in [(6, 1), (6, 5), (6, 200), (-1300, 3), (700, 7)] {
            fixture.disc.read_offset = offset;
            let plan = plan(&fixture, offset, 8, 20);
            let mut reader = Pieces {
                reader: fixture.reader(),
                size,
                streams: 0,
            };
            let mut keep = Keep::default();
            let mut seen = Vec::new();
            rip(
                &mut reader,
                &plan,
                &mut keep,
                &Cancel::default(),
                &mut |progress| seen.push(progress),
            )
            .unwrap();
            let numbers: Vec<u8> = keep.0.iter().map(|track| track.report.number).collect();
            assert_eq!(
                numbers,
                [HTOA, 1, 2, 3],
                "offset {offset}, pieces of {size}"
            );
            for track in &keep.0 {
                let number = track.report.number;
                assert!(
                    track.audio == expected(&fixture, &plan, number),
                    "track {number}, offset {offset}, pieces of {size}"
                );
                assert_eq!(track.report.problems, [], "track {number}");
            }
            // A stream a pass: a test and a copy pass over four tracks.
            assert_eq!(reader.streams, 8, "offset {offset}, pieces of {size}");
            // Track 1's test pass reported as each of its five chunks was
            // read.
            let done: Vec<u32> = seen
                .iter()
                .filter(|progress| progress.track == 1 && progress.pass == Pass::Test)
                .map(|progress| progress.done)
                .collect();
            assert_eq!(
                done,
                [0, 8, 16, 24, 32, 40],
                "offset {offset}, pieces of {size}"
            );
        }
    }

    /// The fake, slowed down so a test can catch it mid-rip.
    struct Slow(crate::disc::fake::FakeReader);

    impl DiscReader for Slow {
        fn capabilities(&self) -> Capabilities {
            self.0.capabilities()
        }
        fn toc(&mut self) -> Result<Toc, ReadError> {
            self.0.toc()
        }
        fn codes(&mut self, toc: &Toc) -> Result<Codes, ReadError> {
            self.0.codes(toc)
        }
        fn read(&mut self, request: &ReadRequest, cancel: &Cancel) -> Result<Sectors, ReadError> {
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.0.read(request, cancel)
        }
    }

    #[tokio::test]
    async fn a_spawned_rip_reports_progress_and_hands_everything_back() {
        let fixture = Fixture::new("rip-spawn", 0, &[40, 75]);
        let plan = plan(&fixture, 0, 8, 3);
        let handle = spawn(Box::new(fixture.reader()), plan.clone(), Keep::default());
        let mut progress = handle.progress();
        let finished = handle.finish().await;
        let reports = finished.result.unwrap();
        assert_eq!(reports.len(), 2);
        assert_eq!(finished.output.0.len(), 2);
        assert_eq!(finished.output.0[1].audio, expected(&fixture, &plan, 2));
        let last = (*progress.borrow_and_update()).expect("progress was reported");
        assert_eq!((last.track, last.pass), (2, Pass::Copy));
        // The reader comes back, and still works.
        let mut reader = finished.reader;
        assert_eq!(reader.toc().unwrap(), plan.toc);

        let handle = spawn(Box::new(Slow(fixture.reader())), plan, Keep::default());
        handle.cancel();
        let finished = handle.finish().await;
        assert!(matches!(finished.result, Err(RipError::Cancelled)));
        assert!(finished.output.0.is_empty());
    }

    /// A rip of a 600-sector disc from a fake that reads at 4× (2× while it
    /// ignores the speed requests), judged against a limit of 3×.
    fn rip_at_speed(name: &str, ignores: u32, errors: Vec<ErrorRule>) -> Vec<RippedTrack> {
        rip_judged(name, 4.0, ignores, errors, Vec::new())
    }

    /// The same at `times` (half that while it ignores the requests), judged
    /// against 70% of `usual` where it has a rate, else 3×.
    fn rip_judged(
        name: &str,
        times: f64,
        ignores: u32,
        errors: Vec<ErrorRule>,
        usual: Vec<UsualRate>,
    ) -> Vec<RippedTrack> {
        let mut fixture = Fixture::new(name, 0, &[400, 200]);
        fixture.disc.read_offset = 6;
        fixture.disc.speed = Some(FakeSpeed { times, ignores });
        fixture.disc.errors = errors;
        let mut plan = plan(&fixture, 6, 8, 4);
        plan.options.slow = SlowPass {
            below_percent: Some(70),
            usual,
            below: Some(3.0),
            warmup: Duration::ZERO,
            window: Duration::from_millis(100),
            retries: 2,
        };
        let tracks = rip_all(&fixture, &plan).unwrap();
        // However the passes went, the audio is the disc's.
        for track in &tracks {
            let number = track.report.number;
            assert!(
                track.audio == expected(&fixture, &plan, number),
                "track {number}"
            );
            assert_eq!(track.report.problems, []);
            assert_eq!(track.report.passes.len(), 2);
        }
        tracks
    }

    /// The speeds each pass asked for, and how it ended up after being slow.
    fn asked(pass: &PassSpeed) -> Vec<Speed> {
        pass.events
            .iter()
            .filter_map(|event| match event {
                SpeedEvent::Asked { speed, answer } => {
                    assert!(answer.is_some_and(|answer| answer.accepted));
                    Some(*speed)
                }
                _ => None,
            })
            .collect()
    }

    fn slow(pass: &PassSpeed) -> Vec<Then> {
        pass.events
            .iter()
            .filter_map(|event| match event {
                SpeedEvent::Slow(then) => Some(*then),
                _ => None,
            })
            .collect()
    }

    fn rates(pass: &PassSpeed) -> Vec<f64> {
        pass.events
            .iter()
            .filter_map(|event| match event {
                SpeedEvent::Rate { rate, .. } => Some(rate.times()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn every_pass_asks_for_the_speed_and_a_fast_one_only_once() {
        let tracks = rip_at_speed("speed-fast", 0, Vec::new());
        for pass in tracks.iter().flat_map(|track| &track.report.passes) {
            assert_eq!(asked(pass), [Speed::Maximum], "{pass}");
            assert_eq!(slow(pass), [], "{pass}");
            assert_eq!(pass.retries(), 0);
            // Measured all along, near 4×.
            let rates = rates(pass);
            assert!(!rates.is_empty(), "{pass}");
            assert!(
                rates.iter().all(|&rate| (3.9..4.1).contains(&rate)),
                "{pass}"
            );
            assert!(
                pass.times()
                    .is_some_and(|times| (3.9..4.1).contains(&times))
            );
        }
        let passes: Vec<Pass> = tracks[0]
            .report
            .passes
            .iter()
            .map(|pass| pass.pass)
            .collect();
        assert_eq!(passes, [Pass::Test, Pass::Copy]);
        // The read offset of +6 takes a sector more.
        assert_eq!(tracks[0].report.passes[0].sectors, 401);
    }

    #[test]
    fn a_slow_pass_asks_again_and_reads_on_where_it_stopped() {
        // The first request is ignored: track 1's test pass is slow until it
        // asks again.
        let tracks = rip_at_speed("speed-once", 1, Vec::new());
        let test = &tracks[0].report.passes[0];
        assert_eq!(
            asked(test),
            [Speed::Maximum, Speed::Times(4), Speed::Maximum],
            "{test}"
        );
        assert_eq!(slow(test), [Then::AskAgain], "{test}");
        assert_eq!(test.retries(), 1);
        let rates = rates(test);
        assert!((1.9..2.1).contains(&rates[0]), "{test}");
        assert!(rates[1..].iter().all(|&rate| rate > 3.9), "{test}");
        // Read on, not again: only the piece read past the last chunk
        // whole, and the sector the next chunk shares with it, are read
        // twice.
        assert_eq!(test.sectors, 401 + 8);
        // The rest asked once each and were fast.
        for pass in tracks.iter().flat_map(|track| &track.report.passes).skip(1) {
            assert_eq!(asked(pass), [Speed::Maximum], "{pass}");
            assert_eq!(slow(pass), [], "{pass}");
        }
        let line = test.to_string();
        assert!(line.starts_with("test pass: asked max (taken), 2.0x from 0 (under 3.0x), slow: asking again, asked 4 (taken), asked max (taken), 4.0x from "), "{line}");
        assert!(line.ends_with(", asked again once"), "{line}");
    }

    #[test]
    fn a_pass_at_half_the_drive_s_usual_rate_asks_again_where_the_lower_limit_wouldn_t() {
        // At 8×, and 4× until it is asked again: over the lower limit of 3×.
        let alone = rip_judged("speed-usual-none", 8.0, 1, Vec::new(), Vec::new());
        for pass in alone.iter().flat_map(|track| &track.report.passes) {
            assert_eq!(asked(pass), [Speed::Maximum], "{pass}");
            assert_eq!(slow(pass), [], "{pass}");
        }
        assert!((3.9..4.1).contains(&rates(&alone[0].report.passes[0])[0]));
        // The Drive usually reads 8× there: 4× is under its 70%, 5.6×.
        let usual = vec![UsualRate {
            start: 0,
            end: 22_500,
            times: 8.0,
        }];
        let tracks = rip_judged("speed-usual", 8.0, 1, Vec::new(), usual);
        let test = &tracks[0].report.passes[0];
        assert_eq!(
            asked(test),
            [Speed::Maximum, Speed::Times(4), Speed::Maximum],
            "{test}"
        );
        assert_eq!(slow(test), [Then::AskAgain], "{test}");
        let line = test.to_string();
        assert!(
            line.starts_with(
                "test pass: asked max (taken), 4.0x from 0 (under 5.6x, 70% of the usual 8.0x), \
                 slow: asking again, asked 4 (taken), asked max (taken), 8.0x from "
            ),
            "{line}"
        );
        for pass in tracks.iter().flat_map(|track| &track.report.passes).skip(1) {
            assert_eq!(slow(pass), [], "{pass}");
        }
        // Every stretch goes in the report for the Drive's history, the
        // slow one too, in the order read.
        let reports: Vec<TrackReport> = tracks.iter().map(|track| track.report.clone()).collect();
        let read = speed::read_rates(&reports);
        let measured: Vec<f64> = tracks
            .iter()
            .flat_map(|track| &track.report.passes)
            .flat_map(rates)
            .collect();
        assert_eq!(read.len(), measured.len());
        assert_eq!(read[0].pass, RipPass::Test);
        assert_eq!(read[0].start, 0);
        assert!((3.9..4.1).contains(&read[0].times()), "{:?}", read[0]);
        assert!(read.iter().any(|rate| rate.pass == RipPass::Copy));
        assert!(read.iter().all(|rate| rate.sectors > 0 && rate.took_ms > 0));
    }

    #[test]
    fn without_a_usual_rate_there_a_pass_is_judged_against_the_lower_limit() {
        // The Drive's history is of another part of the disc.
        let usual = vec![UsualRate {
            start: 10_000,
            end: 20_000,
            times: 40.0,
        }];
        let tracks = rip_judged("speed-usual-elsewhere", 4.0, 1, Vec::new(), usual);
        let test = &tracks[0].report.passes[0];
        assert_eq!(slow(test), [Then::AskAgain], "{test}");
        let line = test.to_string();
        assert!(
            line.starts_with("test pass: asked max (taken), 2.0x from 0 (under 3.0x), slow:"),
            "{line}"
        );
        for pass in tracks.iter().flat_map(|track| &track.report.passes).skip(1) {
            assert_eq!(slow(pass), [], "{pass}");
        }
    }

    #[test]
    fn a_pass_that_stays_slow_carries_on_and_the_rip_stops_asking_again() {
        let tracks = rip_at_speed("speed-stays", 100, Vec::new());
        let test = &tracks[0].report.passes[0];
        let again = [Speed::Times(4), Speed::Maximum];
        let expected: Vec<Speed> = [Speed::Maximum]
            .into_iter()
            .chain(again)
            .chain(again)
            .collect();
        assert_eq!(asked(test), expected, "{test}");
        assert_eq!(
            slow(test),
            [Then::AskAgain, Then::AskAgain, Then::CarryOn],
            "{test}"
        );
        assert!(rates(test).iter().all(|&rate| rate < 2.1), "{test}");
        assert_eq!(test.sectors, 401 + 2 * 8);
        assert!(
            test.to_string()
                .contains("still slow: carrying on, and not asking again in this Rip")
        );
        // Every later pass still asks for the speed, and is still slow, but
        // doesn't stop for it.
        for pass in tracks.iter().flat_map(|track| &track.report.passes).skip(1) {
            assert_eq!(asked(pass), [Speed::Maximum], "{pass}");
            assert_eq!(slow(pass), [Then::GaveUpEarlier], "{pass}");
        }
    }

    #[test]
    fn a_pass_slow_from_rereading_doesn_t_ask_again() {
        // As slow as the one that stays slow, and every sector read again:
        // a dirty disc, not a slow drive.
        let rereads = vec![ErrorRule {
            start: 0,
            count: 600,
            times: None,
            kind: ErrorKind::Reread,
        }];
        let tracks = rip_at_speed("speed-rereads", 100, rereads);
        for pass in tracks.iter().flat_map(|track| &track.report.passes) {
            assert_eq!(asked(pass), [Speed::Maximum], "{pass}");
            assert_eq!(slow(pass), [], "{pass}");
            assert_eq!(rates(pass), Vec::<f64>::new(), "{pass}");
            // It did read slowly: 2× with ten reads a sector.
            assert!(pass.times().is_some_and(|times| times < 0.3), "{pass}");
        }
        // Rereads in only part of a pass leave the clean rest to judge.
        let some = vec![ErrorRule {
            start: 0,
            count: 100,
            times: None,
            kind: ErrorKind::Reread,
        }];
        let tracks = rip_at_speed("speed-some-rereads", 1, some);
        let test = &tracks[0].report.passes[0];
        assert_eq!(slow(test), [Then::AskAgain], "{test}");
        let first = test
            .events
            .iter()
            .find_map(|event| match event {
                SpeedEvent::Rate { rate, .. } => Some(rate.start),
                _ => None,
            })
            .unwrap();
        assert!(first >= 100, "{test}");
    }

    #[test]
    fn a_reader_without_a_speed_is_asked_and_never_judged() {
        let fixture = Fixture::new("speed-none", 0, &[100]);
        let tracks = rip_all(&fixture, &plan(&fixture, 0, 8, 4)).unwrap();
        for pass in &tracks[0].report.passes {
            assert_eq!(
                pass.events,
                [SpeedEvent::Asked {
                    speed: Speed::Maximum,
                    answer: None
                }]
            );
            assert_eq!(pass.times(), None);
            assert_eq!(
                pass.to_string(),
                format!(
                    "{} pass: max not asked: no drive, 100 sectors",
                    if pass.pass == Pass::Test {
                        "test"
                    } else {
                        "copy"
                    }
                )
            );
        }
    }
}
