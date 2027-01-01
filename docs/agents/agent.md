# The agent (`crates/agent`)

The agent runs on the machines that rip CDs and hold Media libraries. It keeps one WebSocket open to the server and carries out what the server plans, and decides nothing itself: all the policy is in one place, which can be tested without disks. How it talks to the server is under The Agent WebSocket and Drives in `rewrite.md`. This page covers running it: its configuration, the systemd service, and the packages that install both: the RPM for Fedora and EL, and the DEB for Debian and Ubuntu.

The agent is MIT, as the whole repository is (`LICENSE`): and the RPM's `License:` follows it. It was GPL-3.0-or-later while it linked a GPL ripping library.

## Configuration

Settings are layered. The built-in defaults come first, then the TOML file, then `DISCURATOR_AGENT_*` environment variables and command-line flags, each overriding the one before. The file is `/etc/discurator-agent/config.toml`, or whatever `--config` (`DISCURATOR_AGENT_CONFIG`) names. A named file must exist; the default one may be missing, as on a development machine. `packaging/config.toml` is the commented example the RPM installs, and `crates/agent/src/config.rs` is the code.

| Key | Flag / environment | |
|---|---|---|
| `server` | `--server`, `DISCURATOR_AGENT_SERVER` | `http(s)://host[:port]`, with a path prefix if the server has one. Required. |
| `token_file` | `--token-file`, `DISCURATOR_AGENT_TOKEN_FILE` | A file holding the Agent's token (`dsa_…`) and nothing else. |
| `token` | `--token`, `DISCURATOR_AGENT_TOKEN` | The token itself. A token given as a flag or variable beats the file's `token` or `token_file`. Setting both in the file is an error. |
| `allowed_library_roots` | `--allowed-library-root` (repeatable), `DISCURATOR_AGENT_ALLOWED_LIBRARY_ROOTS` (`:`-separated) | The only directories the agent may touch files in, as absolute paths, without `..`. It reports them to the server, which refuses a Media library anywhere else, and checks every path it is told to work in against them itself, with symlinks resolved (`library_roots.rs`). A flag or variable replaces the file's list. |
| `spool` | `--spool`, `DISCURATOR_AGENT_SPOOL` | Where Rips for Media libraries on other Agents are staged until they are transferred (Staging, below). Absolute; `/var/lib/discurator-agent/spool` by default, in the unit's state directory. |
| `scan_threads` | `--scan-threads`, `DISCURATOR_AGENT_SCAN_THREADS` | How many files a Scan reads at once, and how many of a disc's tracks a rip check (`check_rip`) decodes at once: one setting for both. Unset or `0`: the CPUs the agent may use (`available_parallelism`, hyperthreads counted, within a CPU affinity or cpuset systemd or a container sets), 8 on a 4-core CPU with hyperthreading. `1` reads one at a time, for a library on one spinning disk. Logged at startup and when a Scan starts, with where the number came from (`threads.rs`). |
| `drives.ignore` | | Drives not to report, each named by its device path, serial number or udev `ID_PATH`. |
| `drives.fake` | `--drives`, `DISCURATOR_AGENT_DRIVES` | Report the Drives in this JSON file instead, for development (see `rewrite/drives.md`). |
| `drives.fake_disc` | `--fake-disc`, `DISCURATOR_AGENT_FAKE_DISC` (its `cue`) | Play a made-up disc, a WAV and a cue sheet, in the Drive its `device` names (`/dev/sr0` by default), instead of the drives' own discs, for development (see Disc reading, below). |
| `log.level` | `RUST_LOG` | A tracing filter: `info` (the default), `debug`, `info,discurator_agent=debug`. |

The file rejects keys it doesn't know, so a typo is an error rather than a silently ignored setting. A new setting is a field on `config::File` (and `Config`), with its flag in `main.rs`'s `Args`, documented in `packaging/config.toml`, whose test (`the_example_configuration_parses`) keeps it parsing.

A configuration that won't do (no server, no token, an unreadable or empty token file, a malformed file) stops the agent at startup with a one-line error on stderr and exit status 78 (`EX_CONFIG`). The unit doesn't restart after that status, so `systemctl status discurator-agent` shows the error.

## Disc reading

All disc access goes through one interface, the `DiscReader` trait in `crates/agent/src/disc.rs`, whose docs are the reference. A reader is the code that reads one Drive's disc (a Drive is the hardware). It has four methods:

- `toc()`: the `Toc`, meaning the tracks (number, start LBA, audio or data, pre-emphasis, the pregap when known) and the lead-out. `Toc::new` refuses one that describes no readable disc. `musicbrainz_id()` computes the disc ID from it, and `to_cdtoc()` gives the `cdtoc::Toc` that AccurateRip and CTDB lookups are built from (Checksums and Verdicts, below). `htoa()` is the audio before track 1, if track 1 starts after sector 0. On a CD-Extra the audio ends 11400 sectors before the data track (`audio_end`), as MusicBrainz counts it.
- `codes(&toc)`: the MCN and the ISRCs.
- `read(&ReadRequest { start, count, c2 }, &Cancel)`: raw sectors in the drive's own positions, with no read offset applied, always within `0..lead_out`. The reply (`Sectors`) carries every sector's audio, `problems` (sample ranges that are `Unreadable` or `Unverified`), and, when asked and `capabilities().c2` allows, the C2 error pointers (294 bytes per sector, one bit per audio byte).
- `capabilities()`: what the reader can do; for now, whether it has C2 pointers.

**Errors.** A bad sector doesn't fail a read: its audio comes back as zeros or the reader's best guess, and the problem is listed by position. `ReadError` is for a read that returns nothing useful: cancelled, no disc, out of range, the drive failing, or a TOC that makes no sense. Each read must actually reach the disc. A reader mustn't answer from data it kept, and should defeat the drive's cache.

**Threads.** Readers block, and the agent is async. A reader is `Send` but not `Sync`, and it moves to a blocking thread with its job: `disc::blocking` for quick jobs such as the TOC, and `rip::spawn` for a Rip. `rip::spawn` reports progress in a `watch` channel, stops through a `Cancel` flag (checked between sectors and between reads), and hands back the reader and the output when it ends. Whoever holds the reader is the only one using its Drive, which keeps it to one Rip session per Drive.

**The rip pipeline** is in `crates/agent/src/rip.rs`. `rip(reader, plan, output, cancel, progress)` reads each track in chunks (32 sectors by default), first a test pass and then a copy pass:

- It applies the Drive's read offset (`RipPlan::read_offset`). Sample `s` is read at drive position `s + offset`, and anything that falls before sector 0 or past the end of the audio is silence, unless the reader overreads there (`Capabilities::overread`): then it is read in both passes like the rest.
- A chunk is kept when two clean reads agree by CRC32. Otherwise it is reread, up to `max_rereads` times.
- What never agrees is reported in the track's `TrackReport::problems`, by sample position in the track: `Unreadable`, `Unverified` or `Inconsistent`.
- **Speed** (`rip/speed.rs`, module docs are the reference). Before every pass, test and copy, it asks the drive for `RipOptions::speed` (`DiscReader::ask_speed`), since a drive can take a request and read at another speed all the same. Each read the reader hands on says how long it took and how often the reader had to fix something up or read again (`Sectors::took`, `Sectors::retries`). After a 2-second warm-up, it measures stretches of 6 seconds of clean reading: a read with retries, problems or C2 errors ends a stretch and isn't counted, since a dirty disc is slow because it rereads. A stream's first stretch is judged against `SlowPass::limit` where it starts: `SlowPass::below_percent` (70% by default) of the Drive's usual rate there (`SlowPass::usual`, the bands the server sends from the Drive's history), or where there is none, `SlowPass::below` (4× by default) at the start of the disc, times the radius there (`speed::radius`, about 2.3 at the end of a 74-minute disc), as a drive in CAV reads faster further out. A slow one stops the stream at the next chunk, asks for 4× and then the Drive's speed again so that the drive picks its speed afresh, and reads on from there, at most twice a pass. If that doesn't help, the pass carries on at that speed and the rest of the Rip doesn't stop for a slow pass again, so a drive that is just slow costs one pass's retries. Each pass's `PassSpeed` (what was asked and answered, each stretch's rate and the limit there, what was done) is in `TrackReport::passes`, one line a pass in the rip log, and every stretch goes in the Rip's report as its `read_rates` (`speed::read_rates`), the Drive's history on the server. A slow pass is logged at info under `discurator_agent::rip` (which `read-disc` shows without `RUST_LOG`), and each stretch at debug.
- Each finished track goes to a `TrackOutput` along with its PCM and report.
- A hidden track one (`Toc::htoa`, audio before track 1) is ripped first, as track 0 (`rip::HTOA`), when the plan rips every track or names it. A rip of every track leaves it out when it is digital silence read cleanly, as most are. The checksums skip it, since neither database has it.

**One engine reads discs**: the native one, which `discs::Hardware` opens (`discs::open`), and the rip log's head names (`Engine:`, `DiscReader::engine`), the only one there is. There is no setting to choose an engine: `drives.engine` and `drives.engines`, which chose one before, still load, with a warning that they are no longer used, and `read-disc --engine` is gone.

**The native reader** is `disc::native::NativeReader` (module docs are the reference), over `crates/drive` (`discurator-drive`, `docs/agents/rewrite/native-engine.md`). It opens `/dev/srN` read-only and blocking with SG_IO on Linux, and the simulated drive (`discurator_drive::sim`) in tests.

- It reads the TOC with READ TOC format 0 (a CD-Extra's data track included) and the MCN and ISRCs with READ SUB-CHANNEL, with libcdio's checks. It also refuses an all-zero MCN. An ISRC the drive gives for more than one track may be the drive repeating the last one it saw (the BC-12D2HT did with the head in the track), so each of those tracks' is read from the track's own Q instead (`subchannel::confirm_isrcs`): READ CD's raw P-W subchannel from a second into the track, 50 sectors at a time and 300 at most, until a good ADR 3 frame. What the Q has counts, even when other tracks have it too (a disc can give every track the same ISRC); a track whose Q has none has none.
- It asks for the read speed through Linux's `CDROM_SELECT_SPEED` (the agent's user can't send SET CD SPEED itself), logging the capabilities page's speeds before and after at debug.
- It reads with READ CD of CD-DA, 27 sectors (64 KiB) a command. A command that fails with transient sense is sent again up to 3 times, counted in `Sectors::retries`. One the drive fails for the disc is read a sector at a time, 3 tries each; a sector that never reads comes back as zeros, `Unreadable`. So does one the drive refuses as CD-DA (ILLEGAL REQUEST, ASC 64h) where the TOC says the disc is audio, after a last try with READ CD of any sector type, whose answer is CD-DA only if it isn't short. Any other refusal, or one outside the audio, stops the read. The simulated drive's `FaultKind::Refused` is such a sector.
- It corrects no jitter: it logs the capabilities page at debug and warns when its accurate-stream bit is clear.
- **CD-TEXT** (`discurator_drive::cd_text`) comes with the codes (`Codes::cd_text`), from READ TOC format 5: block 0, the first language, in ISO 8859-1 or ASCII, with each pack's CRC checked, text running across packs, and a tab repeating the track before. The album's and each track's title, performer, songwriter and composer. Other blocks and MS-JIS are left out and logged at debug. It is reported with the disc (`InsertedDisc::cd_text`), printed by `read-disc`, in the rip log's head (`CD-TEXT:`), and in the cue sheet as `TITLE`, `PERFORMER` and `SONGWRITER`, the disc's and each track's, quoted, with a double quote made a single one.
- **Speed**. The default is `max`, 0 to `CDROM_SELECT_SPEED`, which Linux sends as 0xFFFF kB/s, MMC's maximum. `-1`, which Linux sends as 0xFFD2 kB/s, left the ASUS BC-12D2HT reading at 1.8×; asked for 0xFFFF it read track 1 in 47 s a pass, and the whole disc in 10:41 against whipper's 13:03. On 2026-11-13 one whole-disc rip in eight read at half speed (21:46), though the drive took `max` and said 40×: the pipeline's speed check is for that.
- **The cache** (`discurator_drive::cache`). Before a Rip (`DiscReader::prepare`, which the Ripper and `read-disc` call when they open the disc), it detects the drive's audio cache by timing: a reread of sectors just read against a read after a seek, the run growing until a reread costs a seek, then READ (12) with FUA to see whether that empties it. Each step is timed three times, in fresh parts of the disc. A detection whose timings aren't clear is tried again, up to three times in all (a drive settling after a rip at another speed); one still unsure counts as a 4 MiB cache that FUA doesn't empty, and its `Cache:` line says which trial was unclear, with its timings. It takes a few seconds. What it detects goes to the server as `drive_features`, which keeps it and sends it back in every `start_rip`'s `reading` (`DiscReader::configure`, `disc::DriveSettings`): a stored detection whose vendor, model, firmware and serial are this drive's is used instead of timing again, and one from another firmware or drive, or one that wasn't sure, is detected again. The Drive's overrides win: a cache set to a size is defeated by reading elsewhere (never FUA), `none` defeats nothing, and C2 `off` never asks for C2. The log's head says, for each, `(detected)`, `(detected before)` or `(set by hand)`. Before a read or stream that overlaps what the cache may hold after the last read (its size behind where that ended, and as much again after), it empties it: with FUA where that was proven, else by reading the cache's size and a second more far away. A read that continues the last one (from where it ended, or a few sectors before, for a read offset) needn't, so a pass costs nothing; rereads and a short track's copy pass do. The rip log's head has a `Cache:` line. Page 2A's buffer size isn't the audio cache and isn't used.
- **Overread** (`discurator_drive::overread`). Before a Rip (`DiscReader::prepare`), unless the stored detection is this drive's, it reads the 10 sectors (5,880 samples, more than any read offset) before sector 0 and from the lead-out on, each with the 10 inside, in one READ CD. The drive overreads a side when it answers, and gives the disc's audio there rather than a repeat:
  - a sector outside that isn't silence, and is the same as one inside or another outside, is a repeat;
  - so, since the edges are mostly silence, is a good Q frame more than 4 sectors outside that names a track of the program area (the lead-in's are track 00, the lead-out's AAh).
  A side the disc doesn't reach isn't tried, and isn't read: the lead-in after a data track first, the lead-out of a CD-Extra. Where it does, the rip pipeline reads the samples a read offset puts there instead of making them silence, with a command of their own; one that fails then is silence, with a warning and no problem. It goes to the server in `drive_features` (shown in the Drive settings) with the cache, and the rip log's head has an `Overread:` line, for example `Overread: none (detected): what a read offset puts outside the disc is silence`. AccurateRip and CTDB leave those samples out, so it changes the audio, never the Verdict. The simulated drive's `Overread` profile reads a number of sectors on each side, or repeats the program area's (`repeats`).
- **C2 pointers** (`discurator_drive::c2`). Where page 2A or feature 1Eh says the drive has them, opening reads a few sectors with C2 and raw P-W and splits them both ways: the order whose Q CRC holds is the drive's (many LG, ASUS and MediaTek drives put the subchannel first). `capabilities().c2` is then true, and reads that ask return the 294-byte pointers in `Sectors::c2`. A drive that refuses the C2 field has none. They are only a hint: a read with C2 errors is unclean and reread, a clean one never skips the copy pass, and a drive whose C2 is a sector late reports the sector after a bad one as `Unverified` though its audio is right. The rip log's head has a `C2 pointers:` line, and `read-disc --probe` prints it.
- `rip.rs`'s end-to-end tests also rip with it over the simulated drive (`disc::native::tests::fixture_reader`, which makes the fake disc a `SimDisc` with `FakeReader::sim_disc`): bit-exact at several read offsets, and errors reported where they are.

**Building.** The agent links only glibc: `cargo build -p discurator-agent` needs the pinned toolchain and nothing from the distribution, on Fedora, EL9, EL10 and Debian alike, and the RPM's only `BuildRequires` are `gcc` and `systemd-rpm-macros`. `cargo tree -p discurator-agent` has no GPL crate, and the agent is MIT.

**Checking a drive.** `discurator-agent read-disc <device> --read-offset <n> [--track <n>]… [--into <folder>] [--speed <speed>] [--slow-below <times>]` rips the disc without a server, the way a Rip session will. It needs no configuration. It writes nothing unless `--into` names a folder to stage the Rip in, as a Rip session does (Staging, below); it then lists the staged files with their hashes. It prints:

- the TOC;
- each track's MD5, which is the one FLAC keeps (`metaflac --show-md5sum` on a known-good rip of the same disc);
- each track's CRCs, rereads and problems, a line a pass with its speed requests, rates and retries, and its AccurateRip and CTDB checksums and matches;
- the Verdict.

Progress goes to stderr: a line as each pass starts, sectors done with a percentage and the rate every five seconds, and each pass's time and rate when it ends (75 sectors/s is 1x). Run it as the service user to check the permissions too:

```bash
sudo runuser -u discurator-agent -- discurator-agent read-disc /dev/sr0 --read-offset 6
```

`--probe` rips nothing: it opens the drive with the native engine and prints what the drive says of itself (INQUIRY, the serial number, the capabilities page 2Ah, the CD Read feature 1Eh) and what the engine detects of it (its C2 pointers and their layout, whether it overreads into the lead-in and the lead-out, and its cache, with the timings of a read from the disc and a reread from the cache). It needs a disc in, reads for a few seconds, and takes no `--read-offset`:

```bash
sudo runuser -u discurator-agent -- discurator-agent read-disc /dev/sr0 --probe
```

`--speed` picks the read speed to ask the drive for, to compare them on a drive: `max` (0xFFFF kB/s, MMC's maximum, the default), `full` (-1 to Linux, sent as 0xFFD2 kB/s), `drive` (the fastest the drive's capabilities give, rounded up to a whole 177 kB/s), `none`, or a number of times 1×, such as `48`. `RUST_LOG=discurator_agent::disc=debug` shows what the drive answered. `--slow-below` is the slow-pass limit at the start of the disc, in times 1× (4 by default, `none` for no speed check); without a server there is no history, so it is the only limit. `RUST_LOG=discurator_agent::rip=debug` shows each stretch's rate as it is measured. A Rip session reads with the Drive's own settings instead (Rip sessions, below).

**Staging** (`staging.rs`, module docs are the reference) puts a Rip's files in a folder of its own for the server to finish. Nothing in it is tagged or named; the server plans that.

- **Where:** `staging::folder`. A Rip for a Media library on this machine goes in `<root>/.discurator-staging/<name>`, so finishing it is a rename. A Rip for a library on another Agent goes in `<spool>/<name>` (the `spool` setting), reported as `spooled`, until a Transfer has sent it to the server and the server has the Agent clear it (`rewrite/transfers.md`). The Agent sends and fetches a Transfer's files over HTTP at the server's URL, with its token (`relay.rs`).
- **Tracks:** `staging::Encoder` is a `TrackOutput` that encodes each track to `NN.flac` with flacenc (pure Rust), untagged, with its audio's MD5 in the STREAMINFO. It goes beside the `Checksummer` and `rip_log::Md5s`: a pair of outputs is one output, and so is an `Option` of one. A hidden track one isn't staged, since the server has no Track for it, so only the log shows it.
- **Writing:** each file is written under a temporary name and renamed into place, never over another. Its `FileHashes` (with the audio hash of a FLAC file) are read back from the disk, for the report's `staged` (`StagedTrack`).
- **Cue sheet and log:** `staging::cue_sheet` and `rip_log::log`, written by `staging::write_extras` as `rip.cue` and `rip.log`, and reported as `staged.extras`.
  - The cue sheet has a file per track. A track's pregap sits at the end of the file before it, as ripped. A pregap in no file is a `PREGAP`. It has the MCN, ISRCs, `FLAGS PRE`, and CD-TEXT's `TITLE`, `PERFORMER` and `SONGWRITER`.
  - The log (`rip_log.rs`) is also the report's `log`. It has the Agent, Drive, the engine that read it and what the engine knows of the drive (its cache), read offset and TOC, and for each track its file, MD5, CRCs, rereads, problems, each pass's speed, checksums and matches, then the lookups and the Verdict.
  - **While it rips**, `rip_log::Live`, an output beside the others, keeps the log so far: its head (`rip_log::head`), then each track's part as it finishes (`rip_log::track`: its file, MD5, CRCs, rereads, problems and passes, without the matches, which only the report has). It also counts the read errors (problems) and the sectors read again (each reread, at `chunk_sectors`) in the tracks finished. The Rip's task sends the log, whole, as `rip_log` when it changed, and the counts in each `rip_progress` (`read_errors`, `reread_sectors`), at the progress's pace (at most once a second per Drive, and at each new track or pass), and the last of both once the reading ends, ahead of the report. The log only grows while it rips, so a lost one is made good by the next.
  - The server trashes both when it finishes or discards the Rip (Staging in `rewrite/holdings.md`), so the staging folder can go. Keeping them in the Holding is a follow-up: the cue's `FILE` lines name the staged files, which the server renames.

Where later issues plug in:

**Rip sessions** (`ripping.rs`, `discs.rs`; the server's side is `rewrite/rip-sessions.md`) are a task of their own, a `Ripper`, which outlives connections. The session hands it each connection's outbox and passes it `start_rip`, `cancel_rip`, `eject`, `load` and the `rip_receipt`s. Without one (`session::run`), those commands are answered unsupported.

- **Discs.** Every two seconds it asks a `DiscSource` whether each Drive has a disc, and its tray: `Hardware` (`CDROM_DRIVE_STATUS` on Linux, `discs::status_of`), or `FakeDiscs`. `CDS_DISC_OK` is a disc with the tray closed, `CDS_NO_DISC` closed and empty, `CDS_TRAY_OPEN` open; `CDS_NO_INFO` (a drive that can't tell) and `CDS_DRIVE_NOT_READY` (some USB drives while they spin up) leave the tray unknown rather than closed. Every disc report carries the tray (`DiscReport.tray`, optional, so an Agent and a server either side of it still work together), and an empty Drive's tray is reported again whenever it changes, by hand or by `eject`/`load`, which report it at once. A new disc is opened on a blocking thread and reported as `disc`. A disc that came out is reported as none. One with no audio is reported as none, and isn't tried again until it comes out. Every Drive not ripping is reported again after each welcome.
- **Rips.** `start_rip` must name the disc that is in (its MusicBrainz disc ID), and stage inside an allowed root or the spool.
  - Its `reading` is the Drive's read settings and usual rates, which become the Rip's `RipOptions` (`ripping::options`): the speed to ask for, the percent of the usual rate and the bands, and the lower limit. A setting the Agent can't use (a speed from a newer server, a percent out of range) is left at its default with a warning, and a server too old to send `reading` gets the defaults: `max`, and 4× with no history. The rip log's head says what it read with (`Read speed:`, `Slow passes:`).
  - It rips with `rip::spawn` into `(Checksummer, (Md5s, Encoder))`, while `Databases::lookup` runs.
  - It sends `rip_progress` at most once a second.
  - When the Rip ends: on success it verifies, writes the cue sheet and log, and sends the `rip` report. A cancelled or failed Rip removes what it staged and sends `rip_ended`.
- **Reports wait for receipts.** A report is kept until the receipt says `recorded` or `refused`. It is sent again after every welcome, and 30 seconds after a `failed`. A `rip_ended` is kept until a connection takes it.
- **Detect again**. `detect_drive` probes the Drive with the native engine on a blocking thread (`DiscSource::detect`: the C2 pointers, the accurate stream and the cache, timed anew), whatever its engine, sends the result as `drive_features` and answers succeeded. It is refused while the Drive rips or opens a disc, and without one, as `eject` is; the Actor waits meanwhile, so nothing else opens the Drive. `FakeDiscs::insert_native` puts a fake disc in a simulated drive read by the native engine, for the Ripper's tests of all this.
- **Trays.** `eject` and `load` are `CDROMEJECT` and `CDROMCLOSETRAY`. The Agent refuses them while the Drive rips, and refuses `eject` while a disc that went in is still being opened. A drive's refusal (`EBUSY`, no motorised tray) is the answer's message, which the server passes to the User.
- **The device is open only while a disc is opened or ripped**. Linux's CD-ROM driver refuses `CDROMEJECT` (`EBUSY`) while another fd has the device open, and locks the door while it is open (`CDO_LOCK`), so a held reader stopped Eject and the drive's own button too. So the TOC and codes are read when a disc goes in and the reader is closed again; a Rip opens the disc afresh (checking its disc ID is still the one asked for) and closes it when it ends. A successful eject reports the disc gone at once. `FakeDiscs` refuses to eject a device a reader holds, as the driver does, so the Ripper's tests catch a held device.
- **Tests.** `ripping.rs`'s tests rip two fake discs at once, check that reports wait for receipts, and check that cancelling removes what was staged. The server's `tests/holdings.rs` runs the whole flow.

**The fake reader** (`disc/fake.rs`) plays a disc from a WAV holding the whole disc from sector 0 (16-bit stereo at 44.1 kHz) and a single-file cue sheet. The cue sheet supplies the tracks, `INDEX 00` pregaps, `FLAGS PRE`, `CATALOG` and `ISRC`, `MODE1/2352` for a data track, and CD-TEXT from `TITLE`, `PERFORMER` and `SONGWRITER` (the disc's before the first `TRACK`, a track's after it). The lead-out is the WAV's length rounded up to a sector. Faults are counted per sector, by the number of times that sector has been read since the disc was opened:

```toml
[drives.fake_disc]
cue = "/path/to/disc.cue"   # FILE in it is relative to the cue sheet
read_offset = 6             # the fake drive's offset; set the Drive's to match
# Sectors 1000-1009 fail twice, then read; 2000 always returns garbage, flagged in C2.
errors = [{ start = 1000, count = 10, times = 2 }, { start = 2000, kind = "c2" }]
# Sectors 500-539 come back 3 samples early on their first read only.
jitter = [{ start = 500, count = 40, shift = -3, times = 1 }]
```

The errors without `times` fail every read; their `kind` is `unreadable` (zeros, reported as a problem), `c2`, or `reread` (right, but counted as a retry and taking ten reads' time, as a reader rereading a dirty sector). A fake reads instantly unless it has a `speed`, `{ times = 8.0, ignores = 1 }`: its reads then say how long they would have taken at that speed at the start of the disc, faster further out, at half speed until it has been asked for a speed more than `ignores` times. The tests build the same `FakeDisc` and generate their discs in a temporary directory as noise (`disc::fake::tests::Fixture`). Their end-to-end rip tests in `rip.rs` check five things: the result is bit-exact against the WAV for several read offsets; it stays exact under jitter and recoverable errors; unrecoverable errors are reported per track at their positions; cancelling stops the rip; and only a pass that is slow with clean reads asks for the speed again, reading on where it stopped: against the Drive's usual rate where it has one (a pass at half of it asks again though the lower limit alone wouldn't), else against the lower limit.

**Locally**, with the fake Drives beside it:

```bash
scripts/fake_disc.py /tmp/disc --tracks 4 --seconds 10 --htoa 2 --cd-text
DISCURATOR_AGENT_FAKE_DISC=/tmp/disc/disc.cue DISCURATOR_AGENT_DRIVES=drives.json \
  DISCURATOR_AGENT_SERVER=http://127.0.0.1:8080 DISCURATOR_AGENT_TOKEN=dsa_… cargo run -p discurator-agent
```

The fake disc is in its Drive (`device`, `/dev/sr0` by default, which the fake Drives must have) from the start, and the Rip sessions report it like a real one. `eject` takes it out until `load`. A fake disc the agent can't open stops it with status 78.

## Checksums and Verdicts

Every Rip is checked against AccurateRip and the CUETools database (CTDB) and gets a Verdict (`GLOSSARY.md`). Three modules do it, each with module docs that are the reference: `checksums.rs` (the maths), `databases.rs` (the lookups) and `verify.rs` (matching and the Verdict). The Verdict rule and the report's types are in the protocol crate (`crates/protocol/src/rips.rs`), so the server can apply the rule too.

A Rip session uses them like this:

```rust
let lookups = tokio::spawn(async move { databases.lookup(&toc).await }); // while the disc is read
let handle = rip::spawn(reader, plan, (Checksummer::new(&toc), encoder));
let finished = handle.finish().await;
let verification = verify::verify(&finished.output.0.finish(), &lookups.await?);
```

**Checksums.** For each track, from its audio as ripped (the read offset applied): AccurateRip v1 and v2, and CTDB's CRC32. AccurateRip leaves out the disc's first 2939 samples (five sectors but one) and its last 2940 (five sectors); CTDB its first ten sectors and its last ten plus the disc's length modulo ten sectors. The maths follows riprip (WTFPL) and the edges CUETools; the tests reproduce CUETools' own test vectors, over the same `System.Random` noise. The disc IDs and lookup URLs are cdtoc's: data tracks count as CUETools counts them, and a CD-Extra's audio ends 11400 sectors before its data track.

**Other pressings.** Pressings of a disc can differ by a constant shift. When a database has checksums for a track but none is the rip's, AccurateRip v1 and CTDB's CRC32 are tried at every shift within ±2939 samples (CUETools' range), from the first and last few thousand samples of each track that `Checksummer` keeps, so the disc's audio isn't held. A shift past a track's end takes samples from the next track, so it is only tried when that one was ripped too. CTDB's parity and its entries' own offsets aren't used. **AccurateRip v2 at a shift**: v2 isn't linear in the multipliers, so it can't be shifted from a track's ends. Most AccurateRip submissions of the last decade are v2, though, so once CTDB's matches or AccurateRip v1's have found a shift, `verify::verify_with` works out v2 there (the two shifts most tracks matched at, at most) for each track AccurateRip has but didn't match as ripped (`DiscChecksums::accuraterip_v2_at`). That needs the track's whole audio, which is read again: an Imported Rip's check has it decoded already (`check.rs`), and a fresh Rip reads its FLAC files back from the staging folder after the read, on a blocking thread (`ripping.rs`: `verified`). A track whose file can't be read back is logged and checked without it. A v2 match makes the track Matched at that offset, its confidence both versions' there together. `read-disc` checks without it. The Verdict rule doesn't change. Rips from an Agent without this keep what they had: an Imported Rip is checked again with `POST /api/holdings/{id}/check-rips`.

**Lookups.** `Databases::lookup` asks both at once, through reqwest with rustls (ring and the webpki roots, no OpenSSL), a 10-second connect and 30-second total timeout, and the User-Agent `discurator-agent/<version>`. `Endpoints` has the base URLs (`https://www.accuraterip.com/`, `https://db.cue.tools/`). Each answer is `Found` (each track's checksums with their confidence), `NotFound` (AccurateRip's 404, or CTDB with no entries), or `Failed` with why (no network, a timeout, an HTTP error, an answer that doesn't parse). None of them fails the Rip.

**Matching.** A track matches a database when the database has one of its checksums, as ripped or shifted. Its confidence is how many rips agree (both AccurateRip versions together); one is enough, unless everything else speaks against it (the Verdict, below). A shifted match records its `offset`, the samples later the database's pressing has the track. A database that has checksums for the track but not this one is `mismatched`; one with nothing for it is `absent`.

**The Verdict** is each track's first (`Verdict::of_track`), and the Rip's is its worst track's (`Verdict::of`), so the two can't disagree. A track is:

- **Accurate** when it matched AccurateRip or CTDB. Unrecoverable errors don't matter then, with one exception: it is Suspect when it wasn't clean, the other database has it with other checksums (`mismatched`), and the match has a confidence of 1 or 2. All three must hold: a rare disc may have one other rip, which confirms a clean track, or one no database contradicts.
- **Suspect**, if it didn't match and: is mismatched by either database; or wasn't clean (`TrackReport::problems` not empty; a `test_crc` that differs from `copy_crc` because rereading fixed it is fine); or might be in a database whose lookup failed.
- **Secure** otherwise: in neither database, and clean.

So a disc the databases only have some tracks of is Secure when the rest rip clean, and Accurate only when all match. A failed lookup is not a miss: a clean rip that a database might have contradicted waits for the User as Suspect, unless the other database confirms every track. Looking the disc up again later can raise it, since the report keeps the checksums.

**The report** is a `RipVerification`, the JSON the server receives as the `verification` of a `rip` message and stores with the Rip (`docs/agents/rewrite/rips.md`; the Rip session sends it):

```json
{"verdict": "accurate",
 "accuraterip": {"status": "found"},
 "ctdb": {"status": "failed", "message": "CTDB didn't answer in time"},
 "tracks": [{"number": 1,
             "checksums": {"accuraterip_v1": 676316933, "accuraterip_v2": 3698850219, "ctdb": 19088743},
             "verdict": "accurate",
             "clean": true,
             "accuraterip": {"status": "matched", "confidence": 19, "offset": 0},
             "ctdb": {"status": "absent"}}]}
```

`accuraterip` and `ctdb` at the top are `found`, `not_found` or `failed` with a `message`; per track they are `matched` (`confidence`, `offset`), `mismatched` or `absent`. Checksums are plain numbers (u32); logs show them as eight hex digits. A track's `verdict` is worked out whenever the JSON is read (`RipVerification`'s `From<RipEvidence>`), whatever the JSON says, so evidence from an older Agent, or stored before the rules last changed, has one too, and no Rip has one by an old rule. After changing evidence in code, call `RipVerification::judge`. A change to the rule needs a migration that judges the stored Rips again (`docs/agents/rewrite/rips.md`).

**Tests** never reach the real databases: `databases::tests::FakeDatabases` serves recorded or constructed answers on `127.0.0.1`, and `verify.rs`'s tests rip fake discs into it for every Verdict. One test looks up a real disc (Bloc Party's Silent Alarm, from a TOC built by hand) and is `#[ignore]`d:

```bash
cargo test -p discurator-agent --lib a_well_known_disc_is_in_both_databases -- --ignored --nocapture
```

## The service

`packaging/` holds the files the RPM installs:

- `discurator-agent.service`: the systemd unit.
- `discurator-agent.sysusers`: the `discurator-agent` system user, in the `cdrom` group so it can read `/dev/srN` once the agent rips.
- `discurator-agent.modules-load`: loads `sr_mod` at boot (`/usr/lib/modules-load.d/discurator-agent.conf`), for the unit's device policy, below.
- `config.toml`: the example configuration.

The unit's behaviour:

- **Notify.** It is `Type=notify`. The agent tells systemd it is ready, keeps a status line (connected, retrying, refused) for `systemctl status`, and says when it is stopping (`crates/agent/src/notify.rs`, a datagram to `$NOTIFY_SOCKET` with no library).
- **Shutdown.** On SIGTERM it closes the WebSocket normally and exits 0.
- **Restarts.** It restarts on failure, and the RPM's upgrade scriptlet restarts it after an update.
- **Logs.** They go to stderr, without colour when it isn't a terminal, so they land in the journal: `journalctl -u discurator-agent`.

The unit is hardened. `systemd-analyze security discurator-agent` scores it 1.5 OK (2.0 before `ProtectHome=`, `DevicePolicy=` and the `@privileged`/`@resources` filter). The pieces:

- **Files.** `ProtectSystem=strict` makes the whole file system read-only to the agent except its state directory, `/var/lib/discurator-agent` (`StateDirectory=`, for the spool), and `ProtectHome=yes` hides `/home`, `/root` and `/run/user`. Library roots get write access with drop-ins (below).
- **Devices.** `DevicePolicy=closed` leaves only the pseudo-devices every service gets (`/dev/null`, `/dev/zero`, `/dev/urandom`, …), and `DeviceAllow=block-sr rw` adds the optical drives, `/dev/srN`, which the native engine opens read-only; `rw` stays until eject and load are shown to work with `r` on a ripping machine. That is a cgroup filter by device number, on top of the nodes' own permissions: the agent still needs the `cdrom` group to open them. systemd turns `block-sr` into the sr driver's number (11) from `/proc/devices` when the service starts, so `sr_mod` must be loaded by then, or the agent can't open any drive until it is restarted: opening one fails with `EPERM`, and systemd only says so at debug level (`Device allow list pattern "sr" did not match anything.`). The RPM's modules-load file loads it at boot. A drive plugged in later (USB) has the same number, so it works without a restart. `/dev/sg*` is not allowed: the native engine sends its SCSI commands through `/dev/srN`, where the kernel filters them, and `/dev/sg*` would skip that filter for little gain on audio.
- **System calls.** `SystemCallFilter=@system-service`, less `@privileged` and `@resources` (`chown`, `setuid`, `setrlimit`, `sched_setaffinity`, …), and only native ones; anything else fails with `EPERM`.
- **The rest** is the usual set: no capabilities, `NoNewPrivileges`, restricted address families (IP, Unix and netlink), no namespaces, `MemoryDenyWriteExecute`, `ProtectProc=invisible`, and the kernel, clock and hostname protections.

**Library roots need write access too.** Give each of `allowed_library_roots` a `ReadWritePaths=` line in a drop-in:

```bash
sudo systemctl edit discurator-agent
```

```ini
[Service]
ReadWritePaths=/srv/music
```

**A library root under `/home`** needs the home directories back, since `ProtectHome=yes` hides them. Make them an empty tmpfs and bind just the root into it:

```ini
[Service]
ProtectHome=tmpfs
BindPaths=/home/alice/Music
```

The bind mount is writable. Only the root is visible under `/home`, and the directories above it are made by systemd, so a home directory that is mode 0700 doesn't stop the agent from reaching it. The root itself still needs Unix permission for the agent's user, as below. `ReadWritePaths=` alone doesn't work under `/home`, because `ProtectHome=yes` hides what it would make writable. `ProtectHome=read-only` with `ReadWritePaths=` shows every home directory to the agent, and still fails when the home directory is mode 0700, as Fedora makes them.

**The agent's user needs Unix permission as well.** The sandbox only takes write access away: `discurator-agent` still needs permission to write in each root. A library that people share is usually owned by a group and setgid (`drwxrwsr-x alice:media`), so put the user in that group, then restart the service:

- **A local group**, in `/etc/group`: `sudo usermod -aG media discurator-agent`.
- **A group from a directory service** (FreeIPA, LDAP, AD), resolved through SSSD: `usermod` can't add a local system user to it, and the directory can't hold one. Give the unit the group instead, in the same drop-in as `ReadWritePaths=`:

  ```ini
  [Service]
  ReadWritePaths=/srv/music
  SupplementaryGroups=media
  ```

  systemd looks the group up through NSS when the service starts, so SSSD's groups work. `SupplementaryGroups=` in a drop-in adds to the unit's `cdrom` rather than replacing it. It works for a local group too.

**The umask** is `0002` (the unit's `UMask=`), so what the agent writes stays writable by its group. In a setgid directory that is the library's group, and the people who share the library can retag and edit what the agent puts there. Anywhere else it is the agent's own group, `discurator-agent`, which only the agent is in, so nobody else gets anything. The unit once had `UMask=0022`, which left the agent's files read-only to everyone else; installs pick up `0002` when they upgrade, and a drop-in with `UMask=0022` keeps the old behaviour. Files already written keep their modes: `chmod -R g+w` the albums the agent should retag or rename later, files as well as directories.

**Over NFS**, the group works when the server checks the groups the client sends, as it does with `sec=sys` (AUTH_SYS), the default. Root squashing doesn't matter, since the agent isn't root. Two setups ignore the client's groups:

- **`rpc.mountd --manage-gids`** (`manage-gids=y` in the server's `/etc/nfs.conf`): the server looks up the UID's groups itself, and doesn't know the client's local `discurator-agent`.
- **Kerberos** (`sec=krb5`, `krb5i`, `krb5p`): the server takes the user from a Kerberos ticket and looks up its groups itself.

When the server ignores the client's groups, either give the agent's UID an ACL on the server, such as `setfacl -R -m u:<uid>:rwX -m d:u:<uid>:rwX <root>` (with `id -u discurator-agent` from the agent's machine, since the server sees only the number), or run the agent as a directory-service user who is in the library's group: `User=<user>` in the drop-in. The unit's `Group=discurator-agent` stays, so the agent can still read its configuration and token, and systemd hands the state directory to the new user. Under Kerberos, that user also needs a ticket the NFS client can use, such as one from a keytab through gssproxy, and the ACL doesn't help.

**Check the permission** with the user, groups and umask the service will have, before starting it:

```bash
sudo systemd-run --wait --pipe --collect -p User=discurator-agent -p Group=discurator-agent -p SupplementaryGroups=media -p UMask=0002 sh -c 'id; touch /srv/music/.write-test && ls -l /srv/music/.write-test && rm /srv/music/.write-test'
```

`id` should list the group, and the file should be `-rw-rw-r-- discurator-agent media`. The check runs outside the unit's sandbox, so it covers Unix and NFS permission but not `ReadWritePaths=`. It passed on a FreeIPA group over NFS. `packaging/rpm/smoke-test.sh` makes the same check in CI, with a group that only `nss_wrapper` knows, through `setpriv` rather than systemd, since its container has no systemd running.

At startup the agent checks every root and warns about one it can't write to (`config::check_root`). It names the `ReadWritePaths=` line a read-only root needs, or the `ProtectHome=` drop-in for one under `/home`, or says the root doesn't exist. When the permissions are what stops it, it names the directory's group, looked up through NSS, and what fits: `usermod -aG` or `SupplementaryGroups=` when the agent's user isn't in the group, `chmod g+w` when the group may not write, `chown` or `chgrp` when the group is root's, and the NFS fallbacks above when the user is in a group that may write and is still refused.

**Jobs** run in the library roots and nowhere else. The agent checks each operation's paths against the roots when it gets to it, with symlinks resolved, so a link swapped in since the server planned it is refused. The check isn't anchored to the files it then opens: a link swapped in while the operation itself runs isn't caught, so nothing else should rewrite a library's tree during a job (see "Planner and jobs" in `docs/agents/rewrite.md`). Files are written beside where they go under a short temporary name (`.dsc-<random>.tmp`) and renamed into place, and files moved to a library's trash go to `.discurator-trash/` in its root: both need the same write access as the library. A job runs on a thread of its own, one at a time; stopping the service lets the operation in progress finish first. The protocol's `jobs` module and "Planner and jobs" in `docs/agents/rewrite.md` describe the rest.

## The RPM

`packaging/rpm/discurator-agent.spec` builds one `discurator-agent-<version>-2.x86_64.rpm` for every EL and Fedora release the agent supports: EL 9 and 10, and Fedora 44 and 45. As for the DEB (below), the agent links only glibc, and a program runs on its build's glibc and newer ones, so it's built on the oldest, EL9's 2.34. EL9's and Fedora's Rust may be older than the toolchain `rust-toolchain.toml` pins, so the spec builds with rustup's `cargo` from the `PATH`, which installs the pinned toolchain on first use, and cargo downloads the crates. That works with `rpmbuild` but not in mock or COPR, which build offline. Nothing builds it there yet; vendoring the crates into a second source tarball would make it work.

It builds without the agent's `fixtures` feature: the encoders that make the tests' audio files and the synthetic library tree (`src/fixtures/`, `examples/synthetic_library.rs`) are only for tests and dev servers, and never ship.

**Versions.** The package's version is `packaging/version.sh rpm`, from the workspace version in `Cargo.toml` (`rewrite/versions.md`):

- **A development version** (`1.0.0-dev`) is `1.0.0~dev.<commits>.g<hash>`. `~` sorts before `1.0.0`, and the number of commits only grows along `dev`, so every dev build upgrades the one before, and 1.0.0 upgrades them all. It also sorts above the `0.0.0^dev.<n>` builds published before the version was set, and the smoke test checks that.
- **A release version** (`1.0.0`) is exactly that.

**The release tag** is a plain `2`, with no `%{?dist}`, since the RPM isn't for one release. Until 1.10.0 it was built on each release, as `1.fc44`, `1.fc45`, `1.el9` and `1.el10`. A newer version upgrades those whatever its tag is, but at the same version rpm sorts `1` below `1.fc44`, and `2` above it. So the one RPM upgrades every earlier one, and it must never go back to `1`. The smoke test compares it with each.

The agent reports the same version in its SemVer spelling, `1.0.0-dev.<commits>+g<hash>` (`packaging/version.sh`), in `discurator-agent --version` and the `hello`'s `agent_version`: the spec builds it with `DISCURATOR_VERSION`, like the server's.

**The same everywhere**. Nothing in the spec depends on where it's built, and neither EL needs EPEL or CRB, to build it or to install it. `%pre` makes the user and group before the files that name them go in: EL9's rpm (4.16) doesn't make users from `sysusers.d` files, and EL10's makes them only after the files are in, through systemd's file trigger, so `/etc/discurator-agent` would be root's. It's written out, saying what `packaging/discurator-agent.sysusers` says, because systemd's macro for it (`%sysusers_create_compat`) expands to nothing on Fedora: change the two together. The unit verifies unchanged on systemd 252, 257, 259 and 262.

**A new release of Fedora or EL** needs a test, not a build. Add it to `releases` in `packaging/rpm/test-releases.sh`, then to the guide. Take an old one out of the same places. When EL9's support ends (2032), build on the next oldest.

**Building one.** `packaging/rpm/build.sh [<dir>]` builds the RPM from the checkout into `dist/`, including uncommitted changes to tracked files. It needs EL or Fedora with `git rpm-build gcc systemd-rpm-macros` and rustup. An RPM built on a newer release than EL9 may need that release's glibc, so build on EL9 for the others. From macOS, in a container:

```bash
docker run --rm -v "$PWD:/src" -w /src almalinux:9 sh -c '
  dnf install -y -q git rpm-build gcc systemd-rpm-macros &&
  curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain none &&
  . ~/.cargo/env && git config --global --add safe.directory /src &&
  packaging/rpm/build.sh /src/dist'
```

In a git worktree, also mount the main repository's `.git` at its own path, since the worktree's `.git` file points there.

**Testing it.** `packaging/rpm/smoke-test.sh <rpm> <rpm-version> <version>`, as root in a fresh container of a release, installs, upgrades and removes it. `packaging/installed-test.sh`, which the DEB's smoke test runs too, checks the files, their permissions, the user and its groups, the unit (`systemd-analyze verify`), and `--version` run as the service user. For the upgrades it repacks the RPM as it was called before 1.10.0 (`-1.fc44`): once at the same version, and once as 0.0.1 with another `config.toml`. The edited configuration, the token, the user and the enabled service stay. What it installs from the mirrors, it tries up to five times (`packaging/rpm/dnf-install.sh`): they don't answer now and then.

Fedora 45's `rpm -U` refuses a package that isn't signed, such as one you built. `dnf install ./<file>` takes it.

`packaging/rpm/test-releases.sh <rpm> <rpm-version> <version>` runs that in a container of each release at once, with buildah. No container there runs systemd, so to try the service itself, start one with it as PID 1: `podman run -d --systemd=always --name try <image> sh -c 'dnf install -y systemd && exec /sbin/init'`, then `podman exec -it try bash`.

**Its documentation** is `packaging/doc/README.md`, for whoever runs the Agent, and not this page. The DEB installs the same. The packages are published as they are built, so nothing in them may name a private host: both smoke tests look for one, in every file and in the package's metadata.

## The DEB

`packaging/deb/` builds one `discurator-agent_<version>_amd64.deb` for every Debian and Ubuntu release the agent supports: Debian 12 and 13, and Ubuntu 22.04, 24.04 and 26.04 LTS. The agent links only glibc, and a program runs on its build's glibc and newer ones, so it's built on the oldest, Ubuntu 22.04's 2.35. When 22.04's support ends (spring 2027), take it out of `packaging/deb/test-releases.sh` and the guide, and build on the next oldest. It's amd64 only for now, as the RPM is x86_64 only.

**What it is.** An ordinary debhelper package: `packaging/deb/debian/`, which `packaging/deb/build.sh [<dir>]` puts in the source tree with a `changelog` and `copyright` it writes, then `dpkg-buildpackage`. Like the RPM's, the build uses rustup's `cargo` and downloads the crates. The unit, the sysusers file, the `modules-load.d` file and the example configuration are the RPM's own files, in the same places. Its version is `packaging/version.sh deb`, spelled as the RPM's: dpkg sorts `~` first too, so releases upgrade dev builds.

**What Debian does its own way:**
- **The configuration and the token file are conffiles.** An upgrade keeps an edited one. When the packaged file has changed as well, dpkg asks which to keep, or, told `--force-confold`, keeps the edited one and puts the new one beside it as `.dpkg-dist`. They're packaged as `root:root`, since the agent's group isn't in the package, and `postinst` gives them the group, but only while they still have the owner and mode they came with, so an admin's own stay.
- **`remove` keeps them, and the state directory** (`/var/lib/discurator-agent`, the spool). **`purge` removes all of that,** and the unit's links. Neither removes the user, which may own files in the libraries, nor a drop-in the admin made with `systemctl edit`.
- **It isn't enabled or started when it's installed,** unlike most Debian services: without its server and token it can't run. An upgrade restarts it if it's running, and removing it stops it.

**Building one,** on Debian or Ubuntu with `build-essential debhelper git` and rustup:

```bash
packaging/deb/build.sh dist
```

In a container, a git worktree needs the main repository's `.git` mounted too, as for the RPM.

**Testing it.** `packaging/deb/smoke-test.sh <deb> <deb-version> <version>`, as root in a fresh container of a release, installs, upgrades, removes and purges it. `packaging/installed-test.sh`, which the RPM's smoke test runs too, checks what's installed. For the upgrades it repacks the DEB as version 0.0.1, once with another `config.toml`.

```bash
docker run --rm -v "$PWD:/src" debian:13 /src/packaging/deb/smoke-test.sh \
  /src/dist/discurator-agent_<version>_amd64.deb <version> "$(packaging/version.sh)"
```

None of that runs systemd. To see the service itself start, restart on an upgrade and stop on removal, use a container that does: podman runs one as it is, from an image with `systemd` installed (`podman run -d --systemd=always <image> /sbin/init`).

## Installing it

The docs site's `docs/guide/agent/` is the procedure an admin follows: registering the Agent, the repository file (dnf's with `gpgcheck=1` and `repo_gpgcheck=1`: the repository signs both the RPM and its metadata; apt's with the key in it), `dnf install` or `apt install`, the token file and `config.toml`, the drop-in with `ReadWritePaths=` and the library's group, and starting the service. The two `registry-install.sh` scripts (`packaging/rpm/`, `packaging/deb/`) and `packaging/connect-test.sh` do the same steps when the published packages are checked, so change them together. An edited configuration or token file stays behind as `.rpmsave` after `dnf remove`, and as it is after `apt remove`.

**Running it by hand** as the service user, outside systemd, for debugging:

```bash
sudo runuser -u discurator-agent -- discurator-agent
```
