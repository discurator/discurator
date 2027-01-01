#!/usr/bin/env python3
"""Write a made-up disc for the agent's fake reader: a WAV and a cue sheet.

    scripts/fake_disc.py <dir> [--tracks 3] [--seconds 20] [--htoa 0] [--cd-text]

Each track is a tone of its own, so the tracks sound different and any
shift shows. Track 2 gets a two-second pregap and track 1 an ISRC, and the
disc an MCN, so everything the fake reads has something in it. With
--cd-text it has made-up CD-TEXT too: an album title and performer, and a
title for each track (#819). The agent
reads it with `--fake-disc <dir>/disc.cue` (docs/agents/agent.md, Disc
reading). Nothing here is real music.
"""

import argparse
import math
import struct
import sys
from pathlib import Path

RATE = 44_100
SECTOR_SAMPLES = 588
SECTORS_PER_SECOND = 75


def msf(sector):
    seconds, frames = divmod(sector, SECTORS_PER_SECOND)
    return f"{seconds // 60:02}:{seconds % 60:02}:{frames:02}"


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("dir", type=Path)
    parser.add_argument("--tracks", type=int, default=3)
    parser.add_argument("--seconds", type=int, default=20, help="per track")
    parser.add_argument("--htoa", type=int, default=0, help="seconds of hidden track before track 1")
    parser.add_argument("--cd-text", action="store_true", help="give the disc made-up CD-TEXT")
    args = parser.parse_args()
    if not 1 <= args.tracks <= 99 or args.seconds < 4:
        sys.exit("fake_disc.py: 1 to 99 tracks of at least 4 seconds")

    args.dir.mkdir(parents=True, exist_ok=True)
    lengths = [args.htoa * SECTORS_PER_SECOND] + [args.seconds * SECTORS_PER_SECOND] * args.tracks
    total = sum(lengths) * SECTOR_SAMPLES
    with open(args.dir / "disc.wav", "wb") as wav:
        size = total * 4
        wav.write(b"RIFF" + struct.pack("<I", 36 + size) + b"WAVE")
        wav.write(b"fmt " + struct.pack("<IHHIIHH", 16, 1, 2, RATE, RATE * 4, 4, 16))
        wav.write(b"data" + struct.pack("<I", size))
        for part, sectors in enumerate(lengths):
            # A quiet hum for the hidden track, then a tone per track.
            frequency = 110.0 if part == 0 else 220.0 * 2 ** ((part - 1) / 4)
            amplitude = 2_000 if part == 0 else 8_000
            samples = sectors * SECTOR_SAMPLES
            frames = bytearray()
            for n in range(samples):
                left = int(amplitude * math.sin(2 * math.pi * frequency * n / RATE))
                right = int(amplitude * math.sin(2 * math.pi * frequency * 1.5 * n / RATE))
                frames += struct.pack("<hh", left, right)
            wav.write(frames)

    lines = ["REM Made up by scripts/fake_disc.py", "CATALOG 1234567890128"]
    if args.cd_text:
        lines += ['TITLE "Made-up Tones"', 'PERFORMER "Nobody In Particular"']
    lines.append('FILE "disc.wav" WAVE')
    start = lengths[0]
    for number in range(1, args.tracks + 1):
        lines.append(f"  TRACK {number:02} AUDIO")
        if args.cd_text:
            lines.append(f'    TITLE "Tone {number}"')
        if number == 1:
            lines.append("    ISRC XXTST2600001")
            if args.htoa:
                lines.append("    INDEX 00 00:00:00")
        if number == 2:
            lines.append(f"    INDEX 00 {msf(start - 2 * SECTORS_PER_SECOND)}")
        lines.append(f"    INDEX 01 {msf(start)}")
        start += lengths[number]
    (args.dir / "disc.cue").write_text("\n".join(lines) + "\n")
    print(args.dir / "disc.cue")


if __name__ == "__main__":
    main()
