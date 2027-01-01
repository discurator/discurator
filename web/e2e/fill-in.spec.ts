import type { Request, Route } from "@playwright/test";

import { expect, listRows, test } from "./support";

// Fill-in pull (#877): started from the Releases list's picks, its dialog
// (each field's source and count, Fetch again, refused while one runs),
// its card while it runs and its task in the status bar, Stop, and the
// result with its counts by field, the failed listed and tried again, and
// Undo… of its Change set. The Releases are real; the run is mocked
// (`page.route`), since one runs at a time for the whole server and a real
// one asks MusicBrainz and Discogs.

const started = new Date(Date.now() - 60 * 60 * 1000).toISOString();
const finishedAt = new Date().toISOString();

const fields = {
  packaging: "discogs",
  comes_with: "discogs",
  status: "musicbrainz",
  original_date: "musicbrainz",
  labels: "musicbrainz",
};

/** Why the rest of a field's weren't filled (#946). */
const notes: Record<string, Record<string, number>> = {
  packaging: { source_empty: 9 },
  original_date: { had_value: 12 },
  labels: { not_linked: 3, no_snapshot: 1 },
};

const text = (original: string) => ({ original, variants: [], display: { value: original, tag: null } });
const label = (title: string) => ({
  title: text(title),
  artist_credit: { entries: [], original: "Mina Kurosawa", display: "Mina Kurosawa" },
});

function run(state: string, extra: Record<string, unknown> = {}) {
  return {
    state,
    started_at: started,
    started_by: "Alex",
    user_id: 1,
    finished_at: state === "running" ? null : finishedAt,
    release_fields: fields,
    artist_fields: {},
    fetch_again: false,
    total: 40,
    done: state === "running" ? 12 : 40,
    filled: state === "running" ? 9 : 35,
    unchanged: 2,
    skipped: 1,
    failed: state === "running" ? 0 : 2,
    error: null,
    change_set_id: state === "running" ? null : 9_877_001,
    field_results: Object.keys(fields).map((field, i) => ({
      field,
      filled: 30 - i,
      entries: 0,
      had_value: 0,
      source_empty: 0,
      not_linked: 0,
      no_snapshot: 0,
      ...notes[field],
    })),
    items: [
      { kind: "release", id: 9_877_101, outcome: "failed", reason: "discogs refused the token", label: label("Paper Lanterns") },
      { kind: "release", id: 9_877_102, outcome: "failed", reason: "discogs refused the token", label: null },
      {
        kind: "release",
        id: 9_877_103,
        outcome: "skipped",
        reason: "no MusicBrainz Snapshot kept",
        label: label("Kaze no Uta"),
      },
    ],
    ...extra,
  };
}

function previewOf(body: { release_fields: Record<string, string>; fetch_again: boolean }, running: unknown) {
  return {
    releases: 40,
    artists: 0,
    discogs_account: true,
    running,
    fields: Object.entries(body.release_fields).map(([field, source]) => ({
      field,
      source,
      to_fill: field === "packaging" ? (source === "discogs" ? 21 : 12) : 18,
      has_value: field === "original_date" ? 6 : 0,
      no_snapshot: 3,
      not_linked: source === "discogs" ? 5 : 2,
    })),
  };
}

// Split in two at the result (#963): with four page loads and two dialogs,
// the one test ran past its 30 s on a loaded CI runner, at its end.
test("a Fill-in pull starts from the Releases list's picks, runs, and is stopped", async ({
  page,
  isMobile,
  smoker,
}) => {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const artist = await post("/api/artists", { name: { original: `Fill-in Artist ${stamp}`, variants: [] } });
  const ids: number[] = [];
  for (const title of ["Casa Azul", "Glasshouse"]) {
    const release = await post("/api/releases", {
      title: { original: `${title} ${stamp}`, variants: [] },
      artist_credit: { entries: [{ artist_id: artist.id }] },
    });
    await post("/api/copies", { release_id: release.id, collection_id: smoker.collection.id });
    ids.push(release.id);
  }
  const sent: Request[] = [];
  let current: unknown = null;
  let running: unknown = null;
  await page.route(/\/api\/fill-in-pull$/, (route: Route) => {
    if (route.request().method() === "POST") {
      sent.push(route.request());
      current = run("running");
      return route.fulfill({ status: 202, json: current });
    }
    return route.fulfill({ json: { pull: current } });
  });
  await page.route(/\/api\/fill-in-pull\/preview$/, (route: Route) =>
    route.fulfill({ json: previewOf(route.request().postDataJSON(), running) }),
  );
  await page.route(/\/api\/fill-in-pull\/cancel$/, (route: Route) => {
    sent.push(route.request());
    current = run("cancelled", { stopped_by: "user", done: 12, filled: 9, failed: 0 });
    return route.fulfill({ json: current });
  });

  await page.goto(`/releases?q=${stamp}`);
  const rows = listRows(page, isMobile, "Releases");
  await expect(rows).toHaveCount(2);
  for (const title of ["Casa Azul", "Glasshouse"]) {
    await page.getByRole("checkbox", { name: `Pick ${title} ${stamp}` }).check();
  }
  const picks = page.getByRole("region", { name: "Picks" });

  // One running: the dialog says whose, and won't start another.
  running = run("running", { started_by: "Sam" });
  await picks.getByRole("button", { name: "Fill-in pull…" }).click();
  const dialog = page.getByRole("dialog", { name: /^Fill-in pull over / });
  await expect(dialog).toContainText("Sam’s Fill-in pull over 40 Releases is running: 12 of 40.");
  await expect(dialog.getByRole("button", { name: "Start the Fill-in pull" })).toBeDisabled();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  running = null;

  await picks.getByRole("button", { name: "Fill-in pull…" }).click();
  await expect(dialog.getByRole("heading", { name: "Fill-in pull over 40 Releases" })).toBeVisible();
  // Each field is a checkbox, described by what it would fill, with where it comes from.
  const field = (name: string) => dialog.getByRole("checkbox", { name, exact: true });
  const from = (name: string, source: string) =>
    dialog.getByRole("radiogroup", { name: `Where ${name} comes from` }).getByRole("radio", { name: source });
  await expect(field("Packaging")).toHaveAccessibleDescription(/21 filled/);
  await expect(field("Original date")).toHaveAccessibleDescription(/6 have one: left alone/);
  await expect(field("Labels")).toHaveAccessibleDescription(/gain entries/);
  // ISRCs aren't in the Snapshots kept: on only with Fetch again.
  await expect(field("ISRCs")).toBeDisabled();
  await expect(dialog).toContainText("Turn on Fetch the sources again first");
  await dialog.getByRole("switch", { name: "Fetch the sources again first" }).click();
  await expect(field("ISRCs")).toBeEnabled();
  await expect(field("Packaging")).toHaveAccessibleDescription(/About 24 filled/);
  await expect(dialog).toContainText("Fetches MusicBrainz and Discogs Snapshots of these 40 Releases first");
  await dialog.getByRole("switch", { name: "Fetch the sources again first" }).click();
  // Discogs' Original date needs its master, so it needs Fetch too.
  await from("Original date", "Discogs").click();
  await expect(dialog).toContainText("Discogs’ needs its master");
  await from("Original date", "MusicBrainz").click();
  await from("Labels", "MusicBrainz").click();
  await field("Genres").uncheck();
  await expect(dialog).toContainText("5 not linked to Discogs, for its fields");
  await expect(dialog).toContainText("5 fields · one change, undone as one");
  await dialog.getByRole("button", { name: "Start the Fill-in pull" }).click();
  await expect.poll(() => sent.find((r) => r.method() === "POST")?.postDataJSON()).toMatchObject({
    release_fields: fields,
    fetch_again: false,
  });
  expect([...(sent.find((r) => r.method() === "POST")?.postDataJSON().releases.ids ?? [])].sort()).toEqual(
    [...ids].sort(),
  );
  await expect(page.getByText("Fill-in pull started")).toBeVisible();

  // Running: a card on the list, and a task in the status bar, with Stop.
  const card = page.locator("section").filter({ has: page.getByRole("heading", { name: /Fill-in pull/ }) });
  await expect(card).toContainText("Fill-in pull running");
  await expect(card).toContainText("Started by Alex");
  await expect(card.getByRole("progressbar", { name: "Filling" })).toBeVisible();
  await expect(card).toContainText("12 of 40 Releases");
  if (!isMobile) {
    await page.getByRole("region", { name: "Status bar" }).getByRole("button", { name: /^Show \d/ }).click();
    const tasks = page.getByRole("region", { name: "Status bar" });
    await expect(tasks).toContainText("40 Releases · filling 12 of 40 · started by Alex");
  }
  await card.getByRole("button", { name: "Stop Fill-in pull" }).click();
  await expect.poll(() => sent.some((r) => r.url().endsWith("/api/fill-in-pull/cancel"))).toBe(true);
  await expect(card).toContainText("Fill-in pull stopped by User");
  await expect(card.getByRole("button", { name: "Carry on" })).toBeVisible();
});

test("a Fill-in pull's result counts by field, lists the failed and tries them again, and is undone", async ({
  page,
}) => {
  // The list matches nothing: the card is above it whatever it shows.
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const sent: Request[] = [];
  let current: unknown = run("finished");
  let reads = 0;
  await page.route(/\/api\/fill-in-pull$/, (route: Route) => {
    if (route.request().method() === "POST") {
      sent.push(route.request());
      current = run("running");
      return route.fulfill({ status: 202, json: current });
    }
    reads += 1;
    return route.fulfill({ json: { pull: current } });
  });
  const undone: Request[] = [];
  await page.route(/\/api\/change-sets\/9877001$/, (route: Route) =>
    route.fulfill({
      json: {
        id: 9_877_001,
        made_at: finishedAt,
        via: "system",
        run: "fill_in",
        user: { id: 1, name: "Alex", removed: false },
        change_count: 3,
        changes: [],
        counts: [],
        undone_by: [],
      },
    }),
  );
  await page.route(/\/api\/change-sets\/9877001\/undo$/, (route: Route) => {
    if (route.request().method() === "POST") {
      undone.push(route.request());
      return route.fulfill({ json: { change_set_id: 9_877_002, objects: [] } });
    }
    return route.fulfill({
      json: {
        change_set_id: 9_877_001,
        possible: true,
        objects: [
          {
            object: "release",
            id: 9_877_201,
            label: "Harbour Nights",
            action: "put_back",
            fields: [
              { field: "packaging", old: null, new: "digipak" },
              { field: "status", old: null, new: "official" },
            ],
            left_out: [{ field: "labels", reason: "changed_since", message: "it was edited afterwards" }],
          },
        ],
      },
    });
  });
  await page.goto(`/releases?q=${stamp}`);
  const card = page.locator("section").filter({ has: page.getByRole("heading", { name: /Fill-in pull/ }) });
  await expect(card).toContainText("Fill-in pull finished");
  await expect(card).toContainText("Alex’s");
  // A count and its words, whichever comes first.
  await expect(card).toContainText(/35\s*Releases filled in|Releases filled in\s*35/);
  await expect(card).toContainText(/Packaging\s*30 filled/);
  // Why the others weren't, as the design says it (#946).
  await expect(card).toContainText("9 left empty: Discogs didn't say");
  await expect(card).toContainText("12 had one already: left alone");
  await expect(card).toContainText("3 not linked to MusicBrainz · 1 without a Snapshot");
  await expect(card.getByRole("link", { name: "See it in Recent Changes" })).toHaveAttribute(
    "href",
    /\/recent-changes\?set=9877001/,
  );

  await card.getByRole("button", { name: "List the 2 failed" }).click();
  const items = page.getByRole("dialog", { name: "2 Releases failed" });
  await expect(items).toBeVisible();
  await expect(items).toContainText("Discogs refused the token");
  // Named from the result itself, with no request of their own.
  await expect(items.getByRole("link", { name: "Paper Lanterns" })).toBeVisible();
  await expect(items).toContainText("Mina Kurosawa · Discogs refused the token");
  await expect(items).toContainText("Release 9877102, deleted since");
  await items.getByRole("button", { name: "Try those 2 again" }).click();
  await expect
    .poll(() => sent.filter((r) => r.method() === "POST" && r.url().endsWith("/api/fill-in-pull")).at(-1)?.postDataJSON())
    .toMatchObject({ release_fields: fields, releases: { ids: [9_877_101, 9_877_102] } });

  current = run("finished");
  await page.reload();
  await card.getByRole("button", { name: "Undo…" }).click();
  const undo = page.getByRole("dialog", { name: /^Undo / });
  await expect(undo).toContainText("A Fill-in pull, started by Alex.");
  await expect(undo).toContainText("Harbour Nights");
  await undo.getByRole("button", { name: "Undo 2 fields" }).click();
  await expect.poll(() => undone.length).toBe(1);

  // Closed, the result stays closed.
  await card.getByRole("button", { name: "Close" }).click();
  await expect(card).toHaveCount(0);
  const before = reads;
  await page.reload();
  await expect(page.getByText("No Releases match")).toBeVisible();
  await expect.poll(() => reads).toBeGreaterThan(before);
  await expect(card).toHaveCount(0);
});

test("a running Fill-in pull shows on the Artists list it was started from, on phones too", async ({ page }) => {
  await page.route(/\/api\/fill-in-pull$/, (route: Route) =>
    route.fulfill({
      json: {
        pull: run("running", {
          release_fields: {},
          artist_fields: { artist_type: "musicbrainz", area: "musicbrainz" },
          field_results: [
            { field: "artist_type", filled: 4 },
            { field: "area", filled: 3 },
          ],
        }),
      },
    }),
  );
  await page.goto("/artists");
  const card = page.locator("section").filter({ has: page.getByRole("heading", { name: "Fill-in pull running" }) });
  await expect(card).toContainText("40 Artists · Type and Area");
  await page.goto("/releases");
  await expect(page.getByRole("heading", { level: 1, name: "Releases" })).toBeVisible();
  await expect(card).toHaveCount(0);
});
