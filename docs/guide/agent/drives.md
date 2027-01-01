# Drives and ripping

An Agent that **Can rip** reports its optical drives to the server: every drive it finds, and again whenever that changes. Each one is a Drive, listed on the Agent's page in **Settings › Agents and Drives**. A Drive that's unplugged stays listed as absent, because its Rips name it. To keep a drive out, list it in `drives.ignore` ([Configuring an Agent](configure.md)).

A Drive is told apart from the others by its vendor and model, plus its serial number, or else the port it's plugged into. Moved to another port without a serial, it becomes a new Drive.

## Read offsets

A Rip needs the Drive's read offset, and refuses while it's unknown. The server fills it in from AccurateRip's drive offset list, which the image doesn't carry, since its licence doesn't allow passing it on. The server fetches it for its own use when an Administrator asks:
1. In the web app, open **Settings › Agents and Drives**.
2. Press **Fetch from AccurateRip** under Drive read offsets (**Fetch again** to refresh it).

The server needs to reach `https://www.accuraterip.com`. It writes the list to the data volume as `drive-offsets.tsv` and uses it at once, without a restart: every Drive's offset is looked up again, and offsets set by hand stay. Nothing is fetched otherwise, not at startup and not on upgrade.

Without a list, every Drive's offset is unknown until it's set by hand: **Set it** on the Drive's card in Ripping, **Settings** on the Drive, or `PATCH /api/drives/<id>` with `offset_override`.

A server that can't reach the site can be given the list from elsewhere:
1. Fetch it with `scripts/drive_offsets.py` from a checkout of the repository, with Python 3.9 or later. `--from-html` reads a copy of the page saved in a browser.
2. Copy it onto the data volume, then restart:

```bash
scripts/drive_offsets.py --output drive-offsets.tsv
docker compose cp drive-offsets.tsv server:/data/drive-offsets.tsv
docker compose restart server
```

A file named by `DISCURATOR_DRIVE_OFFSETS` in `.env`, as a path in the container such as `/data/my-drive-offsets.tsv`, is used instead, as yours: the web app shows it but doesn't fetch over it.

## Ripping

The web app's **Ripping** page has a card for each Drive. Put a disc in, and the server finds the Copy's Disc it belongs to by its disc ID. A disc it doesn't know is looked up on MusicBrainz, and the card offers to make the Release and Copy, or to pick the Copy it is. Each Drive runs one Rip session at a time. A Rip reads every Track twice (a test pass and a copy pass) and checks the result against AccurateRip and CTDB. It ends with a Verdict that says how far it can be trusted. Then the server files it into a Media library, named and tagged by the library's rules, on that Agent or on another ([Media libraries](libraries.md)). Ripping from the web app, step by step, and what each Verdict means are in [Ripping](../using/ripping.md).

## Checking a drive by hand

`discurator-agent read-disc` rips the disc in a drive without a server, the way a Rip session does, and writes nothing unless `--into` names a folder. Run it as the service user to check the permissions too:

```bash
sudo runuser -u discurator-agent -- discurator-agent read-disc /dev/sr0 --read-offset 6
```

It prints:
- the disc's table of contents;
- each Track's checksums, rereads and problems;
- its AccurateRip and CTDB matches;
- the Verdict.

`--speed` picks the read speed to ask for (`max`, `full`, `drive`, `none`, or a number of times 1×), to compare speeds on a drive. `discurator-agent read-disc --help` lists the rest.
