import type { Page, Request, Route } from "@playwright/test";

import { FakeAgent } from "./fake-agent";
import { expect, listRows, pickFilter, signIn, type Smoker, sortBy, test } from "./support";

// The Scan review (#79): a library's Scan tab with its latest Scan, the
// Found albums to review, confirming the strong matches, an album's Sheet
// (its tags beside the Release, its Copy), picks for several, what a rescan
// changed, starting a Scan, and that it's an Administrator's. The library and
// the Release are real; the Scan, its Found albums and its changes are mocked
// (`page.route`), since a real Scan takes an Agent and a tree.

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

type Made = { libraryId: number; libraryName: string; releaseId: number };

async function make(page: Page, smoker: Smoker): Promise<Made> {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const { id: artistId } = await post<{ id: number }>(page, "/api/artists", {
    name: { original: `Scan Ensemble ${stamp}`, variants: [] },
  });
  const release = await post<{ id: number }>(page, "/api/releases", {
    title: { original: "Ghost Notes", variants: [] },
    artist_credit: { entries: [{ artist_id: artistId }] },
    date: "2014",
    media: [
      {
        position: 1,
        tracks: [
          { position: 1, title: { original: "Overture in Grey", variants: [] }, length_ms: 312000 },
          { position: 2, title: { original: "Ghost Notes, Part I", variants: [] }, length_ms: 423000 },
        ],
      },
    ],
  });
  void smoker;
  const agent = await FakeAgent.register(page.request, "scans");
  await agent.connect(page.request);
  const libraryName = `Scanned ${stamp}`;
  const library = await post<{ id: number }>(page, "/api/media-libraries", {
    name: libraryName,
    agent_id: agent.id,
    root_path: agent.root,
  });
  return { libraryId: library.id, libraryName, releaseId: release.id };
}

const log = {
  path: "Scan Ensemble/Ghost Notes/Ghost Notes.log",
  disc_id: "i7EKquS23mxji8Ni.G2MoS5FePQ-",
  musicbrainz_toc: null,
  log: {
    engine: "eac",
    engine_version: "1.6",
    drive: "EXAMPLE DV-1000",
    read_offset: 6,
    range: false,
    toc: null,
    tracks: [
      { number: 1, errors: false, accuraterip: { accurate: true, confidence: 9, text: "Accurately ripped" } },
      { number: 2, errors: false, accuraterip: { accurate: true, confidence: 9, text: "Accurately ripped" } },
    ],
  },
};

function album(made: Made, id: number, extra: Record<string, unknown>) {
  return {
    id,
    media_library_id: made.libraryId,
    folder: `Scan Ensemble/Album ${id}`,
    own_folder: true,
    state: "pending",
    title: `Album ${id}`,
    album_artist: "Scan Ensemble",
    track_count: 2,
    disc_count: 1,
    duration_ms: 735000,
    size: 61_000_000,
    formats: ["flac"],
    logs: [],
    matched: true,
    lookup_failed: null,
    suggestions: [],
    release_choice: null,
    copy_choice: null,
    proposal: { release: null, copy: { kind: "holding_only" }, strong: false },
    holding_id: null,
    copy_id: null,
    confirmed_at: null,
    scan_id: 77,
    created_at: "2026-11-19T10:00:00Z",
    updated_at: "2026-11-19T10:00:00Z",
    ...extra,
  };
}

function albums(made: Made) {
  const strong = album(made, 501, {
    folder: "Scan Ensemble/Ghost Notes",
    title: "Ghost Notes",
    logs: [log],
    suggestions: [
      {
        source: "discurator",
        release_id: made.releaseId,
        musicbrainz_id: null,
        discogs_id: null,
        title: "Ghost Notes",
        artist: "Scan Ensemble",
        track_count: 2,
        matched_by: "disc_id",
        strength: "strong",
        why: "its rip log's disc ID is this Release's",
      },
    ],
    proposal: { release: { from: "release", release_id: made.releaseId }, copy: { kind: "holding_only" }, strong: true },
  });
  const failed = album(made, 502, {
    folder: "Loose/Night Drive",
    title: "Night Drive",
    lookup_failed: "A source didn't answer: MusicBrainz is busy",
  });
  const waiting = album(made, 503, { matched: false, folder: "Incoming/Untitled" });
  return [strong, failed, waiting];
}

type Seen = { confirms: unknown[]; choices: { url: string; body: unknown }[]; started: unknown[]; matched: unknown[] };

async function mock(page: Page, made: Made): Promise<Seen> {
  const seen: Seen = { confirms: [], choices: [], started: [], matched: [] };
  const list = albums(made);
  const scan = {
    id: 77,
    media_library_id: made.libraryId,
    job_id: null,
    started_by: null,
    collection_id: null,
    look_up: false,
    excluded_paths: [],
    state: "succeeded",
    error: null,
    files: 41,
    bytes: 900_000_000,
    summary: {
      bytes: 900_000_000,
      files: 41,
      intact: 30,
      changed: 0,
      missing: 0,
      moved: 1,
      forgotten: 1,
      found_albums: 3,
      unchanged_albums: 0,
      ignored_albums: 0,
      gone_albums: 0,
      left_alone: 0,
      unclaimed: 0,
    },
    unmatched: 1,
    created_at: "2026-11-19T10:00:00Z",
    finished_at: "2026-11-19T10:05:00Z",
  };
  const body = (request: Request) => (request.postData() ? JSON.parse(request.postData()!) : undefined);
  await page.route(`**/api/media-libraries/${made.libraryId}/**`, (route: Route) => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname;
    if (path.endsWith("/scans") && request.method() === "GET") return route.fulfill({ json: [scan] });
    if (path.endsWith("/scans") && request.method() === "POST") {
      seen.started.push(body(request));
      return route.fulfill({ status: 201, json: { ...scan, id: 78, state: "running", summary: null } });
    }
    if (path.endsWith("/found-albums/confirm")) {
      seen.confirms.push(body(request));
      return route.fulfill({
        json: {
          confirmed: [{ found_album_id: 501, holding_id: 9, release_id: made.releaseId, release_created: false, copy_created: false }],
          skipped: [{ found_album_id: 502, why: "no Release to go by" }],
        },
      });
    }
    if (path.endsWith("/found-albums/match")) {
      const asked = body(request) as { ids?: number[] };
      seen.matched.push(asked);
      return route.fulfill({ status: 202, json: { count: asked.ids?.length ?? list.length } });
    }
    if (path.endsWith("/found-albums/choose")) {
      seen.choices.push({ url: path, body: body(request) });
      return route.fulfill({ json: list });
    }
    if (path.endsWith("/found-albums")) {
      const state = url.searchParams.get("state");
      const strength = url.searchParams.get("strength");
      const rows = state === "pending" ? (strength === "strong" ? [list[0]] : list) : [];
      return route.fulfill({ json: { found_albums: rows, total: rows.length } });
    }
    return route.fallback();
  });
  await page.route("**/api/found-albums/**", (route: Route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (path.endsWith("/choice")) {
      seen.choices.push({ url: path, body: body(request) });
      return route.fulfill({ json: list[0] });
    }
    const id = Number(path.split("/")[3]);
    const found = list.find((a) => a.id === id)!;
    const track = (n: number, title: string, ms: number) => ({
      path: `${found.folder}/0${n} ${title}.flac`,
      kind: "track",
      size: 30_000_000,
      sha256: "0".repeat(64),
      audio_sha256: null,
      audio_format: "flac",
      tags: [
        { name: "ALBUM", value: "Ghost Notes" },
        { name: "ALBUMARTIST", value: "Scan Ensemble" },
        { name: "TITLE", value: title },
        { name: "DATE", value: "2014" },
      ],
      duration_ms: ms,
      sample_rate: 44100,
      bits_per_sample: 16,
      channels: 2,
      bitrate_kbps: null,
      lossless: true,
      disc: 1,
      track: n,
    });
    return route.fulfill({
      json: { ...found, files: [track(1, "Overture in Grey", 312000), track(2, "Ghost Notes Pt 1", 423000)] },
    });
  });
  await page.route("**/api/scans/77/changes**", (route) =>
    route.fulfill({
      json: [
        {
          id: 1,
          kind: "forgotten",
          holding_id: 3,
          release_id: made.releaseId,
          found_album_id: null,
          path: "Scan Ensemble/Old",
          from_path: null,
          message: "Holding 3 (Scan Ensemble/Old) forgotten: none of its 2 files is there any more",
        },
        {
          id: 2,
          kind: "moved",
          holding_id: 4,
          release_id: null,
          found_album_id: null,
          path: "Moved/Ghost Notes",
          from_path: "Scan Ensemble/Ghost Notes",
          message: "Holding 4 (Scan Ensemble/Ghost Notes) moved to Moved/Ghost Notes",
        },
      ],
    }),
  );
  return seen;
}

test("the Scan tab lists the Found albums to review, and confirms the strong ones together", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  const seen = await mock(page, made);
  await page.goto(`/media-libraries/${made.libraryId}/scan`);
  await expect(page.getByText("1 Holding forgotten")).toBeVisible();
  await expect(page.getByText("1 still to match")).toBeVisible();
  const rows = listRows(page, isMobile, "Found albums");
  await expect(rows).toHaveCount(3);
  await expect(rows.filter({ hasText: "Scan Ensemble/Ghost Notes" })).toContainText("Strong");
  await expect(rows.filter({ hasText: "Loose/Night Drive" })).toContainText("MusicBrainz is busy");
  await expect(rows.filter({ hasText: "Incoming/Untitled" })).toContainText("Matching");
  if (!isMobile) await expect(page.getByText("Found albums 1–3 of 3")).toBeVisible();

  await page.getByRole("button", { name: "Confirm 1 strong match" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Confirm 1" }).click();
  await expect.poll(() => seen.confirms.at(-1)).toEqual({ strong: true });
  const result = page.getByTestId("confirm-result");
  await expect(result).toContainText("1 confirmed, 1 skipped");
  await expect(result).toContainText("no Release to go by");
});

test("Found albums sort by what their rows show, and the columns can be hidden (#1236)", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  await mock(page, made);
  const asked: string[] = [];
  page.on("request", (request) => {
    const { pathname, searchParams } = new URL(request.url());
    if (pathname.endsWith("/found-albums") && searchParams.has("sort")) {
      asked.push(`${searchParams.get("sort")} ${searchParams.get("order")}`);
    }
  });
  await page.goto(`/media-libraries/${made.libraryId}/scan`);
  await expect(page.getByRole("searchbox", { name: "Filter Found albums" })).toHaveAttribute(
    "placeholder",
    "Filter folders, titles, Artists…",
  );
  await expect(listRows(page, isMobile, "Found albums")).toHaveCount(3);
  expect(asked.at(-1)).toBe("folder asc");
  await sortBy(page, isMobile, "Match", "Match, strongest first");
  await expect(page).toHaveURL(/[?&]sort=strength\b/);
  await expect.poll(() => asked.at(-1)).toBe("strength desc");
  // Back in the order it comes in, which the URL leaves out.
  await sortBy(page, isMobile, "Found album", "Folder, A–Z");
  await expect(page).not.toHaveURL(/sort=/);

  if (isMobile) return;
  // The table's columns are the User's own.
  await page.getByRole("button", { name: "Columns" }).click();
  await page.getByRole("menuitemcheckbox", { name: "Log" }).click();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("columnheader", { name: "Log" })).toHaveCount(0);
  await expect
    .poll(async () => (await (await page.request.get("/api/me")).json()).preferences.list_views.found_albums?.hidden_columns)
    .toEqual(["log"]);
});

test("an album's Sheet puts its tags beside the Release, and changes its Copy", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  const seen = await mock(page, made);
  await page.goto(`/media-libraries/${made.libraryId}/scan`);
  const row = listRows(page, isMobile, "Found albums").filter({ hasText: "Scan Ensemble/Ghost Notes" });
  if (isMobile) await row.getByRole("button", { name: "Scan Ensemble/Ghost Notes" }).click();
  else await row.locator("td").nth(1).click();
  await expect(page).toHaveURL(/album=501/);
  const sheet = page.getByRole("dialog");
  await expect(sheet).toContainText("1 of 3 to review");
  // The list marks its row (#1137).
  await expect(page.locator('[aria-current="true"]')).toContainText("Scan Ensemble/Ghost Notes");
  const tracks = sheet.getByRole("table", { name: "Tracks" });
  await expect(tracks).toContainText("Ghost Notes, Part I");
  await expect(tracks.getByText("(differs)")).toHaveCount(1);
  await expect(sheet.getByRole("list", { name: "Logs" })).toContainText("AccurateRip 2 of 2 (claimed)");
  await sheet.getByRole("radio", { name: "A new Digital Copy" }).click();
  await expect.poll(() => seen.choices.at(-1)?.body).toMatchObject({ release: null, copy: { kind: "new_digital_copy" } });
  await sheet.getByRole("button", { name: "Next" }).click();
  await expect(page).toHaveURL(/album=502/);
  await expect(sheet).toContainText("MusicBrainz is busy");
  await sheet.getByRole("button", { name: isMobile ? "Back to Found albums" : "Close" }).click();
  await expect(sheet).toHaveCount(0);
});

test("an album proposed from MusicBrainz is compared only once the User asks", async ({ page, smoker }) => {
  // Opening the Sheet asks MusicBrainz nothing; Compare does (#1016).
  const made = await make(page, smoker);
  await mock(page, made);
  const mbid = "5f0e7f7e-0000-4000-8000-000000001016";
  const proposed = {
    ...album(made, 502, { folder: "Loose/Night Drive", title: "Night Drive" }),
    suggestions: [
      {
        source: "musicbrainz",
        release_id: null,
        musicbrainz_id: mbid,
        discogs_id: null,
        title: "Night Drive",
        artist: "Scan Ensemble",
        track_count: 1,
        matched_by: "tags",
        strength: "weak",
        why: "its tags name this release",
      },
    ],
    proposal: { release: { from: "musicbrainz", musicbrainz_id: mbid }, copy: { kind: "holding_only" }, strong: false },
    files: [],
  };
  await page.route("**/api/found-albums/502", (route) => route.fulfill({ json: proposed }));
  const asked: string[] = [];
  await page.route("**/api/musicbrainz/releases/**", (route) => {
    asked.push(route.request().url());
    return route.fulfill({
      json: {
        title: "Night Drive",
        artist: "Scan Ensemble",
        date: "2015",
        labels: [],
        media: [{ tracks: [{ title: "Headlights", length_ms: 200000 }] }],
      },
    });
  });
  await page.goto(`/media-libraries/${made.libraryId}/scan?album=502`);
  const sheet = page.getByRole("dialog");
  await expect(sheet).toContainText("Its tags name this release.");
  await expect(sheet.getByRole("table", { name: "Tracks" })).toHaveCount(0);
  expect(asked).toEqual([]);
  await sheet.getByRole("button", { name: "Compare with MusicBrainz" }).click();
  await expect(sheet.getByRole("table", { name: "Tracks" })).toContainText("Headlights");
  expect(asked).toHaveLength(1);
  await expect(sheet.getByRole("button", { name: "Compare with MusicBrainz" })).toHaveCount(0);
});

test("picked albums get a Copy together, keeping the Release each has", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  const seen = await mock(page, made);
  await page.goto(`/media-libraries/${made.libraryId}/scan`);
  for (const folder of ["Scan Ensemble/Ghost Notes", "Loose/Night Drive", "Incoming/Untitled"]) {
    await listRows(page, isMobile, "Found albums").getByRole("checkbox", { name: `Pick ${folder}` }).click();
  }
  const picked = page.getByRole("region", { name: "Picks" });
  await expect(picked).toContainText("3 picked");
  await picked.getByRole("button", { name: "Set Copy" }).click();
  await page.getByRole("menuitem", { name: "Holding only" }).click();
  await expect.poll(() => seen.choices.at(-1)?.body).toEqual({ ids: [501, 502, 503], copy: { kind: "holding_only" } });
});

test("Match all again asks first, and the picks match those picked again", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  const seen = await mock(page, made);
  await page.goto(`/media-libraries/${made.libraryId}/scan`);
  const rows = listRows(page, isMobile, "Found albums");
  await expect(rows).toHaveCount(3);
  await expect(rows.filter({ hasText: "Scan Ensemble/Ghost Notes" })).toContainText("Strong");

  // In the library's header, while albums wait (#1097).
  await page.getByRole("button", { name: "Match all again" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("Match 3 Found albums again?");
  await expect(dialog).toContainText("A Release or Copy you chose for one stays chosen.");
  await dialog.getByRole("button", { name: "Match all again" }).click();
  await expect.poll(() => seen.matched.at(-1)).toEqual({});
  await expect(page.getByText("Matching 3 Found albums again")).toBeVisible();
  await expect(dialog).toHaveCount(0);

  // The picked ones alone.
  await rows.getByRole("checkbox", { name: "Pick Loose/Night Drive" }).click();
  const picked = page.getByRole("region", { name: "Picks" });
  await picked.getByRole("button", { name: "Match again" }).click();
  await expect.poll(() => seen.matched.at(-1)).toEqual({ ids: [502] });
  await expect(page.getByText("Matching 1 Found album again")).toBeVisible();
  await expect(picked).toHaveCount(0);
});

test("Ignore and Bring back move the album at once, without waiting for a refetch", async ({ page, smoker, isMobile }) => {
  test.skip(isMobile, "phones ignore from the Sheet");
  const made = await make(page, smoker);
  await mock(page, made);
  // The albums as the server keeps them. Once an album is ignored or brought
  // back, the lists' refetches are held, and nothing is published (the
  // actions are mocked), so only the action's own answer can move it (#582).
  const states = new Map(albums(made).map((a) => [a.id, a]));
  let held: Promise<void> | undefined;
  let release = () => {};
  await page.route(
    (url) => url.pathname === `/api/media-libraries/${made.libraryId}/found-albums`,
    async (route: Route) => {
      await held;
      const state = new URL(route.request().url()).searchParams.get("state");
      const rows = [...states.values()].filter((a) => a.state === state);
      return route.fulfill({ json: { found_albums: rows, total: rows.length } });
    },
  );
  await page.route(/\/api\/found-albums\/\d+\/(ignore|unignore)$/, (route: Route) => {
    const [, id, action] = /\/(\d+)\/(ignore|unignore)$/.exec(new URL(route.request().url()).pathname)!;
    const now = { ...states.get(Number(id))!, state: action === "ignore" ? "ignored" : "pending" };
    states.set(now.id, now);
    held = new Promise((resolve) => (release = resolve));
    return route.fulfill({ json: now });
  });
  const views = page.getByRole("radiogroup", { name: "What to show" });
  const rows = listRows(page, isMobile, "Found albums");
  const album = rows.filter({ hasText: "Loose/Night Drive" });
  await page.goto(`/media-libraries/${made.libraryId}/scan`);
  await expect(rows).toHaveCount(3);
  await expect(views.getByRole("radio", { name: /Ignored/ })).toHaveText("Ignored0");

  await album.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: "Ignore" }).click();
  await expect(album).toHaveCount(0);
  await expect(rows).toHaveCount(2);
  await expect(views.getByRole("radio", { name: /To review/ })).toHaveText("To review2");
  await expect(views.getByRole("radio", { name: /Ignored/ })).toHaveText("Ignored1");
  release();

  await views.getByRole("radio", { name: /Ignored/ }).click();
  await expect(album).toBeVisible();
  await album.getByRole("button", { name: "Bring back" }).click();
  await expect(album).toHaveCount(0);
  await expect(views.getByRole("radio", { name: /Ignored/ })).toHaveText("Ignored0");
  await expect(views.getByRole("radio", { name: /To review/ })).toHaveText("To review3");
  release();
});

test("Changes lists what a rescan did, with each Release's title as it loads", async ({ page, smoker }) => {
  const made = await make(page, smoker);
  await mock(page, made);
  await page.goto(`/media-libraries/${made.libraryId}/scan?view=changes`);
  const changes = page.getByRole("list", { name: "Changes" }).getByRole("listitem");
  const forgotten = changes.filter({ hasText: "forgotten: none of its 2 files" });
  await expect(forgotten).toContainText("Forgotten");
  await expect(forgotten).toContainText("Ghost Notes");
  await expect(changes.filter({ hasText: "Moved/Ghost Notes" })).toContainText("from Scan Ensemble/Ghost Notes");
  await pickFilter(page, /Forgotten/, "Kind of change");
  await expect(page).toHaveURL(/kind=forgotten/);
});

test("Changes that a filter leaves empty offer to reset it (#1230)", async ({ page, smoker }) => {
  const made = await make(page, smoker);
  await mock(page, made);
  // The Scan's changes, but none of the kind asked for.
  await page.route("**/api/scans/77/changes**", (route) =>
    new URL(route.request().url()).searchParams.has("kind") ? route.fulfill({ json: [] }) : route.fallback(),
  );
  await page.goto(`/media-libraries/${made.libraryId}/scan?view=changes&kind=gone`);
  await expect(page.getByText("No changes match")).toBeVisible();
  await page.getByRole("main").getByRole("button", { name: "Reset filters" }).last().click();
  await expect(page).not.toHaveURL(/kind=/);
  await expect(page.getByRole("list", { name: "Changes" }).getByRole("listitem").first()).toBeVisible();
});

test("Start Scan asks where new Digital Copies go and whether to look up", async ({ page, smoker }) => {
  const made = await make(page, smoker);
  const seen = await mock(page, made);
  await page.goto(`/media-libraries/${made.libraryId}/scan`);
  await page.getByRole("button", { name: "Start Scan" }).first().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("checkbox", { name: "Look them up on MusicBrainz and Discogs" }).click();
  await dialog.getByRole("button", { name: "Start Scan" }).click();
  await expect.poll(() => seen.started.at(-1)).toMatchObject({ look_up: true });
  await expect(dialog).toHaveCount(0);
});

test("the Scan is an Administrator's", async ({ page, smoker }) => {
  const made = await make(page, smoker);
  await signIn(page, `${smoker.name} member`, { admin: false });
  await page.goto(`/media-libraries/${made.libraryId}`);
  await expect(page.getByTestId("admin-notice")).toBeVisible();
  // Holdings and History, for everyone; Scan is an Administrator's (#541).
  const tabs = page.getByRole("navigation", { name: made.libraryName });
  await expect(tabs.getByRole("link", { name: "History" })).toBeVisible();
  await expect(tabs.getByRole("link", { name: /^Scan/ })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Start Scan" })).toHaveCount(0);
});
