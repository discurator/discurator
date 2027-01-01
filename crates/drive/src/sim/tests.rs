//! Each profile's behaviour, seen through the commands (#809).

use std::time::Duration;

use super::*;
use crate::{
    Drive, Error,
    mmc::{CdData, ReadCd, SectorType, SubchannelSelection},
    subcode::{absolute_sectors, crc_ok, q_from_raw},
};

/// A 3-track disc of noise, 20 seconds a track, with a pregap before track
/// 2, an MCN, an ISRC on track 2 and pre-emphasis on track 3.
fn disc() -> SimDisc {
    let mut disc = SimDisc::audio_disc(&[0, 1_500, 3_000], 4_500, SimDisc::noise(4_500, 1));
    disc.tracks[1].pregap = Some(1_350);
    disc.tracks[1].isrc = Some("ZZX990000001".to_owned());
    disc.tracks[2].pre_emphasis = true;
    disc.mcn = Some("0000000012345".to_owned());
    disc
}

fn drive(profile: Profile) -> (Drive<SimDrive>, SimDrive) {
    let sim = SimDrive::new(disc(), profile);
    (Drive::new(sim.clone()), sim)
}

fn read(drive: &mut Drive<SimDrive>, start: i32, count: u32) -> (CdData, Duration) {
    let answer = drive.read_cd(&ReadCd::audio(start, count)).unwrap();
    (answer.value, answer.took)
}

fn with_c2_and_sub(start: i32, count: u32, order: SubchannelOrder) -> ReadCd {
    ReadCd {
        c2: true,
        subchannel: SubchannelSelection::Raw,
        order,
        ..ReadCd::audio(start, count)
    }
}

#[test]
fn audio_comes_back_bit_exact() {
    let (mut drive, _) = drive(Profile::good());
    let (data, _) = read(&mut drive, 1_000, 26);
    let source = disc().audio;
    assert_eq!(
        data.audio,
        source[1_000 * SECTOR_BYTES..1_026 * SECTOR_BYTES]
    );
}

#[test]
fn a_drive_without_a_cache_reads_every_sector_from_the_disc() {
    let (mut drive, sim) = drive(Profile::good());
    let (_, first) = read(&mut drive, 1_000, 26);
    // Reading on costs no seek.
    let (_, next) = read(&mut drive, 1_026, 26);
    assert!(next < first, "{next:?} {first:?}");
    // A reread seeks back.
    let (_, again) = read(&mut drive, 1_000, 1);
    assert!(again > Duration::from_millis(50), "{again:?}");
    assert_eq!(sim.disc_reads(1_000), 2);
}

#[test]
fn a_cached_reread_is_fast_and_a_reread_after_eviction_is_slow() {
    let profile = Profile::caching();
    let size = i64::from(profile.cache.sectors);
    let ahead = i64::from(profile.cache.read_ahead);
    let (mut drive, sim) = drive(profile);
    let (_, _) = read(&mut drive, 100, 26);
    let (_, cached) = read(&mut drive, 100, 1);
    assert!(cached < Duration::from_millis(1), "{cached:?}");
    assert_eq!(sim.disc_reads(100), 1);
    // The cache holds what was read and what was read ahead.
    assert_eq!(sim.cached(), Some(100..126 + ahead));
    // Read on until sector 100 has left the cache: a reread then seeks.
    let mut next = 126;
    while next + ahead - size <= 100 {
        read(&mut drive, next as i32, 26);
        next += 26;
    }
    let (_, evicted) = read(&mut drive, 100, 1);
    assert!(evicted > Duration::from_millis(50), "{evicted:?}");
    assert_eq!(sim.disc_reads(100), 2);
}

#[test]
fn read_ahead_answers_the_next_read_without_a_seek() {
    let (mut drive, sim) = drive(Profile::caching());
    read(&mut drive, 100, 26);
    let reads_before = sim.disc_reads(126);
    assert_eq!(reads_before, 1, "read ahead");
    let (_, next) = read(&mut drive, 126, 26);
    // It costs the sectors' time, as the drive read them, but no seek.
    assert!(
        next > Duration::from_millis(5) && next < Duration::from_millis(50),
        "{next:?}"
    );
    assert_eq!(sim.disc_reads(126), 1);
}

#[test]
fn fua_empties_the_cache_only_where_the_profile_says() {
    for (profile, empties) in [(Profile::plextor_like(), true), (Profile::caching(), false)] {
        let (mut drive, sim) = drive(profile);
        read(&mut drive, 100, 26);
        drive.flush_cache(100).unwrap();
        let (_, reread) = read(&mut drive, 100, 1);
        assert_eq!(reread > Duration::from_millis(50), empties, "{reread:?}");
        assert_eq!(sim.disc_reads(100), if empties { 2 } else { 1 });
    }
}

#[test]
fn the_cache_returns_the_garbage_the_disc_gave() {
    let mut profile = Profile::caching();
    profile.faults.push(Fault {
        sectors: 200..201,
        kind: FaultKind::Garbage { c2: true },
    });
    let (mut drive, _) = drive(profile.clone());
    let (first, _) = read(&mut drive, 195, 10);
    let (cached, _) = read(&mut drive, 195, 10);
    assert_eq!(first.audio, cached.audio, "the cache agrees with itself");
    // Without a cache, each read is new garbage.
    profile.cache = Cache::NONE;
    let (mut drive, _) = self::drive(profile);
    let (first, _) = read(&mut drive, 195, 10);
    let (second, _) = read(&mut drive, 195, 10);
    let sector = |data: &CdData| data.audio[5 * SECTOR_BYTES..6 * SECTOR_BYTES].to_vec();
    assert_ne!(sector(&first), sector(&second));
    assert_eq!(
        first.audio[..5 * SECTOR_BYTES],
        second.audio[..5 * SECTOR_BYTES]
    );
}

#[test]
fn c2_bits_sit_where_the_profile_says() {
    let garbage = |profile: Profile| Profile {
        faults: vec![Fault {
            sectors: 200..201,
            kind: FaultKind::Garbage { c2: true },
        }],
        ..profile
    };
    let flagged = |profile: Profile| {
        let (mut drive, _) = drive(profile);
        let read = ReadCd {
            c2: true,
            ..ReadCd::audio(198, 5)
        };
        let c2 = drive.read_cd(&read).unwrap().value.c2.unwrap();
        (0..5)
            .filter(|sector| {
                c2[sector * C2_BYTES..(sector + 1) * C2_BYTES]
                    .iter()
                    .any(|&b| b != 0)
            })
            .map(|sector| 198 + sector)
            .collect::<Vec<_>>()
    };
    assert_eq!(flagged(garbage(Profile::good())), [200]);
    assert_eq!(flagged(garbage(Profile::plextor_like())), [201]);
    assert_eq!(
        flagged(garbage(Profile {
            c2: C2::None,
            ..Profile::good()
        })),
        Vec::<usize>::new()
    );
    let false_c2 = Profile {
        c2: C2::False { every: 100 },
        ..Profile::good()
    };
    assert_eq!(flagged(false_c2), [200]);
    // Garbage the drive doesn't flag.
    let unflagged = Profile {
        faults: vec![Fault {
            sectors: 200..201,
            kind: FaultKind::Garbage { c2: false },
        }],
        ..Profile::good()
    };
    assert!(flagged(unflagged).is_empty());
    // The capabilities page says whether it has C2.
    let (mut drive, _) = drive(Profile {
        c2: C2::None,
        ..Profile::good()
    });
    assert!(!drive.capabilities().unwrap().c2_pointers);
    assert!(!drive.configuration().unwrap().cd_read.unwrap().c2);
    let (mut drive, _) = self::drive(Profile::good());
    assert!(drive.capabilities().unwrap().c2_pointers);
}

#[test]
fn the_order_whose_q_crc_holds_is_the_drive_s() {
    let good_q = |data: &CdData| {
        data.subchannel
            .as_ref()
            .unwrap()
            .as_chunks::<96>()
            .0
            .iter()
            .filter(|raw| crc_ok(&q_from_raw(&raw[..])))
            .count()
    };
    for (profile, order) in [
        (Profile::good(), SubchannelOrder::C2First),
        (Profile::swapped(), SubchannelOrder::SubchannelFirst),
    ] {
        let (mut drive, _) = drive(profile);
        let right = drive
            .read_cd(&with_c2_and_sub(500, 4, order))
            .unwrap()
            .value;
        let other = match order {
            SubchannelOrder::C2First => SubchannelOrder::SubchannelFirst,
            SubchannelOrder::SubchannelFirst => SubchannelOrder::C2First,
        };
        let wrong = drive
            .read_cd(&with_c2_and_sub(500, 4, other))
            .unwrap()
            .value;
        assert_eq!(good_q(&right), 4);
        assert_eq!(good_q(&wrong), 0);
        // The audio comes first either way.
        assert_eq!(right.audio, wrong.audio);
    }
}

#[test]
fn a_lagging_subchannel_gives_a_later_sector_s_position() {
    let (mut drive, _) = drive(Profile::swapped());
    let read = ReadCd {
        subchannel: SubchannelSelection::Raw,
        ..ReadCd::audio(1_000, 1)
    };
    let raw = drive.read_cd(&read).unwrap().value.subchannel.unwrap();
    assert_eq!(absolute_sectors(&q_from_raw(&raw)), Some(1_002 + 150));
    let q = ReadCd {
        subchannel: SubchannelSelection::Q,
        ..ReadCd::audio(1_000, 1)
    };
    let formatted = drive.read_cd(&q).unwrap().value.subchannel.unwrap();
    assert_eq!(&formatted[..12], &q_from_raw(&raw));
}

#[test]
fn the_pregap_counts_down_and_codes_are_in_the_subchannel() {
    let (mut drive, _) = drive(Profile::good());
    let read = ReadCd {
        subchannel: SubchannelSelection::Raw,
        ..ReadCd::audio(1_340, 200)
    };
    let raw = drive.read_cd(&read).unwrap().value.subchannel.unwrap();
    let frames: Vec<_> = raw
        .as_chunks::<96>()
        .0
        .iter()
        .map(|raw| q_from_raw(&raw[..]))
        .collect();
    assert!(frames.iter().all(crc_ok));
    // 1349 is track 1's, 1351 in track 2's index 00, 1500 its index 01.
    assert_eq!(&frames[9][1..3], &[0x01, 0x01]);
    assert_eq!(&frames[11][1..3], &[0x02, 0x00]);
    assert_eq!(&frames[160][1..3], &[0x02, 0x01]);
    // 1350 and 1450 are at 50 past a hundred: MCN frames; 1525 is an ISRC
    // frame.
    assert_eq!(frames[10][0] & 0x0f, 2);
    assert_eq!(frames[110][0] & 0x0f, 2);
    assert_eq!(frames[185][0] & 0x0f, 3);
}

#[test]
fn bad_q_frames_fail_their_crc_at_the_profile_s_rate() {
    let (mut drive, _) = drive(Profile {
        bad_q_every: 10,
        ..Profile::good()
    });
    let read = ReadCd {
        subchannel: SubchannelSelection::Raw,
        ..ReadCd::audio(0, 1_000)
    };
    let raw = drive.read_cd(&read).unwrap().value.subchannel.unwrap();
    let bad = raw
        .as_chunks::<96>()
        .0
        .iter()
        .filter(|raw| !crc_ok(&q_from_raw(&raw[..])))
        .count();
    assert!((50..=150).contains(&bad), "{bad} bad frames in 1000");
}

#[test]
fn a_failing_sector_fails_its_reads_then_reads() {
    let (mut drive, sim) = drive(Profile {
        faults: vec![Fault {
            sectors: 300..302,
            kind: FaultKind::Fails(2),
        }],
        ..Profile::good()
    });
    for _ in 0..2 {
        let error = drive.read_cd(&ReadCd::audio(290, 26)).unwrap_err();
        let Error::Transport(TransportError::Sense(sense)) = error else {
            panic!("{error}");
        };
        assert!(sense.is_medium_error());
    }
    read(&mut drive, 290, 26);
    // A read that misses it is fine all along.
    read(&mut drive, 0, 26);
    assert_eq!(sim.commands(0xbe), 4);
}

#[test]
fn a_refused_sector_is_an_illegal_mode_for_cd_da() {
    for any_reads in [false, true] {
        let (mut drive, _) = drive(Profile {
            faults: vec![Fault {
                sectors: 300..302,
                kind: FaultKind::Refused { any_reads },
            }],
            ..Profile::good()
        });
        let sense = |drive: &mut Drive<SimDrive>, read: &ReadCd| {
            let error = drive.read_cd(read).unwrap_err();
            let sense = error.transport().and_then(TransportError::sense).copied();
            sense.map(|sense| (sense.key, sense.asc))
        };
        // Every time.
        for _ in 0..3 {
            assert_eq!(
                sense(&mut drive, &ReadCd::audio(290, 26)),
                Some((SenseKey::IllegalRequest, 0x64))
            );
        }
        let any = ReadCd {
            sector_type: SectorType::Any,
            ..ReadCd::audio(300, 2)
        };
        if any_reads {
            let answer = drive.read_cd(&any).unwrap();
            assert_eq!(
                answer.value.audio,
                disc().audio[300 * SECTOR_BYTES..302 * SECTOR_BYTES]
            );
        } else {
            assert_eq!(
                sense(&mut drive, &any),
                Some((SenseKey::IllegalRequest, 0x64))
            );
        }
        // A read that misses it is fine.
        read(&mut drive, 302, 26);
    }
}

#[test]
fn speed_requests_change_the_reading_speed_unless_ignored() {
    for (ignores, slower) in [(false, true), (true, false)] {
        let (mut drive, sim) = drive(Profile {
            ignores_speed: ignores,
            ..Profile::good()
        });
        read(&mut drive, 0, 1);
        let (_, fast) = read(&mut drive, 1, 75);
        drive.select_speed(4).unwrap();
        let (_, slow) = read(&mut drive, 76, 75);
        assert_eq!(slow > fast * 3, slower, "{fast:?} {slow:?}");
        assert_eq!(sim.speed_requests(), [4]);
        // The capabilities page says the speed it reads at.
        let current = drive.capabilities().unwrap().current_read_kbs.unwrap();
        assert_eq!(current == 706, slower, "{current}");
    }
}

#[test]
fn refused_commands_answer_with_the_profile_s_sense() {
    let sense = Sense {
        key: SenseKey::IllegalRequest,
        asc: 0x20,
        ascq: 0,
    };
    let (mut drive, _) = drive(Profile {
        refuses: vec![(0x46, sense)],
        ..Profile::good()
    });
    let error = drive.configuration().unwrap_err();
    assert_eq!(
        error.transport().and_then(TransportError::sense),
        Some(&sense)
    );
    drive.capabilities().unwrap();
}

#[test]
fn the_capabilities_page_and_inquiry_say_what_the_profile_does() {
    let (mut drive, _) = drive(Profile {
        accurate_stream: false,
        ..Profile::plextor_like()
    });
    let page = drive.capabilities().unwrap();
    assert!(!page.accurate_stream && page.cd_da_commands && page.c2_pointers);
    assert_eq!(page.buffer_kib, Some(2048));
    let inquiry = drive.inquiry().unwrap();
    assert_eq!(
        (inquiry.vendor.as_str(), inquiry.product.as_str()),
        ("SIMUL", "PLEXTOR-LIKE")
    );
    assert_eq!(drive.serial().unwrap().as_deref(), Some("SIM0001"));
    let (mut drive, _) = self::drive(Profile {
        serial: None,
        ..Profile::good()
    });
    assert_eq!(drive.serial().unwrap(), None);
    assert!(drive.capabilities().unwrap().accurate_stream);
}

#[test]
fn reading_outside_the_program_area_needs_an_overreading_drive() {
    let mut disc = disc();
    disc.lead_in_audio = vec![7; 10 * SECTOR_BYTES];
    disc.lead_out_audio = vec![9; 10 * SECTOR_BYTES];
    let refused = |drive: &mut Drive<SimDrive>, start| {
        let error = drive.read_cd(&ReadCd::audio(start, 2)).unwrap_err();
        assert_eq!(
            error
                .transport()
                .and_then(TransportError::sense)
                .map(|s| s.asc),
            Some(0x21)
        );
    };
    let mut plain = Drive::new(SimDrive::new(disc.clone(), Profile::good()));
    refused(&mut plain, -1);
    refused(&mut plain, 4_499);
    let mut over = Drive::new(SimDrive::new(
        disc,
        Profile {
            overread: Overread {
                lead_in: 10,
                lead_out: 10,
                repeats: false,
            },
            ..Profile::good()
        },
    ));
    let data = over.read_cd(&ReadCd::audio(-2, 4)).unwrap().value;
    assert!(data.audio[..2 * SECTOR_BYTES].iter().all(|&b| b == 7));
    let data = over.read_cd(&ReadCd::audio(4_499, 2)).unwrap().value;
    assert!(data.audio[SECTOR_BYTES..].iter().all(|&b| b == 9));
    refused(&mut over, -11);
}

#[test]
fn the_toc_and_codes_are_the_disc_s() {
    let (mut drive, _) = drive(Profile::good());
    let toc = drive.toc().unwrap();
    assert_eq!((toc.first_track, toc.last_track), (1, 3));
    assert_eq!(toc.lead_out(), Some(4_500));
    let starts: Vec<i32> = toc.tracks().map(|entry| entry.start).collect();
    assert_eq!(starts, [0, 1_500, 3_000]);
    assert!(toc.entries[2].control.pre_emphasis());
    let sessions = drive.sessions().unwrap();
    assert_eq!((sessions.last_session, sessions.last_session_start), (1, 0));
    assert_eq!(drive.mcn().unwrap().as_deref(), Some("0000000012345"));
    assert_eq!(drive.isrc(2).unwrap().as_deref(), Some("ZZX990000001"));
    assert_eq!(drive.isrc(1).unwrap(), None);
    assert!(drive.cd_text_packs().unwrap().is_empty());
}

#[test]
fn a_cd_extra_has_a_second_session_and_its_data_isn_t_audio() {
    let mut disc = disc();
    disc.tracks.push(SimTrack {
        data: true,
        ..SimTrack::audio(4, 4_500 + SESSION_GAP)
    });
    disc.lead_out = 4_500 + SESSION_GAP + 3_000;
    let mut drive = Drive::new(SimDrive::new(disc, Profile::good()));
    let toc = drive.toc().unwrap();
    assert!(toc.entries[3].control.data());
    assert_eq!(toc.lead_out(), Some(4_500 + SESSION_GAP as i32 + 3_000));
    let sessions = drive.sessions().unwrap();
    assert_eq!(
        (
            sessions.last_session,
            sessions.last_session_first_track,
            sessions.last_session_start
        ),
        (2, 4, 4_500 + SESSION_GAP as i32)
    );
    let full = drive.full_toc().unwrap();
    let lead_outs: Vec<i32> = full
        .entries
        .iter()
        .filter(|e| e.point == 0xa2)
        .map(|e| e.p_lba())
        .collect();
    assert_eq!(lead_outs, [4_500, 4_500 + SESSION_GAP as i32 + 3_000]);
    let error = drive.read_cd(&ReadCd::audio(4_500, 1)).unwrap_err();
    assert_eq!(
        error
            .transport()
            .and_then(TransportError::sense)
            .map(|s| s.asc),
        Some(0x64)
    );
    drive.read_cd(&ReadCd::audio(4_499, 1)).unwrap();
}

#[test]
fn cd_text_comes_from_the_lead_in() {
    let mut disc = disc();
    disc.cd_text = Some(CdText {
        album: CdTextFields {
            title: Some("A Made-up Album".to_owned()),
            ..CdTextFields::default()
        },
        tracks: BTreeMap::new(),
    });
    let packs = disc.cd_text_packs();
    let mut drive = Drive::new(SimDrive::new(disc, Profile::good()));
    assert_eq!(drive.cd_text_packs().unwrap(), packs);
    assert_eq!(packs[0][0], 0x80);
}

#[test]
fn an_empty_drive_isn_t_ready() {
    let (mut drive, sim) = drive(Profile::good());
    drive.test_unit_ready().unwrap();
    let disc = sim.eject().unwrap();
    assert!(drive.test_unit_ready().unwrap_err().is_no_medium());
    assert!(drive.toc().unwrap_err().is_no_medium());
    sim.insert(disc);
    drive.toc().unwrap();
}

#[test]
fn noise_varies_the_timing() {
    let timing = Timing {
        noise: Duration::from_millis(40),
        ..Timing::default()
    };
    let (mut drive, _) = drive(Profile {
        timing,
        ..Profile::caching()
    });
    read(&mut drive, 100, 26);
    let times: Vec<Duration> = (0..8).map(|_| read(&mut drive, 100, 1).1).collect();
    assert!(
        times.iter().any(|&took| took > Duration::from_millis(10)),
        "{times:?}"
    );
    assert!(times.windows(2).any(|pair| pair[0] != pair[1]));
}

#[test]
fn the_clock_adds_up_every_command() {
    let (mut drive, sim) = drive(Profile::good());
    let (_, one) = read(&mut drive, 0, 10);
    let (_, two) = read(&mut drive, 10, 10);
    assert_eq!(sim.clock(), one + two);
    // Further out, the same sectors read faster.
    let (_, inner) = read(&mut drive, 20, 75);
    let mut far = Drive::new(SimDrive::new(
        SimDisc::audio_disc(&[0], 350_000, Vec::new()),
        Profile::good(),
    ));
    far.read_cd(&ReadCd::audio(340_000, 1)).unwrap();
    let outer = far.read_cd(&ReadCd::audio(340_001, 75)).unwrap().took;
    assert!(outer * 2 < inner, "{outer:?} {inner:?}");
}
