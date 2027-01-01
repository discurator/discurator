# The native ripping engine: MMC and SG_IO facts

The facts the native engine (`crates/drive`) is built on, gathered while planning it, on 2026-11-27, with their sources. Nothing here is tested on hardware yet: each issue's "Done when" does that on the user's drives. **Clean room:** never read or translate GPL code (libcdio, redumper, whipper, CDEmu and the like). Their documented behaviour is fine, and riprip (WTFPL) may be consulted freely.


## The crate (`crates/drive`)

`discurator-drive` is the engine's drive: its module docs are the reference.

- `Transport` sends one CDB and says how many bytes came back and how long the drive took. `SgIo` is Linux's (`cfg(target_os = "linux")`): `/dev/srN` opened read-only and blocking, with every SG_IO status checked (`info`, `host_status`, `driver_status`, then the SCSI status and its sense). The read speed is `Transport::select_speed`, Linux's `CDROM_SELECT_SPEED`.
- `mmc` has each command as a builder and a parser (`mmc::Command`), unit-tested on the MMC drafts' byte layouts. `Drive` sends them, reading READ TOC's answers header first.
- `sim` is the simulated drive: `SimDrive` answers the same CDBs from a `SimDisc` built in code, under a `Profile` (the cache and read-ahead, FUA, C2 honest, false or late, C2 and subchannel swapped, a lagging subchannel, bad Q frames, failing and garbage sectors, ignored speeds, refused commands, the accurate-stream bit, overread), in modelled time (`SimDrive::clock`). Its clones share one drive, so a test can hand one to a reader and look through another (`disc_reads`, `commands`, `cached`). `subcode` decodes the Q channel and checks its CRC.
- Everything but `SgIo` builds on macOS, so `cargo test -p discurator-drive` runs there. Check the Linux code in CI's `rust` job, or in a Linux container (a Fedora image with rustup's toolchain, `CARGO_TARGET_DIR` on a volume of its own so it doesn't share the Mac's `target/`).
- **On a real drive**, from a checkout on the ripping machine with a disc in:

  ```bash
  DISCURATOR_DRIVE=/dev/sr0 cargo test -p discurator-drive --test real_drive -- --ignored --nocapture
  ```

  It prints INQUIRY, the serial number, the capabilities page, the CD Read feature, the TOC and the sessions. It needs no libcdio.

## Linux: SG_IO on `/dev/srN`

- **The command filter checks only the opcode** (`scsi_cmd_allowed()` in `drivers/scsi/scsi_ioctl.c`). FUA and the CDB's other bits are never looked at. Without `CAP_SYS_RAWIO`, which the unit's empty `CapabilityBoundingSet=` removes:
  - **A read-only fd may send:** READ CD (BEh), READ CD MSF (B9h), READ TOC/PMA/ATIP (43h), READ SUB-CHANNEL (42h), GET CONFIGURATION (46h), GET EVENT STATUS NOTIFICATION, READ DISC INFORMATION, GET PERFORMANCE, INQUIRY, TEST UNIT READY, MODE SENSE(6/10), READ(6/10/12/16), READ BUFFER.
  - **Only a write fd may send:** SET CD SPEED (BBh), SET STREAMING, MODE SELECT, PREVENT/ALLOW MEDIUM REMOVAL, SET READ AHEAD.
  - **Never:** vendor opcodes (Plextor D8h, MediaTek F1h, and so on).
  - https://github.com/torvalds/linux/blob/master/drivers/scsi/scsi_ioctl.c
- **SG_IO works on `/dev/srN`.** `sr_block_ioctl()` passes ioctls the CD-ROM layer doesn't know to `scsi_ioctl()`. https://github.com/torvalds/linux/blob/master/drivers/scsi/sr.c
- **The read speed:** `CDROM_SELECT_SPEED` works on a read-only fd and sends SET CD SPEED with `speed × 177` kB/s, or 0xFFFF for 0 (`sr_select_speed()` in `sr_ioctl.c`). Raw SET CD SPEED over SG_IO needs a write fd.
- **Opening:**
  - A blocking open locks the tray (`CDO_LOCK`, on by default) until it is closed, which is what the Agent wants during a Rip.
  - A read-write open of a pressed CD fails with `EROFS` unless it adds `O_NONBLOCK`.
  - https://github.com/torvalds/linux/blob/master/drivers/cdrom/cdrom.c
- **`/dev/sgN` opened read-write skips the filter altogether** (`sg.c`), vendor opcodes included. That's why redumper uses sg. The engine doesn't: it would need a wider sandbox, for little gain on audio.
- **systemd's `DeviceAllow`** checks only the access mode when a node is opened, never the ioctls or opcodes. So `block-sr r` is enough for a read-only open.
- **The kernel's own polling** (GET EVENT STATUS, TEST UNIT READY) interleaves with our commands. That's harmless, but a timing measurement can catch it, so time several reads and take the median.

## READ CD (BEh)

From the MMC-3 draft (r10g), CDB of 12 bytes:

| Byte | |
|---|---|
| 1, bits 4–2 | Expected sector type: 001b = CD-DA |
| 2–5 | Starting LBA |
| 6–8 | Transfer length, in sectors |
| 9 | Main channel: 10h = user data (2352 bytes of audio). Error field bits 2–1: 01b = C2 error bits (294 bytes, one per audio byte), 10b = C2 bits plus the block error byte and a pad (296). Use 294: where the block error byte sits is ambiguous. |
| 10, bits 2–0 | Subchannel: 000b none, 001b raw P-W (96 bytes, interleaved), 010b formatted Q (16 bytes), 100b R-W |

- The spec returns each sector as audio, then C2, then subchannel.
- **Drives differ:**
  - many LG, ASUS and MediaTek drives return audio, subchannel, then C2;
  - Plextor's C2 comes a sector late;
  - some drives give C2 only on data sectors.

  Detect the order with one read asking for both on a clean sector: the layout whose Q CRC is valid is the drive's. These are facts from redumper's drive database, https://github.com/superg/redumper.
- A drive without C2 support returns zeros in the C2 field, so zeros prove nothing.
- Some drives' formatted Q (010b) replaces MCN and ISRC frames with made-up positions, so read raw P-W and decode Q ourselves.

## MODE SENSE(10) page 2Ah, and GET CONFIGURATION

- Page 2A, byte 5:
  - bit 0: CD-DA commands supported;
  - bit 1: CD-DA stream is accurate;
  - bit 4: C2 pointers supported.
- Bytes 12–13 are the buffer size in KB. That is **not** the audio cache: don't use it.
- The speed bytes (8–9, 14–15) are obsolete in later MMC, though the native reader reads them for its log. GET PERFORMANCE is the current way to read speeds.
- GET CONFIGURATION feature 1Eh (CD Read): the C2 flag and CD-TEXT support. https://www.t10.org/drafts.htm (MMC-3 r10g, MMC-5)

## The drive's cache

- **No command empties it on every drive.**
  - MODE SELECT's caching page (08h, RCD) and SET READ AHEAD are ignored or refused for audio on most drives, by another ripper's author's published tests. Both need a write fd anyway.
  - **READ(12) with FUA set and transfer length 0** empties the audio cache on some Plextors, and perhaps other drives. dBpoweramp offers it for "certain Plextor drives", and redumper sends it before every reread. It is read-safe for the kernel's filter. **Keep it only when timing proves it worked.** https://forum.dbpoweramp.com/forum/other-topics/developers-corner/29765-plextor-fua-command
- **What rippers do:**

  | Ripper | How it defeats the cache |
  |---|---|
  | EAC | reads more than the cache elsewhere ("Drive caches audio data"), detected by timing ("Detect read features") |
  | dBpoweramp | reads elsewhere, 1 MB by default, and optionally FUA |
  | riprip | reads the cache's size (4 MiB in its drive list) outside the track once per track, and never rereads a sector straight after reading it |
  | whipper | leaves it to the library it reads with |

  Sources: https://exactaudiocopy.de/extraction-technology/, https://dbpoweramp.com/Help/dMC/CDadvanced, https://github.com/Blobfolio/riprip
- **Sizes:** audio caches as small as 4 KB and as large as several MB have been reported. No public database records them. riprip's `skel/drive-cache.txt` (WTFPL) is the nearest, and every entry is 4 MiB, from spec sheets.
- **Detecting:** a reread the cache answers comes back in a few milliseconds; one from the disc costs a seek and up to a rotation. Grow a run of sectors read and reread its first until the reread costs a seek. That run is about the cache's size. Over USB, timing is noisier: measure several times.

## Q subchannel

From ECMA-130 and MMC-3; `disc/subchannel.rs` already decodes it.

- Q is bit 6 of each of the 96 raw P-W bytes, most significant bit first: 12 bytes.
- Byte 0 holds the control and the ADR.
  - **ADR 1** (about 90% of frames): track, index, the time within the track (counting down to INDEX 01 during a pregap, so one good frame there gives the pregap's length), a zero, and the absolute time.
  - **ADR 2:** the MCN, 13 BCD digits.
  - **ADR 3:** the ISRC, five 6-bit characters, then seven BCD digits.
  - ADR 2 and ADR 3 each appear in at least one frame in a hundred.
- The CRC-16 is polynomial 0x1021 over bytes 0–9, **stored inverted**.
- Always check the absolute time against the sector asked for: some drives return Q a few sectors off.
- **READ SUB-CHANNEL (42h)** formats 02h (MCN) and 03h (ISRC) answer with a valid bit (MCVAL, TCVAL) and ASCII digits. The spec lets them come "from the last appropriate sector" any read passed, and users report drives giving a wrong or missing ISRC that another drive reads right. That is why reading them from raw Q as well is worth adding.
- EAC's gap detection methods A, B and C aren't documented; cdrdao scans the whole subchannel.

## CD-TEXT

- READ TOC/PMA/ATIP format 5 returns packs of 18 bytes: type, track, sequence, block and character position, 12 bytes of text, and a CRC-16.
- The types used are 0x80 title, 0x81 performer, 0x82 songwriter, 0x83 composer, and 0x8F size information (the character set, the languages).
- Text runs across packs, NUL-terminated per track. A tab means "the same as the previous track".
- Block 0 is the first language.
- Character sets: ISO 8859-1, ASCII, MS-JIS.

## Testing without many drives

- `scsi_debug` and QEMU can't emulate an audio CD: no READ CD for CD-DA, C2 or subchannel.
- **CDEmu** (GPL, out-of-tree `vhba` module) gives a real `/dev/srN` with CD-DA, raw and formatted Q, and READ SUB-CHANNEL from images. It can't inject audio errors, its C2 is always zero, and it has no cache. As an external fixture it wouldn't make our code GPL, but CI would need root and DKMS.
- **LIO's TCMU** with `tcm_loop` passes every CDB to a userspace handler, so a Rust handler could appear as a real drive with any quirk. Nobody is known to do it for MMC.
- What others do: unit tests on pure functions, a transport trait at the SG_IO seam with fakes behind it, and a probe command for real drives. That is the engine's plan too: the simulated drive and `read-disc --probe`.

## Crates and licences (crates.io, 2026-11-27)

| Crate | What | Licence | State |
|---|---|---|---|
| riprip | SG_IO, MMC, C2 rereading | WTFPL | not on crates.io, active |
| `cdtoc` | already the Agent's | WTFPL | active |
| `scsir` | SCSI commands | MIT/Apache | small |
| `cd-da-reader` | CD-DA reading | MIT | no C2, no cache |
| `sg` | SG_IO wrapper | Apache | stale since 2018 |
| `libcdio-sys` | libcdio bindings | GPL | what we remove |
| `chdlady-physical`, `libfreemkv` | | AGPL | avoid |

- The engine uses none of the SCSI crates, only its own SG_IO wrapper over `libc`.
- riprip's SG_IO path checks only the SCSI status; ours checks the host and driver statuses too.
