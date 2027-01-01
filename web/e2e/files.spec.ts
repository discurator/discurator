import type { Locator, Page } from "@playwright/test";

import { FakeAgent } from "./fake-agent";
import { choose, expect, listRows, type Smoker, test } from "./support";

// The Release page's Files tab: a Holding whose paths are out of date is
// flagged in the header, on the tab and above the cards, its rename is
// previewed from the library's real patterns and applied, and the Disc's
// Rips show their Verdicts, reasons and logs (a Migrated Rip's without the
// placeholder Track results). The Release, its Copy and the
// library are real; the Holding and the Rips are mocked in the browser
// (`page.route`), since making them takes a ripping Agent, and so are the
// jobs the actions start.

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

type Track = { id: number };
type Made = {
  artist: string;
  releaseId: number;
  copyId: number;
  discId: number;
  tracks: Track[];
  libraryId: number;
  agent: FakeAgent;
};

/** A Release of two Tracks, a Copy of it in the worker's Collection, and a Media library on a connected Agent. */
async function make(page: Page, smoker: Smoker): Promise<Made> {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const artist = `Smoke Artist ${stamp}`;
  const { collection } = smoker;
  const { id: artistId } = await post<{ id: number }>(page, "/api/artists", {
    name: { original: artist, variants: [] },
  });
  const release = await post<{ id: number; media: { tracks: Track[] }[] }>(page, "/api/releases", {
    title: { original: "Yoake no Machi", variants: [] },
    artist_credit: { entries: [{ artist_id: artistId }] },
    date: "1998",
    media: [
      {
        position: 1,
        tracks: [
          { position: 1, title: { original: "Shiokaze", variants: [] }, length_ms: 252000 },
          { position: 2, title: { original: "Hikari no Ato", variants: [] }, length_ms: 238000 },
        ],
      },
    ],
  });
  const copy = await post<{ id: number; discs: { id: number }[] }>(page, "/api/copies", {
    release_id: release.id,
    collection_id: collection.id,
  });
  const agent = await FakeAgent.register(page.request, "files");
  await agent.connect(page.request);
  const library = await post<{ id: number }>(page, "/api/media-libraries", {
    name: `Main ${stamp}`,
    agent_id: agent.id,
    root_path: agent.root,
  });
  return {
    artist,
    releaseId: release.id,
    copyId: copy.id,
    discId: copy.discs[0].id,
    tracks: release.media[0].tracks,
    libraryId: library.id,
    agent,
  };
}

const sha = (n: number) => n.toString(16).padStart(64, "0");

/** The Holding as the API answers it, named before the Release was retitled. */
function holding(made: Made) {
  const folder = `${made.artist}/1998 - Yoake no machi`;
  const file = (id: number, path: string, track: Track | undefined) => ({
    id,
    path: `${folder}/${path}`,
    kind: track ? "track" : "cover",
    track_id: track?.id ?? null,
    rip_id: track ? 501 : null,
    size: track ? 41_200_000 : 120_000,
    sha256: sha(id),
    audio_sha256: track ? sha(id + 100) : null,
    audio_format: track ? "flac" : null,
    audio_hash: track ? "flac_frames" : "whole_file",
    kept_as_is: null,
    embedded_cover: track ? sha(9) : null,
    verified: { verification: "intact", at: "2026-11-01T10:00:00Z", job_id: null },
  });
  return {
    id: 7001,
    release_id: made.releaseId,
    media_library_id: made.libraryId,
    number: 1,
    folder,
    newer_rip_id: null,
    followers: [],
    tags_differ: false,
    files: [
      file(1, "01 - Shiokaze.flac", made.tracks[0]),
      file(2, "02 - Hikari no ato.flac", made.tracks[1]),
      file(3, "cover.jpg", undefined),
    ],
    pending_job_ids: [],
    paths_out_of_date: true,
    created_at: "2026-11-01T09:00:00Z",
    updated_at: "2026-11-01T09:00:00Z",
  };
}

const matched = { status: "matched", confidence: 12, offset: 0 };
const absent = { status: "absent" };

function rip(made: Made, id: number, at: string, secure: boolean) {
  const track = (number: number) => ({
    number,
    checksums: { accuraterip_v1: 0x4f1a92c0 + number, accuraterip_v2: 0xa03b7d15, ctdb: 0x19e2c4ab },
    accuraterip: secure ? absent : number === 2 ? { status: "mismatched" } : matched,
    ctdb: absent,
    clean: secure || number !== 2,
    verdict: secure ? "secure" : number === 2 ? "suspect" : "accurate",
  });
  return {
    id,
    copy_id: made.copyId,
    disc_id: made.discId,
    drive_id: null,
    drive_vendor: "PLEXTOR",
    drive_model: "DVDR PX-716A",
    read_offset: 30,
    ripped_at: at,
    staged: null,
    verdict: secure ? "secure" : "suspect",
    verification: {
      accuraterip: secure ? { status: "not_found" } : { status: "found" },
      ctdb: { status: "not_found" },
      tracks: [track(1), track(2)],
      verdict: secure ? "secure" : "suspect",
    },
  };
}

async function mock(page: Page, made: Made) {
  await page.route(`**/api/releases/${made.releaseId}/holdings`, (route) => route.fulfill({ json: [holding(made)] }));
  await page.route(`**/api/copies/${made.copyId}/rips`, (route) =>
    route.fulfill({
      json: [rip(made, 501, "2026-03-02T12:00:00Z", true), rip(made, 502, "2024-11-20T12:00:00Z", false)],
    }),
  );
  await page.route("**/api/rips/501/log", (route) =>
    route.fulfill({ contentType: "text/plain", body: "Exact Audio Copy V1.6\nTrack  1\n  Copy CRC 4F1A92C0\n" }),
  );
}

/** A card of the page, by its heading. */
function section(page: Page, name: string | RegExp): Locator {
  return page.locator("section").filter({ has: page.getByRole("heading", { name, exact: true }) });
}

/** The menu of the Holding. */
function holdingMenu(page: Page): Locator {
  return section(page, "Holdings").getByRole("button", { name: "More actions" });
}

/** Opens a Track's details in a Rip's log. */
async function openTrack(tracks: Locator, n: number) {
  await tracks.nth(n - 1).getByRole("button", { expanded: false }).click();
}

/** The Rips' own rows, under their Disc's. */
function ripRows(page: Page): Locator {
  return section(page, "Rips").getByRole("list", { name: /Disc 1 of 1/ }).getByRole("listitem");
}

test("a Holding's out-of-date paths are previewed and renamed", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  await mock(page, made);
  const renamed: string[] = [];
  await page.route(`**/api/holdings/7001/rename`, (route) => {
    renamed.push(route.request().method());
    return route.fulfill({ status: 202, json: { job_id: 1 } });
  });

  await page.goto(`/releases/${made.releaseId}`);
  // The header's badges: beside the title on desktops, under the cover on phones.
  await expect(page.getByText("1 Holding", { exact: true }).filter({ visible: true })).toBeVisible();
  await expect(page.getByText("Paths out of date", { exact: true }).filter({ visible: true })).toBeVisible();
  const tab = page.getByRole("navigation", { name: "Release", exact: true }).getByRole("link", { name: /Files/ });
  await expect(tab).toHaveText(/1/);
  await tab.click();
  await expect(page).toHaveURL(/tab=files/);

  const holdings = section(page, "Holdings");
  await expect(holdings.getByText(made.agent.name)).toBeVisible();
  await expect(holdings.getByText("Single folder")).toBeVisible();
  await expect(holdings.getByText(/2 FLAC files/)).toBeVisible();
  await expect(holdings.getByText("Cover embedded and beside")).toBeVisible();
  await expect(holdings.getByText(/Verified .*: all 3 intact/)).toBeVisible();
  await expect(holdings.getByText(/From Rip of/)).toBeVisible();

  // The dry run: the library's patterns as they are now, against the files.
  await page.getByRole("status").filter({ hasText: "Paths out of date in" }).getByRole("button", { name: "Preview rename" }).click();
  const preview = section(page, /^Rename preview · Main/);
  await expect(preview.getByText("1 folder and 3 files will be renamed. No collisions.")).toBeVisible();
  const paths = listRows(page, isMobile, "Paths now and after");
  await expect(paths.first()).toContainText("1998 - Yoake no Machi/");
  await expect(paths.filter({ hasText: "02 - Hikari no ato.flac" })).toContainText(
    "02 - Hikari no Ato.flac",
  );
  await preview.getByRole("button", { name: "Apply rename" }).click();
  await expect(page.getByText(/Renaming the files in Main/)).toBeVisible();
  expect(renamed).toEqual(["POST"]);
  await expect(preview).toBeHidden();
});

test("the Disc's Rips show their Verdicts, reasons and log", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  await mock(page, made);
  await page.goto(`/releases/${made.releaseId}?tab=files`);

  await expect(section(page, "Rips").getByRole("heading", { name: /Disc 1 of 1/ })).toBeVisible();
  const rows = ripRows(page);
  await expect(rows).toHaveCount(2);
  await expect(rows.first()).toContainText("Secure");
  await expect(rows.first()).toContainText("Best");
  await expect(rows.first()).toContainText("Not in AccurateRip or CTDB; test and copy passes agree, no errors");
  await expect(rows.first()).toContainText("offset +30");
  await expect(rows.nth(1)).toContainText("Suspect");
  await expect(rows.nth(1)).toContainText("Track 2: the databases have other checksums");

  await rows.first().getByRole("button", { name: /Log/ }).click();
  const log = section(page, /^Log · Rip of/);
  const tracks = listRows(page, isMobile, "Tracks");
  await expect(tracks).toHaveCount(2);
  // A phone's row has the checksums in its details.
  if (isMobile) await openTrack(tracks, 1);
  await expect(log.getByText("4F1A92C1 / A03B7D15")).toBeVisible();
  await log.getByRole("button", { name: "Show full log" }).click();
  await expect(log.getByRole("group", { name: "Full log" })).toContainText("Copy CRC 4F1A92C0");
  await log.getByRole("button", { name: "Close log" }).click();
  await expect(log).toBeHidden();
});

test("a Rip migrated from 0.11 shows its verdict and log, not placeholder Track results", async ({ page, smoker }) => {
  const made = await make(page, smoker);
  await mock(page, made);
  // As the migration made it: no Drive or offset, zero checksums, no clean
  // passes, and the CTDB lookup it never made (#581).
  const placeholder = (number: number) => ({
    number,
    checksums: { accuraterip_v1: 0, accuraterip_v2: 0, ctdb: 0 },
    accuraterip: { status: "matched", confidence: 0, offset: 0 },
    ctdb: absent,
    clean: false,
    verdict: "accurate",
  });
  const migrated = {
    ...rip(made, 503, "2019-05-04T00:00:00Z", false),
    origin: "migrated",
    drive_vendor: null,
    drive_model: null,
    read_offset: null,
    verdict: "accurate",
    verification: {
      accuraterip: { status: "found" },
      ctdb: { status: "failed", message: "not looked up: ripped before Discurator 1.0" },
      tracks: [placeholder(1), placeholder(2)],
      verdict: "accurate",
    },
  };
  await page.route(`**/api/copies/${made.copyId}/rips`, (route) => route.fulfill({ json: [migrated] }));
  await page.route("**/api/rips/503/log", (route) =>
    route.fulfill({
      contentType: "text/plain",
      body: "Migrated from Discurator 0.11, which kept no Drive, read offset, checksums or log for its rips\n",
    }),
  );
  await page.goto(`/releases/${made.releaseId}?tab=files`);

  const row = ripRows(page);
  await expect(row).toContainText("Accurate");
  await expect(row).toContainText("Migrated from Discurator 0.11");
  await expect(row).toContainText("0.11 recorded AccurateRip matching the whole disc");
  await expect(row).not.toContainText("offset");

  await row.getByRole("button", { name: /Log/ }).click();
  const log = section(page, /^Log · Rip of/);
  await expect(log.getByText(/kept no checksums, matches or passes/)).toBeVisible();
  await expect(log.getByRole("table")).toHaveCount(0);
  await expect(log).not.toContainText("00000000");
  await expect(log).not.toContainText("Differ or errors");
  await expect(log).toContainText("CTDB lookup failed: not looked up: ripped before Discurator 1.0");
  await log.getByRole("button", { name: "Show full log" }).click();
  await expect(log.getByRole("group", { name: "Full log" })).toContainText("Migrated from Discurator 0.11");
});

test("an Imported Rip's Passes say what its log has, a copy-only log not as a failure", async ({
  page,
  smoker,
  isMobile,
}) => {
  const made = await make(page, smoker);
  await mock(page, made);
  // An EAC log of a Copy without Test & Copy (#670): no Test CRCs, no
  // errors, and the files as it says.
  const logTrack = (number: number, test: boolean) => ({
    number,
    test_crc: test ? 0x11111111 : null,
    copy_crc: 0x22222222 + number,
    copy_crc_skip_zero: null,
    errors: false,
    accuraterip: null,
  });
  const asRipped = (number: number, result: string) => ({
    number,
    file_crc: (0x22222222 + number).toString(16).toUpperCase(),
    log_crc: (0x22222222 + number).toString(16).toUpperCase(),
    result,
  });
  const imported = (id: number, verdict: string, found: boolean, tracks: ReturnType<typeof logTrack>[]) => {
    const base = rip(made, id, "2026-11-23T12:00:00Z", true);
    return {
      ...base,
      origin: "imported",
      engine: "Exact Audio Copy V1.3 from 2. September 2016",
      read_offset: 6,
      verdict,
      log_claim: {
        engine: "eac",
        engine_version: "V1.3 from 2. September 2016",
        range: false,
        read_offset: 6,
        tracks,
      },
      files_as_ripped: { all_match: true, why: null, tracks: tracks.map((t) => asRipped(t.number, "matches")) },
      verification: {
        accuraterip: { status: found ? "found" : "not_found" },
        ctdb: { status: found ? "found" : "not_found" },
        tracks: base.verification.tracks.map((track) => ({
          ...track,
          accuraterip: found ? matched : absent,
          ctdb: found ? matched : absent,
          clean: false,
          verdict,
        })),
        verdict,
      },
    };
  };
  // Both databases match the copy-only one; neither has the other, one
  // of whose Tracks had a test pass that came out different.
  const accurate = imported(511, "accurate", true, [logTrack(1, false), logTrack(2, false)]);
  const suspect = imported(512, "suspect", false, [logTrack(1, false), { ...logTrack(2, true), test_crc: 0x33333333 }]);
  await page.route(`**/api/copies/${made.copyId}/rips`, (route) => route.fulfill({ json: [accurate, suspect] }));
  await page.goto(`/releases/${made.releaseId}?tab=files`);

  const rows = ripRows(page);
  await expect(rows.first()).toContainText("Imported from a log by Exact Audio Copy V1.3 from 2. September 2016");
  await expect(rows.first()).not.toContainText("a Exact");
  await expect(rows.first()).toContainText("Every Track matches");
  await expect(rows.nth(1)).toContainText("Track 1: the log has no test pass");
  await expect(rows.nth(1)).toContainText("Track 2: the log's test and copy CRCs differ");
  await expect(rows.nth(1)).not.toContainText("test and copy didn't agree, or had errors");

  await rows.first().getByRole("button", { name: /Log/ }).click();
  const log = section(page, /^Log · Rip of/);
  await expect(log).not.toContainText("Differ or errors");
  const tracks = listRows(page, isMobile, "Tracks");
  await expect(tracks).toHaveCount(2);
  await expect(tracks.nth(0)).toContainText("Copy only");
  await expect(tracks.nth(1)).toContainText("Copy only");
  await openTrack(tracks, 1);
  await expect(log).toContainText(/no test pass/);
  await log.getByRole("button", { name: "Close log" }).click();

  await rows.nth(1).getByRole("button", { name: /Log/ }).click();
  await expect(tracks.nth(0)).toContainText("Copy only");
  await expect(tracks.nth(1)).toContainText("Test and copy differ");
});

test("an Imported Rip from files with no log says so, not that the log disagrees", async ({
  page,
  smoker,
  isMobile,
}) => {
  const made = await make(page, smoker);
  await mock(page, made);
  // A Scan found the album without a ripper's log (#1003): nothing says how
  // it was ripped, and neither database has it.
  const base = rip(made, 513, "2026-11-23T12:00:00Z", true);
  const noLog = {
    ...base,
    origin: "imported",
    engine: null,
    read_offset: null,
    drive_vendor: null,
    drive_model: null,
    verdict: "suspect",
    log_claim: null,
    files_as_ripped: {
      all_match: false,
      why: null,
      tracks: base.verification.tracks.map((track: { number: number }) => ({
        number: track.number,
        file_crc: "0000000" + track.number,
        log_crc: null,
        result: "not_in_log",
      })),
    },
    verification: {
      accuraterip: { status: "not_found" },
      ctdb: { status: "not_found" },
      tracks: base.verification.tracks.map((track: object) => ({
        ...track,
        accuraterip: absent,
        ctdb: absent,
        clean: false,
        verdict: "suspect",
      })),
      verdict: "suspect",
    },
  };
  // An older one, which one rip in CTDB matches and AccurateRip contradicts
  // (#1357).
  const doubtful = {
    ...noLog,
    id: 514,
    ripped_at: "2026-11-22T12:00:00Z",
    verification: {
      ...noLog.verification,
      accuraterip: { status: "found" },
      ctdb: { status: "found" },
      tracks: noLog.verification.tracks.map((track: object) => ({
        ...track,
        accuraterip: { status: "mismatched" },
        ctdb: { status: "matched", confidence: 1, offset: 0 },
      })),
    },
  };
  await page.route(`**/api/copies/${made.copyId}/rips`, (route) => route.fulfill({ json: [noLog, doubtful] }));
  await page.goto(`/releases/${made.releaseId}?tab=files`);

  const row = ripRows(page).first();
  await expect(row).toContainText("Imported without a log, checked from the audio alone");
  await expect(row).toContainText("in neither database, and no log says how it was ripped");
  await expect(row).not.toContainText("not as the log says");
  await expect(row).not.toContainText("the log has no CRCs");
  await expect(ripRows(page).nth(1)).toContainText(
    "Tracks 1 and 2: only 1 rip in CTDB matches, AccurateRip has other checksums, and no log says how it was ripped",
  );

  await row.getByRole("button", { name: /Log/ }).click();
  const log = section(page, /^Log · Rip of/);
  const tracks = listRows(page, isMobile, "Tracks");
  await expect(tracks.first()).toContainText("No log");
  await openTrack(tracks, 1);
  await expect(log).toContainText("There's no log with these files");
});

test("an Accurate Rip matched only at a pressing offset says how, and what the offset means", async ({
  page,
  smoker,
  isMobile,
}) => {
  const made = await make(page, smoker);
  await mock(page, made);
  // CTDB has this audio from another pressing, 103 samples earlier;
  // AccurateRip has the disc, with none of its checksums matching (#672).
  const base = rip(made, 521, "2026-11-23T12:00:00Z", true);
  const pressing = {
    ...base,
    verdict: "accurate",
    verification: {
      accuraterip: { status: "found" },
      ctdb: { status: "found" },
      tracks: base.verification.tracks.map((track) => ({
        ...track,
        accuraterip: { status: "mismatched" },
        ctdb: { status: "matched", confidence: 18, offset: -103 },
        verdict: "accurate",
      })),
      verdict: "accurate",
    },
  };
  // And one both databases match as ripped, which reads as it did.
  const plain = {
    ...rip(made, 522, "2025-01-10T12:00:00Z", true),
    verdict: "accurate",
    verification: {
      accuraterip: { status: "found" },
      ctdb: { status: "found" },
      tracks: base.verification.tracks.map((track) => ({ ...track, accuraterip: matched, ctdb: matched, verdict: "accurate" })),
      verdict: "accurate",
    },
  };
  await page.route(`**/api/copies/${made.copyId}/rips`, (route) => route.fulfill({ json: [pressing, plain] }));
  await page.goto(`/releases/${made.releaseId}?tab=files`);

  const rows = ripRows(page);
  await expect(rows.first()).toContainText(
    "Every Track matches AccurateRip or CTDB: CTDB 2 of 2, as another pressing (−103 samples); AccurateRip 0 of 2, with other checksums",
  );
  await expect(rows.first()).not.toContainText("Every Track matches: AccurateRip 0");
  await expect(rows.nth(1)).toContainText("Every Track matches: AccurateRip 2 of 2, CTDB 2 of 2");

  await rows.first().getByRole("button", { name: /Log/ }).click();
  const log = section(page, /^Log · Rip of/);
  const tracks = listRows(page, isMobile, "Tracks");
  await expect(tracks).toHaveCount(2);
  await expect(tracks.nth(0)).toContainText("Matched (18) at −103");
  await expect(tracks.nth(1)).toContainText("Matched (18) at −103");
  await expect(tracks.nth(0)).toContainText("Other checksums");
  // What they mean is in the Track's details.
  await openTrack(tracks, 1);
  await expect(log).toContainText("another pressing of the disc, whose audio sits that far from this one's");
  await expect(log).toContainText("none of its checksums match this audio");
  await expect(log).toContainText("A match at an offset is another pressing of the disc");
  await log.getByRole("button", { name: "Close log" }).click();

  // As ripped, no explanation of offsets.
  await rows.nth(1).getByRole("button", { name: /Log/ }).click();
  await expect(log).not.toContainText("A match at an offset");
});

test("a Holding's actions start their jobs", async ({ page, smoker }) => {
  const made = await make(page, smoker);
  await mock(page, made);
  const started: string[] = [];
  await page.route("**/api/holdings/7001/*", (route) => {
    started.push(new URL(route.request().url()).pathname.split("/").at(-1)!);
    return route.fulfill({ status: 202, json: { job_id: 1 } });
  });
  await page.route("**/api/holdings/7001", (route) => {
    started.push(route.request().method());
    return route.fulfill({ status: 202, json: { job_id: 1 } });
  });
  await page.goto(`/releases/${made.releaseId}?tab=files`);

  const actions = holdingMenu(page);
  await actions.click();
  await page.getByRole("menuitem", { name: /Verify files/ }).click();
  await expect(page.getByText(/Verifying the files in Main/)).toBeVisible();
  await actions.click();
  await page.getByRole("menuitem", { name: /Write ReplayGain/ }).click();
  await expect(page.getByText(/Measuring loudness in Main/)).toBeVisible();
  await actions.click();
  await page.getByRole("menuitem", { name: /Remove files/ }).click();
  const ask = page.getByRole("alertdialog", { name: /Remove the files in Main/ });
  await expect(ask).toContainText("3 files go to the library's trash");
  await ask.getByRole("button", { name: "Remove files" }).click();
  await expect(ask).toBeHidden();
  expect(started).toEqual(["verify", "replay-gain", "DELETE"]);
});

test("a Holding opens its Sheet over the Release, and its library", async ({ page, smoker }) => {
  const made = await make(page, smoker);
  await mock(page, made);
  await page.route("**/api/holdings/7001", (route) => route.fulfill({ json: { ...holding(made), rip_checks: [] } }));
  await page.goto(`/releases/${made.releaseId}?tab=files`);

  const row = section(page, "Holdings").getByRole("listitem").first();
  await row.getByRole("link", { name: /^Main/ }).click();
  await expect(page).toHaveURL(/tab=files&holding=7001/);
  const sheet = page.getByRole("dialog");
  await expect(sheet).toContainText("Holding");
  await expect(sheet.getByText(`${made.artist}/1998 - Yoake no machi/`)).toBeVisible();
  await expect(sheet.getByRole("link", { name: "Open Release" })).toHaveCount(0);
  await expect(sheet.getByRole("link", { name: "Open Media library" })).toBeVisible();
  // Back closes it, over the same tab.
  await page.goBack();
  await expect(sheet).toBeHidden();
  await expect(page).toHaveURL(/tab=files$/);

  await row.getByRole("link", { name: "Open Media library" }).click();
  await expect(page).toHaveURL(new RegExp(`/media-libraries/${made.libraryId}`));
});

test("a Holding is copied to another library, through a dry run of its own", async ({ page, smoker }) => {
  const made = await make(page, smoker);
  await mock(page, made);
  // Another library, on an Agent of its own, to copy it to (#522).
  const car = await FakeAgent.register(page.request, "car");
  await car.connect(page.request);
  const carName = `Car ${Date.now()}`;
  const target = await post<{ id: number }>(page, "/api/media-libraries", {
    name: carName,
    agent_id: car.id,
    root_path: car.root,
  });
  // The bulk job of one that the API makes every copy and move, mocked.
  const bulkId = 990_101;
  const sent: { create?: Record<string, unknown>; executed: boolean } = { executed: false };
  const job = (state: string) => ({
    id: bulkId,
    media_library_id: made.libraryId,
    target_media_library_id: target.id,
    action: "copy",
    left_behind: "leave",
    state,
    counts: { holdings: 1, surveying: 0, planned: 1, skipped: 0, refused: 0, cancelled: 0, queued: 0, running: 0, succeeded: 0, failed: 0, moves: 3, left: 0, brought: 0, trashed: 0, left_behind_truncated: 0 },
    survey_job_ids: [],
    created_at: new Date().toISOString(),
  });
  await page.route(`**/api/media-libraries/${made.libraryId}/bulk-jobs`, (route) => {
    if (route.request().method() !== "POST") return route.fallback();
    sent.create = route.request().postDataJSON();
    return route.fulfill({ status: 201, json: job("surveying") });
  });
  await page.route(`**/api/bulk-jobs/${bulkId}**`, (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith("/execute")) {
      sent.executed = true;
      return route.fulfill({ status: 202, json: job("executing") });
    }
    if (path.endsWith("/items")) {
      const folder = `${made.artist}/1998 - Yoake no machi`;
      return route.fulfill({
        json: {
          total: 1,
          items: [
            {
              position: 0,
              holding_id: 7001,
              folder,
              state: "planned",
              kept: [],
              plan: {
                old_folder: folder,
                new_folder: `${made.artist}/Yoake no machi (1998)`,
                moves: [],
                move_count: 3,
                left_behind: [],
                left_behind_truncated: false,
                files: [],
                file_count: 0,
                skipped: [],
              },
            },
          ],
        },
      });
    }
    return route.fulfill({ json: job("planned") });
  });
  await page.goto(`/releases/${made.releaseId}?tab=files`);
  await holdingMenu(page).click();
  await page.getByRole("menuitem", { name: /Copy to another Media library/ }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "Copy 1998 - Yoake no machi to another Media library" })).toBeVisible();
  await choose(dialog.getByRole("combobox"), page.getByRole("option").filter({ hasText: carName }));
  await dialog.getByRole("button", { name: "Plan the copy" }).click();
  expect(sent.create).toMatchObject({ action: "copy", holding_ids: [7001], target_media_library_id: target.id });
  await expect(dialog.getByRole("heading", { name: "The dry run" })).toBeVisible();
  await expect(dialog).toContainText("Yoake no machi (1998)");
  await expect(dialog).toContainText(`3 files, named by ${carName}'s patterns`);
  await dialog.getByRole("button", { name: "Copy 3 files" }).click();
  await expect.poll(() => sent.executed).toBe(true);
  await expect(dialog).toBeHidden();
  await expect(page.getByText(`Copying 1998 - Yoake no machi to ${carName}`)).toBeVisible();
});

test("a Holding's Mirrors are lines under it, and say whether they have its files", async ({ page, smoker }) => {
  const made = await make(page, smoker);
  const stamp = Date.now();
  const mirror = async (name: string) => {
    const agent = await FakeAgent.register(page.request, "mirror");
    await agent.connect(page.request);
    return post<{ id: number }>(page, "/api/media-libraries", {
      name: `${name} ${stamp}`,
      agent_id: agent.id,
      root_path: agent.root,
      follows: { kind: "mirror", source_media_library_id: made.libraryId },
    });
  };
  const cabin = await mirror("At the cabin");
  const disk = await mirror("Second disk");
  const follower = (id: number, files_behind: number) => ({
    holding_id: 7100 + id,
    media_library_id: id,
    kind: "mirror",
    in_step: files_behind === 0,
    files_behind,
  });
  await mock(page, made);
  await page.route(`**/api/releases/${made.releaseId}/holdings`, (route) =>
    route.fulfill({ json: [{ ...holding(made), followers: [follower(cabin.id, 2), follower(disk.id, 0)] }] }),
  );
  await page.goto(`/releases/${made.releaseId}?tab=files`);
  const holdings = section(page, "Holdings");
  await expect(holdings).toContainText("1 Media library");
  await expect(holdings).toContainText(`At the cabin ${stamp}: 2 files behind`);
  await expect(holdings).toContainText(`Second disk ${stamp}: in step`);
  await holdings.getByRole("link", { name: `At the cabin ${stamp}` }).click();
  await expect(page.getByRole("heading", { name: `At the cabin ${stamp}`, level: 1 })).toBeVisible();
});
