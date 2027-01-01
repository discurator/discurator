import type { Page, Route } from "@playwright/test";

import { cardFooter, choose, expect, listRows, pickFilter, sortBy, test } from "./support";

// Collections and Discogs: making a Collection and editing its settings
// against the server, then linking, importing, accepting and resolving
// conflicts with Discogs' side mocked in the browser, since CI can't link
// an account. Each test makes its own Collection.

function stamp(): string {
  return `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
}

async function makeCollection(page: Page, name: string): Promise<{ id: number }> {
  const response = await page.request.post("/api/collections", { data: { name } });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as { id: number };
}

/** The Collection reads as linked to `smoke-user` in every list and lookup. */
async function linkedInTheBrowser(page: Page, id: number) {
  const patch = async (route: Route) => {
    const response = await route.fetch();
    const body = await response.json();
    const linked = (c: { id: number }) => (c.id === id ? { ...c, discogs_username: "smoke-user" } : c);
    await route.fulfill({ response, json: Array.isArray(body) ? body.map(linked) : linked(body) });
  };
  await page.route("**/api/collections", patch);
  await page.route(`**/api/collections/${id}`, (route) =>
    route.request().method() === "GET" ? patch(route) : route.fallback(),
  );
}

const counts = {
  pending: 3,
  matched: 1,
  matched_copy: 1,
  new_release: 0,
  waiting: 0,
  failed: 0,
  needs_review: 1,
  dismissed: 0,
};

function discogsImport(over: Record<string, unknown> = {}) {
  const finished = Date.now() - 10 * 60_000;
  return {
    state: "finished",
    location_id: null,
    started_at: "2026-11-12T20:00:00Z",
    finished_at: new Date(finished).toISOString(),
    items_total: 2,
    items_listed: 2,
    releases_total: 0,
    releases_fetched: 0,
    error: null,
    copies_updated: 3,
    conflicts_found: 2,
    items_suggested: 1,
    suggestions: counts,
    conflicts: 0,
    next_pull_at: new Date(finished + 60 * 60_000).toISOString(),
    ...over,
  };
}

/** A Copy the Collection has, as a suggestion's candidate shows it. */
function candidateCopy(id: number, title: string) {
  return {
    id,
    location_id: null,
    release: {
      id: 500 + id,
      title: { original: title, variants: [], display: { value: title, tag: null } },
      artist_credit: { entries: [], display: "Example Artist", original: "Example Artist" },
    },
  };
}

function suggestion(id: number, title: string, needsReview: boolean, over: Record<string, unknown> = {}) {
  return {
    id,
    collection_id: 0,
    discogs_instance_id: 1000 + id,
    discogs_release: { id: 7789130 + id, title, artist: "Example Artist", artist_credit: [], formats: [], labels: [], year: 2000 },
    discogs_folder_id: 1,
    discogs_folder_name: "Uncategorized",
    dismissed: false,
    media_condition: "VG+",
    sleeve_condition: needsReview ? null : "NM",
    sleeve_type: null,
    notes: null,
    needs_review: needsReview,
    problems: needsReview
      ? [{ field: "Sleeve Condition", value: "OK", message: "names no grade on the Discogs scale" }]
      : [],
    release_warnings: [],
    status: "matched",
    copy_id: null,
    copy_choice: "auto",
    copy_candidates: [],
    ...over,
  };
}

/** Discogs' side of the Collection `id`: everything under `/discogs` and the suggestions. */
async function mockDiscogs(page: Page, id: number, imported: () => Record<string, unknown>) {
  await page.route(`**/api/collections/${id}/discogs`, (route) =>
    route.request().method() === "PUT"
      ? route.fulfill({
          json: {
            discogs_user_id: 1000001,
            username: "smoke-user",
            linked_at: "2026-11-12T20:00:00Z",
            verified_at: "2026-11-12T20:00:00Z",
          },
        })
      : route.fulfill({
          json: {
            secret_key: true,
            account: {
              discogs_user_id: 1000001,
              username: "smoke-user",
              linked_at: "2026-11-12T20:00:00Z",
              verified_at: "2026-11-12T20:00:00Z",
            },
          },
        }),
  );
  await page.route(`**/api/collections/${id}/discogs/folders`, (route) =>
    route.fulfill({ json: { folders: [{ id: 1, name: "Uncategorized", count: 2, position: 1 }], refreshed_at: null } }),
  );
  await page.route(`**/api/collections/${id}/discogs/fields`, (route) =>
    route.fulfill({ json: { fields: [], refreshed_at: null } }),
  );
  await page.route(`**/api/collections/${id}/discogs/import-filter`, (route) =>
    route.fulfill({ json: { formats: [], folder_ids: [], revision: 1, withdrawn: 0 } }),
  );
  await page.route(`**/api/collections/${id}/discogs/pushes?**`, (route) =>
    route.fulfill({ json: { pushes: [], total: 0 } }),
  );
  await page.route(`**/api/collections/${id}/discogs/import`, (route) =>
    route.fulfill({ status: route.request().method() === "POST" ? 202 : 200, json: imported() }),
  );
  await page.route(`**/api/collections/${id}/suggested-copies/accept`, (route) =>
    route.fulfill({
      status: route.request().method() === "POST" ? 202 : 200,
      json: { state: "not_started", total: 0, accepted: 0, skipped: 0, releases_created: 0 },
    }),
  );
  await page.route(`**/api/collections/${id}/suggested-copies?**`, (route) => {
    const query = new URL(route.request().url()).searchParams;
    const all = [
      suggestion(1, "Harbour Songs", false),
      // Unsure: a Copy may be it by name alone.
      suggestion(2, "Undertow", true, {
        copy_candidates: [{ copy: candidateCopy(78, "undertow"), evidence: ["name"] }],
      }),
      // Sure: a Copy the Collection has, by its barcode.
      suggestion(3, "Low Tide", false, {
        status: "matched_copy",
        copy_id: 77,
        copy_candidates: [{ copy: candidateCopy(77, "Low tide"), evidence: ["barcode"] }],
      }),
    ];
    const review = query.get("needs_review");
    const picked =
      query.get("dismissed") === "true"
        ? [suggestion(4, "Slack Water", false, { dismissed: true })]
        : all
            .filter((s) => review == null || s.needs_review === (review === "true"))
            .filter((s) => !query.has("status") || s.status === query.get("status"));
    return route.fulfill({ json: { suggested_copies: picked, total: picked.length, discogs_folders: [], formats: [] } });
  });
}

test("makes a Collection, renames it and deletes it", async ({ page, isMobile, smoker }) => {
  const name = `Smoke ${stamp()}`;
  await page.goto("/collections");
  await page.getByRole("button", { name: "New Collection" }).first().click();
  const dialog = page.getByRole("dialog", { name: "New Collection" });
  await dialog.getByLabel("Name").fill(name);
  await dialog.getByRole("button", { name: "Create Collection" }).click();
  await expect(page).toHaveURL(/\/collections\/\d+$/);
  await expect(page.getByRole("navigation", { name }).getByRole("link", { name: "Settings" })).toHaveAttribute(
    "aria-current",
    "page",
  );

  await page.getByLabel("Name").fill(`${name} renamed`);
  await cardFooter(page, isMobile, "Collection").getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  // In the header, or in its More menu on phones.
  if (isMobile) await page.getByRole("button", { name: "Collection actions" }).click();
  await page.getByRole(isMobile ? "menuitem" : "button", { name: "Delete Collection" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete Collection" }).click();
  await expect(page).toHaveURL(/\/collections$/);
  // The toast names it (#404), so look for it in the list, not anywhere on
  // the page, once the list has loaded.
  await expect(page.getByText(`${name} renamed is deleted`, { exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: smoker.collection.name, exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: `${name} renamed`, exact: true })).toHaveCount(0);
});

test("links a Collection to Discogs and accepts its first import", async ({ page, isMobile }) => {
  const name = `Smoke ${stamp()}`;
  const { id } = await makeCollection(page, name);
  let state: Record<string, unknown> = discogsImport({ state: "not_started", conflicts: 0 });
  await mockDiscogs(page, id, () => state);
  let linkedToken: unknown;
  await page.route(`**/api/collections/${id}/discogs`, async (route) => {
    if (route.request().method() !== "PUT") return route.fallback();
    linkedToken = route.request().postDataJSON().token;
    await linkedInTheBrowser(page, id);
    state = discogsImport({ conflicts: 0 });
    return route.fallback();
  });
  let accepted: unknown;
  await page.route(`**/api/collections/${id}/suggested-copies/accept`, (route) => {
    if (route.request().method() === "POST") accepted = route.request().postDataJSON();
    return route.fallback();
  });
  let chosen: unknown;
  await page.route(`**/api/collections/${id}/suggested-copies`, (route) => {
    if (route.request().method() !== "PATCH") return route.fallback();
    chosen = route.request().postDataJSON();
    return route.fulfill({ json: { changed: 1 } });
  });

  await page.goto("/collections");
  await page.getByRole("link", { name: `Open ${name}` }).click();
  await page.getByRole("navigation", { name }).getByRole("link", { name: "Discogs" }).click();
  await page.getByRole("button", { name: "Link to Discogs" }).click();
  const dialog = page.getByRole("dialog", { name: `Link ${name} to Discogs` });
  await dialog.getByLabel("Personal access token").and(page.locator("input")).fill("  smoke-token ");
  await dialog.getByRole("button", { name: "Link and import" }).click();
  await expect(page).toHaveURL(new RegExp(`/collections/${id}\\?tab=suggested`));
  expect(linkedToken).toBe("smoke-token");

  const rows = listRows(page, isMobile, "Suggested Copies");
  await expect(rows.filter({ hasText: "Harbour Songs" })).toBeVisible();
  // The item that is a Copy already shows the Copy as written, and why.
  await expect(page.getByText("Existing Copy")).toBeVisible();
  await page.getByRole("button", { name: "Details of Low Tide" }).click();
  const low = page.getByRole("radiogroup", { name: "Which Copy is Low Tide" });
  await expect(low.getByRole("radio", { name: "Low tide" })).toBeChecked();
  await expect(low.getByText("Example Artist · Matches by barcode", { exact: true })).toBeVisible();
  // The unsure one says so, and opens on which Copy it is and what else it needs a look for.
  await expect(rows.getByText("May be a Copy you have: pick it, or New Copy.")).toBeVisible();
  await page.getByRole("button", { name: "Details of Undertow" }).click();
  await expect(page.getByText("“OK” names no grade")).toBeVisible();
  const which = page.getByRole("radiogroup", { name: "Which Copy is Undertow" });
  await expect(which.getByRole("radio", { checked: true })).toHaveCount(0);
  await expect(which.getByText("Example Artist · Matches by artist and title", { exact: true })).toBeVisible();
  await which.getByRole("radio", { name: "undertow" }).click();
  await expect.poll(() => chosen).toEqual({ suggestions: [2], copy_id: 78 });
  // The kinds are under Filters, with their counts.
  await pickFilter(page, /^Matches a Copy/);
  await expect(page.getByRole("button", { name: "Remove Kind: Matches a Copy" })).toBeVisible();
  await page.getByRole("button", { name: "Remove Kind: Matches a Copy" }).click();
  // A kind there are none of says so, with the way back (#1225).
  await pickFilter(page, /^New Release from Discogs/);
  await expect(page.getByText("No Suggested Copies match")).toBeVisible();
  // The empty list's, after the one beside the filter's chip.
  await page.getByRole("button", { name: "Reset filters" }).last().click();
  await expect(rows.filter({ hasText: "Harbour Songs" })).toBeVisible();
  // Picked ones have their actions in the picks bar above the table (#530),
  // in place of accepting the whole filter.
  await page.getByRole("checkbox", { name: "Pick Harbour Songs" }).click();
  const picked = page.getByRole("region", { name: "Picks" });
  await expect(picked).toContainText("1 picked");
  await expect(picked.getByRole("button", { name: "Accept 1 Copy" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Accept 2 Copies" })).toHaveCount(0);
  await picked.getByRole("button", { name: "Dismiss" }).click();
  await expect.poll(() => chosen).toEqual({ suggestions: [1], dismissed: true });
  await expect(picked).toHaveCount(0);
  await expect(page.getByText("1 that needs a look is left out")).toBeVisible();
  await page.getByRole("button", { name: "Accept 2 Copies" }).click();
  await expect.poll(() => accepted).toEqual({ suggestions: "all", status: null, needs_review: false });
  // A dismissed one can be brought back.
  await page.getByRole("radio", { name: /^Dismissed/ }).click();
  await page.getByRole("checkbox", { name: "Pick Slack Water" }).click();
  await picked.getByRole("button", { name: "Bring back" }).click();
  await expect.poll(() => chosen).toEqual({ suggestions: [4], dismissed: false });
  await expect(page.getByText("Brought back")).toBeVisible();
});

test("Suggested Copies are filtered and sorted, and Accept takes what's listed alone (#1235)", async ({ page, isMobile }) => {
  const name = `Smoke ${stamp()}`;
  const { id } = await makeCollection(page, name);
  await linkedInTheBrowser(page, id);
  await mockDiscogs(page, id, () => discogsImport({ conflicts: 0 }));
  // As the server filters and sorts them: each with its folder and Format.
  const all = [
    { row: suggestion(1, "Harbour Songs", false), folder: 1, format: "cd", year: 1998 },
    { row: suggestion(2, "Harbour Lights", true), folder: 2, format: "cd", year: 2004 },
    { row: suggestion(3, "Low Tide", false), folder: 2, format: "vinyl", year: 1971 },
    { row: suggestion(4, "Undertow", false), folder: 2, format: "cd", year: 1985 },
  ];
  const folders = [
    { id: 1, name: "Uncategorized", count: 1 },
    { id: 2, name: "Jazz", count: 3 },
  ];
  const formats = [
    { format: "cd", count: 3 },
    { format: "vinyl", count: 1 },
  ];
  const listed = (q: string | null, inFolders: string[], ofFormats: string[]) =>
    all.filter(
      (one) =>
        (!q || one.row.discogs_release.title.toLowerCase().includes(q.toLowerCase())) &&
        (!inFolders.length || inFolders.includes(String(one.folder))) &&
        (!ofFormats.length || ofFormats.includes(one.format)),
    );
  await page.route(`**/api/collections/${id}/suggested-copies?**`, (route) => {
    const query = new URL(route.request().url()).searchParams;
    const review = query.get("needs_review");
    const found = listed(query.get("q"), query.getAll("discogs_folder_id"), query.getAll("format")).filter(
      (one) => review == null || one.row.needs_review === (review === "true"),
    );
    if (query.get("sort") === "year") found.sort((a, b) => (query.get("order") === "desc" ? b.year - a.year : a.year - b.year));
    return route.fulfill({
      json: { suggested_copies: found.map((one) => one.row), total: found.length, discogs_folders: folders, formats },
    });
  });
  const accepted: Record<string, unknown>[] = [];
  await page.route(`**/api/collections/${id}/suggested-copies/accept`, (route) => {
    if (route.request().method() === "POST") accepted.push(route.request().postDataJSON() as Record<string, unknown>);
    return route.fallback();
  });

  await page.goto(`/collections/${id}?tab=suggested`);
  const rows = listRows(page, isMobile, "Suggested Copies");
  await expect(rows).toHaveCount(4);
  await sortBy(page, isMobile, "Discogs item", "Year, newest first");
  await expect(rows.first()).toContainText("Harbour Lights");
  await expect(rows.last()).toContainText("Low Tide");

  // A folder and a Format, each with its count, then the text over both.
  await pickFilter(page, /^Jazz/);
  await expect(rows).toHaveCount(3);
  await expect(page.getByRole("button", { name: "Remove Discogs folder: Jazz" })).toBeVisible();
  await pickFilter(page, /^CD/);
  await expect(rows).toHaveCount(2);
  const field = page.getByRole("searchbox", { name: "Filter Suggested Copies" });
  await expect(field).toHaveAttribute("placeholder", "Filter titles, Artists…");
  await field.fill("under");
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText("Undertow");
  // Accepting sends every filter of the list, so nothing it doesn't show is accepted.
  await page.getByRole("button", { name: "Accept 1 Copy" }).click();
  await expect
    .poll(() => accepted)
    .toEqual([
      { suggestions: "all", status: null, needs_review: false, q: "under", discogs_folder_ids: [2], formats: ["cd"] },
    ]);

  // Cleared, the count and what it sends are of everything again.
  await page.getByRole("button", { name: "Reset filters" }).first().click();
  await expect(rows).toHaveCount(4);
  await expect(field).toHaveValue("");
  await expect(page.getByText("1 that needs a look is left out")).toBeVisible();
  await page.getByRole("button", { name: "Accept 3 Copies" }).click();
  await expect.poll(() => accepted[1]).toEqual({ suggestions: "all", status: null, needs_review: false });

  // What the text finds none of says so.
  await field.fill("nothing like it");
  await expect(page.getByText("No Suggested Copies match")).toBeVisible();
  await expect(page.getByRole("button", { name: "Accept 0 Copies" })).toBeDisabled();
  await field.fill("");
  await expect(rows).toHaveCount(4);

  if (isMobile) return;
  // The table's columns are the User's own.
  await page.getByRole("button", { name: "Columns" }).click();
  await page.getByRole("menuitemcheckbox", { name: "Notes" }).click();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("columnheader", { name: "Notes" })).toHaveCount(0);
  await expect
    .poll(
      async () =>
        (await (await page.request.get("/api/me")).json()).preferences.list_views.suggested_copies?.hidden_columns,
    )
    .toEqual(["notes"]);
});

test("shows how syncing stands and resolves conflicts", async ({ page }) => {
  const name = `Smoke ${stamp()}`;
  const { id } = await makeCollection(page, name);
  await linkedInTheBrowser(page, id);
  await mockDiscogs(page, id, () => discogsImport({ conflicts: 2, suggestions: { ...counts, pending: 0 } }));
  const release = {
    id: 1,
    title: { original: "Low Frequencies", variants: [], display: { value: "Low Frequencies", tag: null } },
    artist_credit: { entries: [], display: "Northern Static", original: "Northern Static" },
    medium_count: 1,
    track_count: 1,
    created_at: "2026-11-12T20:00:00Z",
    updated_at: "2026-11-12T20:00:00Z",
  };
  const conflict = (cid: number, field: string, local: unknown, discogs: unknown) => ({
    id: cid,
    copy_id: 77,
    location_id: null,
    release,
    field,
    instance_id: 101,
    local,
    discogs,
    synced_at: "2026-11-11T20:04:00Z",
    found_at: "2026-11-12T20:55:00Z",
    updated_at: "2026-11-12T20:55:00Z",
  });
  await page.route(`**/api/collections/${id}/discogs/conflicts?**`, (route) =>
    route.fulfill({
      json: {
        conflicts: [conflict(1, "media_condition", "VG", "VG+"), conflict(2, "notes", "Small scratch", "Plays fine")],
        total: 2,
      },
    }),
  );
  let decisions: unknown;
  await page.route(`**/api/collections/${id}/discogs/conflicts/resolve`, (route) => {
    decisions = route.request().postDataJSON();
    return route.fulfill({ json: { resolved: [1], refused: [] } });
  });

  // Its card names Discogs, which nothing else on the list does.
  await page.goto("/collections");
  const card = page.getByRole("region", { name }).or(page.locator("section").filter({ hasText: name }));
  await expect(card.getByText("2 Discogs conflicts")).toBeVisible();

  await page.goto(`/collections/${id}?tab=discogs`);
  await expect(page.getByText("Pull · every hour")).toBeVisible();
  await expect(page.getByText("3 changes applied, 2 Discogs conflicts, 1 new item suggested")).toBeVisible();
  await expect(page.getByText("2 fields were changed both here and on Discogs")).toBeVisible();
  await page.getByRole("button", { name: "Resolve" }).click();

  await expect(page).toHaveURL(/tab=conflicts/);
  await expect(page.getByText("Discurator: VG · Very Good (changed here since", { exact: false })).toBeVisible();
  await expect(page.getByText("2 fields in 1 Copy · 0 decided")).toBeVisible();
  await page.getByRole("radio", { name: "Keep Discurator's" }).first().click();
  await page.getByRole("radio", { name: "Take Discogs'" }).nth(1).click();
  await page.getByRole("button", { name: "Apply 2 decisions" }).click();
  await expect
    .poll(() => decisions)
    .toEqual({
      decisions: [
        { conflict_id: 1, keep: "discurator" },
        { conflict_id: 2, keep: "discogs" },
      ],
    });
  await expect(page.getByText("1 Discogs conflict resolved")).toBeVisible();
});

test("maps the account's own condition options to grades, from the import's pointer", async ({ page }) => {
  const name = `Smoke ${stamp()}`;
  const { id } = await makeCollection(page, name);
  await linkedInTheBrowser(page, id);
  await mockDiscogs(page, id, () => discogsImport());
  const option = (value: string, grade: string | null, condition: unknown, pushed = false) => ({
    value,
    grade,
    condition,
    pushed,
  });
  const field = (fid: number, fname: string, role: string, options: unknown[]) => ({
    id: fid,
    name: fname,
    kind: "dropdown",
    position: fid,
    public: true,
    role,
    lines: null,
    options,
  });
  await page.route(`**/api/collections/${id}/discogs/fields`, (route) =>
    route.fulfill({
      json: {
        refreshed_at: null,
        fields: [
          field(1, "Media Condition", "media_condition", [
            option("Mint (M)", "M", { grade: "M", mapped: false }, true),
            option("Very Good (VG)", "VG", { grade: "VG", mapped: false }, true),
            option("Needs Cleaning", null, { grade: "VG", mapped: true }),
          ]),
          field(2, "Sleeve Condition", "sleeve_condition", [
            option("OK", null, null),
            option("Case replaced", null, { grade: "Generic", mapped: true }, true),
            option("Generic", "Generic", { grade: "Generic", mapped: false }),
          ]),
        ],
      },
    }),
  );
  let saved: unknown;
  // The first save is refused: someone saved the mapping meanwhile (#283).
  let revision = 4;
  const ifMatches: (string | undefined)[] = [];
  await page.route(`**/api/collections/${id}/discogs/condition-mapping`, async (route) => {
    if (route.request().method() === "PUT") {
      ifMatches.push(route.request().headers()["if-match"]);
      if (ifMatches.length === 1) {
        revision = 5;
        return route.fulfill({
          status: 412,
          json: { code: "precondition_failed", message: "The Condition mapping has changed since then." },
        });
      }
      saved = route.request().postDataJSON();
      return route.fulfill({ json: { ...(saved as object), revision: revision + 1 } });
    }
    return route.fulfill({
      json: {
        revision,
        options: [
          { field_id: 1, value: "Needs Cleaning", grade: "VG" },
          { field_id: 2, value: "Case replaced", grade: "Generic" },
        ],
        pushed: [
          { field_id: 1, grade: "VG", value: "Very Good (VG)" },
          { field_id: 2, grade: "Generic", value: "Case replaced" },
        ],
      },
    });
  });
  let importedAgain = false;
  await page.route(`**/api/collections/${id}/discogs/import`, (route) => {
    if (route.request().method() === "POST") importedAgain = true;
    return route.fulfill({ status: route.request().method() === "POST" ? 202 : 200, json: discogsImport() });
  });

  // The first import's suggestions that need a look point at the mapping.
  await page.goto(`/collections/${id}?tab=suggested`);
  await expect(
    page.getByText("Some suggestions need a look because a Sleeve Condition option isn't mapped: “OK”.", { exact: false }),
  ).toBeVisible();
  await page.getByRole("button", { name: "Run the import again" }).click();
  await expect.poll(() => importedAgain).toBe(true);
  await page.getByRole("button", { name: "Map Condition options" }).click();

  const card = page.locator("section").filter({ has: page.getByRole("heading", { name: "Condition options" }) });
  await expect(card.getByText("1 Sleeve Condition option isn't mapped yet.", { exact: false })).toBeVisible();
  await expect(card.getByText("Not mapped")).toBeVisible();
  await card.getByRole("button", { name: "Edit Condition options" }).click();
  // The card's form, which fills the screen on phones.
  await expect(page.getByText("1 option to map")).toBeVisible();
  // Read from their text: listed, not editable.
  await expect(page.getByText("Mint (M) · Very Good (VG) · Generic")).toBeVisible();

  await choose(
    page.getByRole("group", { name: "Sleeve Condition" }).getByRole("combobox", { name: "OK, Grade" }).first(),
    /^VG\+/,
  );
  await expect(page.getByText("Every option mapped")).toBeVisible();
  // "Needs Cleaning" and "Very Good (VG)" both mean VG: pick which is pushed.
  await page.getByRole("radiogroup", { name: "VG is pushed as" }).getByRole("radio", { name: "Needs Cleaning" }).click();
  const save = page.getByRole("button", { name: "Save", exact: true });
  await save.click();
  await expect(page.getByText("This condition mapping was saved elsewhere while you were editing.", { exact: false })).toBeVisible();
  await expect(save).toBeDisabled();
  await page.getByRole("button", { name: "Reload" }).click();
  await expect(page.getByText("Every option mapped")).toBeVisible();
  await save.click();
  await expect
    .poll(() => saved)
    .toEqual({
      options: [
        { field_id: 1, value: "Needs Cleaning", grade: "VG" },
        { field_id: 2, value: "OK", grade: "VG+" },
        { field_id: 2, value: "Case replaced", grade: "Generic" },
      ],
      pushed: [
        { field_id: 1, grade: "VG", value: "Needs Cleaning" },
        { field_id: 2, grade: "Generic", value: "Case replaced" },
      ],
    });
  await expect(page.getByText("Condition options saved")).toBeVisible();
  expect(ifMatches).toEqual(['"4"', '"5"']);
});

test("lists the pushes that need a look, and retries the failed ones", async ({ page }) => {
  const name = `Smoke ${stamp()}`;
  const { id } = await makeCollection(page, name);
  // A real Copy, so its update names it and opens its Sheet.
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const artist = await post("/api/artists", { name: { original: `Northern Static ${stamp()}`, variants: [] } });
  const release = await post("/api/releases", {
    title: { original: "Low Frequencies", variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
    media: [{ position: 1, tracks: [{ position: 1, title: { original: "Hum", variants: [] } }] }],
  });
  const copy = await post("/api/copies", { release_id: release.id, collection_id: id });
  await linkedInTheBrowser(page, id);
  await mockDiscogs(page, id, () => discogsImport());
  const push = (pid: number, over: Record<string, unknown>) => ({
    id: pid,
    collection_id: id,
    copy_id: null,
    kind: "update",
    state: "failed",
    attempts: 1,
    problems: [],
    error: null,
    instance_id: null,
    username: null,
    reason: null,
    next_attempt_at: null,
    waiting: false,
    created_at: "2026-11-10T20:00:00Z",
    updated_at: "2026-11-11T20:12:00Z",
    finished_at: "2026-11-11T20:12:00Z",
    ...over,
  });
  const failed = [
    push(91, {
      kind: "remove",
      instance_id: 48213,
      username: "smoke-user",
      reason: "deleted",
      attempts: 3,
      error: "Discogs refused the token. Replace it under Discogs account, then retry.",
    }),
    push(92, { copy_id: copy.id, error: "The folder “Imports 2019” no longer exists on Discogs." }),
  ];
  const problems = [
    push(93, {
      copy_id: copy.id,
      state: "done",
      problems: [{ field: "Sleeve Condition", message: "none of smoke-user's options means VG+." }],
    }),
  ];
  await page.route(`**/api/collections/${id}/discogs/pushes?**`, (route) => {
    const query = new URL(route.request().url()).searchParams;
    const list = query.get("state") === "failed" ? failed : query.get("has_problems") === "true" ? problems : [];
    return route.fulfill({ json: { pushes: list, total: list.length } });
  });
  const retried: string[] = [];
  await page.route("**/api/discogs-pushes/*/retry", (route) => {
    retried.push(new URL(route.request().url()).pathname.split("/")[3]);
    return route.fulfill({ status: 202, json: { ...failed[0], state: "pending" } });
  });

  await page.goto(`/collections/${id}?tab=discogs`);
  await expect(page.getByRole("navigation", { name }).getByRole("link", { name: /^Discogs.*3 need a look/ })).toBeVisible();
  await page.getByRole("button", { name: "2 failed · 1 done with problems" }).click();
  const card = page.locator("section").filter({ has: page.getByRole("heading", { name: "Needs a look" }) });
  const failedList = card.getByRole("list", { name: /^Failed/ });
  const removal = failedList.getByRole("listitem").filter({ hasText: "Removal of item 48213" });
  await expect(removal).toBeInViewport();
  await expect(removal.getByText("Its Copy was deleted on", { exact: false })).toBeVisible();
  await expect(removal.getByText("Discogs refused the token.", { exact: false })).toBeVisible();
  await expect(removal.getByText("3 attempts", { exact: false })).toBeVisible();
  await expect(failedList.getByRole("button", { name: "Low Frequencies", exact: true })).toBeVisible();
  const withProblems = card.getByRole("list", { name: /^Done with problems/ });
  await expect(withProblems.getByText("none of smoke-user's options means VG+.")).toBeVisible();
  await expect(withProblems.getByRole("button", { name: "Map options" })).toBeVisible();

  // One, then every failed one.
  await removal.getByRole("button", { name: "Retry" }).click();
  await expect.poll(() => retried).toEqual(["91"]);
  await card.getByRole("button", { name: "Retry 2 failed" }).click();
  await expect.poll(() => retried).toEqual(["91", "91", "92"]);

  // The update's title opens its Copy.
  await failedList.getByRole("button", { name: "Low Frequencies", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`copy=${copy.id}`));
});

test("sets what a Collection imports from Discogs", async ({ page }) => {
  const name = `Smoke ${stamp()}`;
  const { id } = await makeCollection(page, name);
  await linkedInTheBrowser(page, id);
  await mockDiscogs(page, id, () => discogsImport({ items_skipped: 40 }));
  await page.route(`**/api/collections/${id}/discogs/folders`, (route) =>
    route.fulfill({
      json: {
        folders: [
          { id: 0, name: "All", count: 3, position: 0 },
          { id: 1, name: "Uncategorized", count: 1, position: 1 },
          { id: 2000001, name: "Shelf CDs", count: 2, position: 2 },
        ],
        refreshed_at: null,
      },
    }),
  );
  let kept = { formats: [] as string[], folder_ids: [] as number[], revision: 1, withdrawn: 0 };
  let saved: unknown;
  let ifMatch: string | undefined;
  await page.route(`**/api/collections/${id}/discogs/import-filter`, (route) => {
    if (route.request().method() === "PUT") {
      saved = route.request().postDataJSON();
      ifMatch = route.request().headers()["if-match"];
      kept = { ...(saved as typeof kept), revision: kept.revision + 1, withdrawn: 2 };
    }
    return route.fulfill({ json: kept });
  });

  await page.goto(`/collections/${id}?tab=discogs`);
  await expect(page.getByText("40 left out by the filter", { exact: false })).toBeVisible();
  const card = page.locator("section").filter({ has: page.getByRole("heading", { name: "What it imports" }) });
  await expect(card.getByText("Any Format")).toBeVisible();
  await expect(card.getByText("Any folder")).toBeVisible();

  await card.getByRole("button", { name: "Edit What it imports" }).click();
  // A format Discogs has, as Discogs spells it, and one it may not.
  const formats = page.getByRole("combobox", { name: "Formats" });
  await formats.fill("cd");
  await formats.press("Enter");
  await formats.fill("Hybrid");
  await formats.press("Enter");
  await expect(page.getByText("CD or Hybrid, any folder")).toBeVisible();
  await page.getByRole("button", { name: "Remove Hybrid" }).click();
  await page.getByRole("checkbox", { name: "Shelf CDs" }).click();
  await expect(page.getByText("CD only, 1 folder")).toBeVisible();
  await page.getByRole("button", { name: "Save", exact: true }).click();

  await expect.poll(() => saved).toEqual({ formats: ["CD"], folder_ids: [2000001] });
  expect(ifMatch).toBe('"1"');
  await expect(page.getByText("2 Suggested Copies it doesn't take were withdrawn.")).toBeVisible();
  await expect(card.getByText("CD only", { exact: true })).toBeVisible();
  await expect(card.getByText("Shelf CDs")).toBeVisible();
});
