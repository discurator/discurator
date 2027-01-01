#!/usr/bin/env python3
"""Fetch AccurateRip's drive offset list and write it as the server reads it.

    scripts/drive_offsets.py [--output FILE] [--from-html FILE]

The usual way to get the list is the web app: an Administrator presses Fetch from
AccurateRip in Settings > Agents and Drives, and the server fetches it, writes
it to its data directory and uses it at once (#431; its parser is a port of
this one, crates/server/src/drive_offsets/page.rs). This script is for a
server that can't reach the site.

Writes `drive-offsets.tsv` (or FILE): one drive per line, vendor, model,
offset (or `purged`), submissions and agreement, tab-separated, after a
header comment saying where and when it came from. Point the server's
`DISCURATOR_DRIVE_OFFSETS` at it, or put it in the data directory as
`drive-offsets.tsv`, and restart the server; the format is documented in
`crates/server/src/drive_offsets.rs`.

The list is https://www.accuraterip.com/driveoffsets.htm, which is
"Copyright illustrate, All Rights Reserved": fetch it for your own server,
and don't commit or redistribute the result. `--from-html` reads a copy of
the page saved earlier instead of fetching it.

It is fetched over HTTPS, with the certificate checked, and never over
plain HTTP. The page is about 2 MB; one over 16 MB is refused, and so is
one with fewer than 1000 drives in it (the page has changed, or isn't the
list), so a bad answer writes nothing.

Only the standard library; run it with any Python 3.9+.
"""
import argparse
import datetime
import html
import re
import sys
import urllib.request

URL = "https://www.accuraterip.com/driveoffsets.htm"
MAX_BYTES = 16 * 1024 * 1024

# One row of the table: drive, offset, submissions, agreement, each the text
# of a <font> in a <td>.
CELL = r"<td[^>]*>\s*<font[^>]*>(.*?)</font>\s*</td>\s*"
ROW = re.compile(r"<tr>\s*" + CELL * 4 + r"</tr>", re.S | re.I)
OFFSET = re.compile(r"[+-]?\d+")


def text(cell):
    """A cell's text, without tags or entities."""
    return html.unescape(re.sub(r"<[^>]+>", "", cell)).replace("\xa0", " ")


def parse(page):
    """[(vendor, model, offset, submissions, agree)] from the page's table."""
    drives = []
    for match in ROW.finditer(page):
        drive, offset, submissions, agree = (text(cell).strip() for cell in match.groups())
        if offset == "[Purged]":
            offset = "purged"
        elif OFFSET.fullmatch(offset):
            offset = str(int(offset))
            if not offset.startswith("-"):
                offset = "+" + offset
        else:
            continue  # the header row
        # "VENDOR   - MODEL": the vendor is the drive's 8-character INQUIRY
        # vendor, padded, so the first " - " separates them. A few vendors
        # are empty ("- 16X12 DVD DUAL").
        if drive.startswith("- "):
            vendor, model = "", drive[2:]
        elif " - " in drive:
            vendor, model = drive.split(" - ", 1)
        else:
            vendor, model = "", drive
        vendor, model = vendor.strip(), model.strip()
        if "\t" in vendor + model or "\n" in vendor + model:
            continue
        drives.append((vendor, model, offset, submissions, agree.rstrip("%")))
    return drives


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--output", default="drive-offsets.tsv")
    parser.add_argument("--from-html", help="a saved copy of the page, instead of fetching it")
    args = parser.parse_args()

    if args.from_html:
        with open(args.from_html, "rb") as f:
            raw = f.read()
        source = f"{URL} (saved as {args.from_html})"
    else:
        request = urllib.request.Request(URL, headers={"User-Agent": "discurator-drive-offsets"})
        with urllib.request.urlopen(request, timeout=60) as response:
            raw = response.read(MAX_BYTES + 1)
        if len(raw) > MAX_BYTES:
            sys.exit(f"the page is over {MAX_BYTES} bytes: is it the list? Nothing written.")
        source = URL
    # The page says windows-1252.
    drives = parse(raw.decode("cp1252", errors="replace"))
    if len(drives) < 1000:
        sys.exit(f"only {len(drives)} drives found: has the page changed? Nothing written.")

    today = datetime.date.today().isoformat()
    with open(args.output, "w", encoding="utf-8", newline="\n") as f:
        f.write(f"# AccurateRip drive offsets from {source}, {today}.\n")
        f.write("# Copyright illustrate, All Rights Reserved: don't redistribute.\n")
        f.write("# vendor\tmodel\toffset\tsubmissions\tagree\n")
        for drive in drives:
            f.write("\t".join(drive) + "\n")
    print(f"wrote {len(drives)} drives to {args.output}")


if __name__ == "__main__":
    main()
