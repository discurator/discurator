//! Noticing a pass that reads slowly for the drive rather than the disc
//! (#349).
//!
//! **Why.** A drive can take a speed request and read at another speed all
//! the same. The ASUS BC-12D2HT, asked for MMC's maximum, read one whole
//! disc in eight at half speed (21:46 rather than 10:41), while its
//! capabilities said 40×. So the pipeline asks for the Drive's speed
//! before every pass, and measures what it gets.
//!
//! **Measuring.** Each read the reader hands on says how long it took
//! (`Sectors::took`). After a warm-up ([`SlowPass::warmup`], for seeking
//! and spinning up), a [`Meter`] adds up clean reads into stretches of
//! [`SlowPass::window`] and gives each one's rate. A read with retries or
//! problems (a reread, a failed read, C2 errors) ends
//! the stretch and isn't counted: a dirty disc is slow because it rereads,
//! and that is no reason to ask the drive anything.
//!
//! **Judging.** The limit where a stretch starts is [`SlowPass::limit`]:
//! [`SlowPass::below_percent`] of the Drive's usual rate there
//! ([`SlowPass::usual`], from the server's history of the Drive's Rips,
//! #350), or where it has none, the fixed [`SlowPass::below`]. That one is
//! the rate at the disc's start, times the [`radius`] where the stretch is:
//! a drive in CAV reads faster further out, about twice as fast at the edge
//! as at the start. The first stretch a stream measures is judged; the
//! rest are only recorded, and every one goes in the Rip's report for the
//! Drive's history ([`read_rates`]). A slow one stops the
//! stream at the next chunk, asks for a different speed and then the
//! Drive's again ([`reset`]) so that the drive picks its speed afresh, and
//! reads on from there, at most [`SlowPass::retries`] times a pass. When
//! that doesn't help, the pass carries on at the speed it gets, and the
//! Rip doesn't ask again for a slow pass: a drive that is just slow costs
//! one pass's retries, not every pass's. A slow Rip is still a correct
//! one.
//!
//! **Telling.** Each pass's [`PassSpeed`] goes in its track's report, and
//! the rip log and `read-disc` print it: what was asked and answered, each
//! stretch's rate and the limit, and what was done about a slow one.

use std::time::Duration;

use discurator_protocol::{ReadRate, RipPass, UsualRate};

use crate::disc::{SECTORS_PER_SECOND, Speed, SpeedAnswer};

use super::{Pass, TrackReport};

/// How a slow pass is noticed and asked again.
#[derive(Debug, Clone, PartialEq)]
pub struct SlowPass {
    /// The share of the Drive's usual rate, in percent, under which a
    /// stretch is slow, where [`SlowPass::usual`] has a rate. `None` doesn't
    /// go by the usual rates.
    pub below_percent: Option<u8>,
    /// The Drive's usual rates, by position, in order: where its history
    /// has enough Rips to go by (the server's `drives::read_rates`).
    pub usual: Vec<UsualRate>,
    /// The slowest a stretch at the start of the disc may read, in times 1×
    /// (75 sectors a second), where the usual rates don't say; further out
    /// the limit grows with the [`radius`]. `None` never finds a stretch
    /// slow there.
    pub below: Option<f64>,
    /// The reading at the start of a stream that isn't measured: the seek,
    /// and the drive spinning up to its speed.
    pub warmup: Duration,
    /// How long a stretch of clean reading is measured for.
    pub window: Duration,
    /// How often a slow pass asks again before it carries on.
    pub retries: u32,
}

impl Default for SlowPass {
    /// 4× at the start of the disc: the BC-12D2HT reads track 1 at 6.6×
    /// when it is fast and at 3.3× when it isn't, and track 8 at 12.9× and
    /// 5.9×, against a limit there of about 8×.
    fn default() -> Self {
        Self {
            below_percent: Some(70),
            usual: Vec::new(),
            below: Some(4.0),
            warmup: Duration::from_secs(2),
            window: Duration::from_secs(6),
            retries: 2,
        }
    }
}

impl SlowPass {
    /// The slowest a stretch from `sector` may read, and why; `None` when
    /// nothing is slow there.
    pub fn limit(&self, sector: u32) -> Option<Limit> {
        let usual = self.below_percent.and_then(|percent| {
            self.usual
                .iter()
                .find(|band| (band.start..band.end).contains(&sector))
                .map(|band| Limit::Usual {
                    percent,
                    usual: band.times,
                })
        });
        usual.or_else(|| {
            self.below.map(|below| Limit::Fixed {
                times: below * radius(sector),
            })
        })
    }
}

/// What makes a pass slow, for the rip log's head: the percent of the
/// usual rate and where the Drive has one, and the lower limit.
impl std::fmt::Display for SlowPass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let below = self
            .below
            .map(|below| format!("under {below:.1}x at the start of the disc"));
        match (self.below_percent, below) {
            (Some(percent), below) if !self.usual.is_empty() => {
                let bands: Vec<String> = self
                    .usual
                    .iter()
                    .map(|band| format!("{}..{} {:.1}x", band.start, band.end, band.times))
                    .collect();
                write!(
                    f,
                    "under {percent}% of the Drive's usual rate ({}), elsewhere {}",
                    bands.join(", "),
                    below.as_deref().unwrap_or("never")
                )
            }
            (Some(_), Some(below)) => write!(f, "{below}: the Drive has no usual rate yet"),
            (Some(_), None) => f.write_str("never: the Drive has no usual rate yet"),
            (None, Some(below)) => f.write_str(&below),
            (None, None) => f.write_str("never"),
        }
    }
}

/// The slowest a stretch may read where it starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Limit {
    /// `percent` of the Drive's `usual` rate there, in times 1×.
    Usual { percent: u8, usual: f64 },
    /// The lower limit there, already scaled by the radius.
    Fixed { times: f64 },
}

impl Limit {
    /// The limit, in times 1×.
    pub fn times(&self) -> f64 {
        match *self {
            Limit::Usual { percent, usual } => usual * f64::from(percent) / 100.0,
            Limit::Fixed { times } => times,
        }
    }
}

impl std::fmt::Display for Limit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:.1}x", self.times())?;
        if let Limit::Usual { percent, usual } = self {
            write!(f, ", {percent}% of the usual {usual:.1}x")?;
        }
        Ok(())
    }
}

/// Every stretch measured in `tracks`' passes, for the Rip's report: the
/// Drive's history on the server.
pub fn read_rates(tracks: &[TrackReport]) -> Vec<ReadRate> {
    tracks
        .iter()
        .flat_map(|track| &track.passes)
        .flat_map(|pass| {
            let kind = match pass.pass {
                Pass::Test => RipPass::Test,
                Pass::Copy => RipPass::Copy,
                Pass::Reread => RipPass::Reread,
            };
            pass.events.iter().filter_map(move |event| match event {
                SpeedEvent::Rate { rate, .. } => Some(ReadRate {
                    pass: kind,
                    start: rate.start,
                    sectors: rate.sectors,
                    took_ms: u32::try_from(rate.took.as_millis())
                        .unwrap_or(u32::MAX)
                        .max(1),
                }),
                _ => None,
            })
        })
        .collect()
}

/// How far out `sector` is on the disc, as a multiple of the radius where
/// the audio starts (25 mm): a drive in CAV reads that much faster there.
/// A sector's area is the same everywhere, so the radius squared grows
/// with the sectors before it: by 25 mm squared every 75,000 sectors or so
/// (16:40 of audio), at 1.2 to 1.4 m/s and a 1.6 µm track pitch. The end of
/// a 74-minute disc is about 2.3 times as far out.
pub fn radius(sector: u32) -> f64 {
    (1.0 + f64::from(sector) / 75_000.0).sqrt()
}

/// The speed to ask for so that the drive picks its speed afresh before it
/// is asked for `chosen` again: 4×, or 8× when 4× is the one chosen.
pub fn reset(chosen: Speed) -> Speed {
    if chosen == Speed::Times(4) {
        Speed::Times(8)
    } else {
        Speed::Times(4)
    }
}

/// A stretch of clean reading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    /// Its first sector.
    pub start: u32,
    pub sectors: u32,
    /// The reader's time for it.
    pub took: Duration,
}

impl Rate {
    /// Its speed, in times 1×.
    pub fn times(&self) -> f64 {
        times(self.sectors, self.took)
    }
}

/// `sectors` read in `took`, in times 1×.
fn times(sectors: u32, took: Duration) -> f64 {
    f64::from(sectors) / took.as_secs_f64() / f64::from(SECTORS_PER_SECOND)
}

/// Adds up a stream's reads into stretches of clean reading, after the
/// warm-up.
#[derive(Debug)]
pub struct Meter {
    warmup: Duration,
    window: Duration,
    stretch: Option<Rate>,
}

impl Meter {
    pub fn new(options: &SlowPass) -> Self {
        Self {
            warmup: options.warmup,
            window: options.window,
            stretch: None,
        }
    }

    /// The reader read `sectors` from `start` in `took`, cleanly or not; the
    /// stretch it ends, once a stretch is [`SlowPass::window`] long.
    pub fn read(&mut self, start: u32, sectors: u32, took: Duration, clean: bool) -> Option<Rate> {
        if !self.warmup.is_zero() {
            self.warmup = self.warmup.saturating_sub(took);
            return None;
        }
        if !clean {
            self.stretch = None;
            return None;
        }
        let stretch = self.stretch.get_or_insert(Rate {
            start,
            sectors: 0,
            took: Duration::ZERO,
        });
        stretch.sectors += sectors;
        stretch.took += took;
        // A reader that doesn't know its time never measures anything.
        if stretch.took.is_zero() || stretch.took < self.window {
            return None;
        }
        self.stretch.take()
    }
}

/// How a pass went for speed.
#[derive(Debug, Clone, PartialEq)]
pub struct PassSpeed {
    pub pass: Pass,
    /// What happened, in order.
    pub events: Vec<SpeedEvent>,
    /// Sectors the reader read in the pass, and its time for them.
    pub sectors: u32,
    pub took: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SpeedEvent {
    /// The drive was asked for `speed`, and answered, if there was a drive
    /// to ask.
    Asked {
        speed: Speed,
        answer: Option<SpeedAnswer>,
    },
    /// A stretch of clean reading, and the limit there.
    Rate { rate: Rate, limit: Option<Limit> },
    /// The stretch before was the first of a stream, and slow.
    Slow(Then),
}

/// What a slow pass did about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Then {
    /// It stopped, to ask for the speed again.
    AskAgain,
    /// Asking again didn't help: it carried on, and the Rip won't ask again.
    CarryOn,
    /// Asking didn't help in an earlier pass, so it carried on.
    GaveUpEarlier,
    /// There is no drive to ask.
    CantAsk,
    /// The pass was read by then.
    Ended,
}

impl PassSpeed {
    pub fn new(pass: Pass) -> Self {
        Self {
            pass,
            events: Vec::new(),
            sectors: 0,
            took: Duration::ZERO,
        }
    }

    /// How often it stopped to ask again.
    pub fn retries(&self) -> usize {
        self.events
            .iter()
            .filter(|event| **event == SpeedEvent::Slow(Then::AskAgain))
            .count()
    }

    /// Its speed over the whole pass, in times 1×, if the reader knows its
    /// time.
    pub fn times(&self) -> Option<f64> {
        (!self.took.is_zero()).then(|| times(self.sectors, self.took))
    }
}

/// One line: what was asked and answered, each stretch's rate, and what a
/// slow one led to, then the whole pass's rate.
impl std::fmt::Display for PassSpeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self.pass {
            Pass::Test => "test",
            Pass::Copy => "copy",
            Pass::Reread => "reread",
        };
        write!(f, "{name} pass:")?;
        let mut parts = Vec::new();
        for event in &self.events {
            parts.push(match event {
                SpeedEvent::Asked { speed, answer } => match (speed, answer) {
                    (Speed::Unasked, _) => "no speed asked".to_owned(),
                    (_, Some(answer)) => format!("asked {speed} ({answer})"),
                    (_, None) => format!("{speed} not asked: no drive"),
                },
                SpeedEvent::Rate { rate, limit } => {
                    let mut part = format!("{:.1}x from {}", rate.times(), rate.start);
                    if let Some(limit) = limit
                        && rate.times() < limit.times()
                    {
                        part += &format!(" (under {limit})");
                    }
                    part
                }
                SpeedEvent::Slow(then) => match then {
                    Then::AskAgain => "slow: asking again",
                    Then::CarryOn => "still slow: carrying on, and not asking again in this Rip",
                    Then::GaveUpEarlier => "slow, but asking again didn't help earlier",
                    Then::CantAsk => "slow, but there is no drive to ask",
                    Then::Ended => "slow, but read to its end by then",
                }
                .to_owned(),
            });
        }
        match self.times() {
            Some(times) => parts.push(format!("{} sectors at {times:.1}x", self.sectors)),
            None => parts.push(format!("{} sectors", self.sectors)),
        }
        write!(f, " {}", parts.join(", "))?;
        match self.retries() {
            0 => {}
            1 => f.write_str(", asked again once")?,
            2 => f.write_str(", asked again twice")?,
            retries => write!(f, ", asked again {retries} times")?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> SlowPass {
        SlowPass {
            below_percent: Some(70),
            usual: Vec::new(),
            below: Some(4.0),
            warmup: Duration::from_secs(1),
            window: Duration::from_secs(2),
            retries: 2,
        }
    }

    #[test]
    fn the_radius_grows_towards_the_edge() {
        assert_eq!(radius(0), 1.0);
        assert!((radius(75_000) - 2f64.sqrt()).abs() < 1e-9);
        // The end of a 74-minute disc.
        let edge = radius(74 * 60 * 75);
        assert!((2.2..2.4).contains(&edge), "{edge}");
    }

    #[test]
    fn a_reset_is_another_speed_than_the_chosen_one() {
        assert_eq!(reset(Speed::Maximum), Speed::Times(4));
        assert_eq!(reset(Speed::Times(48)), Speed::Times(4));
        assert_eq!(reset(Speed::Times(4)), Speed::Times(8));
    }

    #[test]
    fn a_meter_measures_clean_stretches_after_the_warm_up() {
        let second = Duration::from_secs(1);
        let mut meter = Meter::new(&options());
        // The warm-up: a second's reading, however clean.
        assert_eq!(meter.read(0, 100, second / 2, true), None);
        assert_eq!(meter.read(100, 100, second / 2, true), None);
        // Then two seconds of it, at 450 sectors a second: 6×.
        assert_eq!(meter.read(200, 450, second, true), None);
        let rate = meter.read(650, 450, second, true).unwrap();
        assert_eq!(
            rate,
            Rate {
                start: 200,
                sectors: 900,
                took: 2 * second
            }
        );
        assert!((rate.times() - 6.0).abs() < 1e-9);
        // A read with retries starts the stretch again after it.
        assert_eq!(meter.read(1100, 450, second, true), None);
        assert_eq!(meter.read(1550, 100, 5 * second, false), None);
        assert_eq!(meter.read(1650, 450, second, true), None);
        assert_eq!(meter.read(2100, 450, second, true).unwrap().start, 1650);
    }

    #[test]
    fn a_reader_that_doesn_t_know_its_time_is_never_measured() {
        let mut meter = Meter::new(&SlowPass {
            warmup: Duration::ZERO,
            ..options()
        });
        for start in (0..10_000).step_by(100) {
            assert_eq!(meter.read(start, 100, Duration::ZERO, true), None);
        }
    }

    #[test]
    fn a_pass_prints_on_one_line() {
        let second = Duration::from_secs(1);
        let rate = |start, sectors| Rate {
            start,
            sectors,
            took: 2 * second,
        };
        let answer = Some(SpeedAnswer {
            accepted: true,
            current: Some(40.0),
        });
        let pass = PassSpeed {
            pass: Pass::Test,
            events: vec![
                SpeedEvent::Asked {
                    speed: Speed::Maximum,
                    answer,
                },
                SpeedEvent::Rate {
                    rate: rate(150, 495),
                    limit: Some(Limit::Fixed { times: 4.0 }),
                },
                SpeedEvent::Slow(Then::AskAgain),
                SpeedEvent::Asked {
                    speed: Speed::Times(4),
                    answer,
                },
                SpeedEvent::Asked {
                    speed: Speed::Maximum,
                    answer,
                },
                SpeedEvent::Rate {
                    rate: rate(1200, 990),
                    limit: Some(Limit::Usual {
                        percent: 70,
                        usual: 7.0,
                    }),
                },
                SpeedEvent::Rate {
                    rate: rate(3000, 450),
                    limit: Some(Limit::Usual {
                        percent: 70,
                        usual: 7.0,
                    }),
                },
            ],
            sectors: 7500,
            took: 100 * second,
        };
        assert_eq!(
            pass.to_string(),
            "test pass: asked max (taken, drive says 40.0x), 3.3x from 150 (under 4.0x), \
             slow: asking again, asked 4 (taken, drive says 40.0x), \
             asked max (taken, drive says 40.0x), 6.6x from 1200, \
             3.0x from 3000 (under 4.9x, 70% of the usual 7.0x), 7500 sectors at 1.0x, \
             asked again once"
        );
        let image = PassSpeed {
            events: vec![SpeedEvent::Asked {
                speed: Speed::Maximum,
                answer: None,
            }],
            took: Duration::ZERO,
            ..pass
        };
        assert_eq!(
            image.to_string(),
            "test pass: max not asked: no drive, 7500 sectors"
        );
    }

    #[test]
    fn the_limit_is_the_usual_rate_where_there_is_one_else_the_lower_limit() {
        let slow = SlowPass {
            usual: vec![
                UsualRate {
                    start: 0,
                    end: 22_500,
                    times: 7.0,
                },
                UsualRate {
                    start: 45_000,
                    end: 67_500,
                    times: 12.0,
                },
            ],
            ..options()
        };
        let usual = |percent, usual| Some(Limit::Usual { percent, usual });
        assert_eq!(slow.limit(0), usual(70, 7.0));
        assert_eq!(slow.limit(22_499), usual(70, 7.0));
        assert!((slow.limit(50_000).unwrap().times() - 8.4).abs() < 1e-9);
        // No history between them: the lower limit, by the radius there.
        let fixed = slow.limit(30_000).unwrap();
        assert!(matches!(fixed, Limit::Fixed { .. }), "{fixed:?}");
        assert!((fixed.times() - 4.0 * radius(30_000)).abs() < 1e-9);
        // Without a percent, the history isn't gone by.
        let fixed_only = SlowPass {
            below_percent: None,
            ..slow.clone()
        };
        assert_eq!(fixed_only.limit(0), Some(Limit::Fixed { times: 4.0 }));
        // Without a lower limit, only the history judges.
        let usual_only = SlowPass {
            below: None,
            ..slow.clone()
        };
        assert_eq!(usual_only.limit(0), usual(70, 7.0));
        assert_eq!(usual_only.limit(30_000), None);
        assert_eq!(
            slow.to_string(),
            "under 70% of the Drive's usual rate (0..22500 7.0x, 45000..67500 12.0x), \
             elsewhere under 4.0x at the start of the disc"
        );
        assert_eq!(
            options().to_string(),
            "under 4.0x at the start of the disc: the Drive has no usual rate yet"
        );
    }
}
