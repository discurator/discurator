import type { Page, Route } from "@playwright/test";

import { expect, type Smoker, test } from "./support";

// Copy editing: the Sheet over the page it was opened from, saving every
// field (a Disc's media condition included), the Location picker, the
// Discogs states, and moving Copies from Browse. Each test makes its own
// Release and Copies, in the worker's Collection (support.ts), so it never
// changes the seed's.

type Made = { stamp: string; collectionId: number; releaseId: number; copyId: number; media: number[] };

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

/** A Release of two Media, and a Copy of it in the worker's Collection. */
async function makeCopy(page: Page, smoker: Smoker): Promise<Made> {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const { collection } = smoker;
  const artist = await post<{ id: number }>(page, "/api/artists", {
    name: { original: `Smoke Artist ${stamp}`, variants: [] },
  });
  const track = (position: number, title: string) => ({
    position,
    title: { original: title, variants: [] },
    length_ms: 200000,
  });
  const release = await post<{ id: number; media: { id: number }[] }>(page, "/api/releases", {
    title: { original: `Smoke Copy ${stamp}`, variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
    date: "2004",
    media: [
      { position: 1, tracks: [track(1, "Harbour"), track(2, "Lanterns")] },
      { position: 2, title: { original: "Bonus tracks", variants: [] }, tracks: [track(1, "Tide")] },
    ],
  });
  const copy = await post<{ id: number }>(page, "/api/copies", {
    release_id: release.id,
    collection_id: collection.id,
  });
  return {
    stamp,
    collectionId: collection.id,
    releaseId: release.id,
    copyId: copy.id,
    media: release.media.map((m) => m.id),
  };
}

/** The Copy's Sheet, named by its Release. */
function sheet(page: Page) {
  return page.getByRole("dialog", { name: /^Smoke Copy/ });
}

/** The Copy's own media condition, under its Discs. */
function copyMedia(page: Page) {
  return sheet(page).getByText(/^Copy media:/);
}

/**
 * Open the Copy's Sheet over Browse, and wait for its form. Until the Copy
 * has loaded, the Sheet is a skeleton titled "Copy": on a busy runner the
 * app's first load and the Copy's take more than an assertion's 5 s (#426).
 */
async function openSheet(page: Page, copyId: number) {
  await page.goto(`/browse?copy=${copyId}`);
  await expect(sheet(page)).toBeVisible({ timeout: 15_000 });
  return sheet(page);
}

type Json = Record<string, unknown>;

/**
 * Answer `GET /api/collections` at once, with the list as it is now made
 * over by `as`: CI can't link a Discogs account, so a test says it is
 * linked. Asking the server at request time (`route.fetch()`) held the
 * Sheet's Discogs card up behind it (#426).
 */
async function collectionsAs(page: Page, as: (collection: Json) => Json) {
  const list = (await (await page.request.get("/api/collections")).json()) as Json[];
  const json = list.map(as);
  await page.route("**/api/collections", (route) =>
    route.request().method() === "GET" ? route.fulfill({ json }) : route.fallback(),
  );
}

/** The worker's Collection linked to `username`'s Discogs account, at once. */
async function linkedTo(page: Page, collectionId: number, username = "smoke-user") {
  await collectionsAs(page, (c) => (c.id === collectionId ? { ...c, discogs_username: username } : c));
}

/**
 * Answer the Copy's GETs at once with the Copy as it is now made over by
 * `as` (asked on each GET, so it can change), and hand other methods to
 * `other`, or on to the server.
 */
async function copyAs(
  page: Page,
  copyId: number,
  as: (copy: Json & { release: Json }) => Json,
  other?: (route: Route) => Promise<void>,
) {
  const copy = (await (await page.request.get(`/api/copies/${copyId}`)).json()) as Json & { release: Json };
  await page.route(
    (url) => url.pathname === `/api/copies/${copyId}`,
    (route) =>
      route.request().method() === "GET" ? route.fulfill({ json: as(copy) }) : (other?.(route) ?? route.fallback()),
  );
}

async function pick(page: Page, field: string | RegExp, option: RegExp) {
  await sheet(page).getByRole("combobox", { name: field }).click();
  await page.getByRole("option", { name: option }).click();
}

test("a Copy's edits save, its Discs' conditions included", async ({ page, smoker }) => {
  const made = await makeCopy(page, smoker);
  const shelf = await post<{ id: number }>(page, "/api/locations", { name: `Hall ${made.stamp}` });
  await post(page, "/api/locations", { name: "Shelf 2", parent_id: shelf.id });

  // Its permanent address opens the Sheet over Browse.
  await page.goto(`/copies/${made.copyId}`);
  await expect(page).toHaveURL(new RegExp(`/browse\\?copy=${made.copyId}$`));
  const s = sheet(page);
  await expect(s).toBeVisible();
  await expect(s.getByTestId("discogs-status")).toHaveAttribute("data-state", "collection_not_linked");
  await expect(s.getByRole("button", { name: /Save/ })).toBeDisabled();

  // The Location picker finds a Location by its path.
  await s.getByRole("combobox", { name: "Location" }).click();
  await page.getByPlaceholder("Find a Location").fill(`Hall ${made.stamp} › Shelf`);
  await page.getByRole("option", { name: `Shelf 2 Hall ${made.stamp}` }).click();
  await expect(s.getByRole("combobox", { name: "Location" })).toHaveText(`Hall ${made.stamp} › Shelf 2`);

  // The Copy's media condition is the worst Disc's, and none while one isn't graded.
  await pick(page, "Disc 1 Media Condition", /^NM/);
  await expect(copyMedia(page)).toHaveText(/not graded/);
  await pick(page, "Disc 2 Media Condition", /^VG\+/);
  await expect(copyMedia(page)).toHaveText(/VG\+.*worst Disc/);

  await pick(page, "Sleeve Condition", /^Generic/);
  await s.getByLabel("Sleeve type").fill("Jewel case, slipcase");
  await s.getByLabel("Notes").fill("Slipcase has a small tear on the spine.");
  await s.getByRole("button", { name: /^Save/ }).click();

  await expect(page.getByText("Copy saved")).toBeVisible();
  await expect(s).toBeHidden();
  await expect(page).toHaveURL(/\/browse$/);

  const saved = await (await page.request.get(`/api/copies/${made.copyId}`)).json();
  expect(saved.location_id).not.toBeNull();
  expect(saved.discs.map((d: { media_condition: string }) => d.media_condition)).toEqual(["NM", "VG+"]);
  expect(saved.media_condition).toBe("VG+");
  expect(saved.sleeve_condition).toBe("Generic");
  expect(saved.sleeve_type).toBe("Jewel case, slipcase");
  expect(saved.notes).toBe("Slipcase has a small tear on the spine.");

  // Opened again, it shows what was saved.
  await page.goto(`/browse?copy=${made.copyId}`);
  await expect(s.getByRole("combobox", { name: "Disc 2 Media Condition" })).toHaveText(/VG\+/);
  await expect(s.getByLabel("Notes")).toHaveValue("Slipcase has a small tear on the spine.");
});

test("a Copy's Missing parts, Pressing details and suggested Sleeve type save", async ({ page, smoker }) => {
  // #875: the Release comes with an obi, in a Digipak.
  const made = await makeCopy(page, smoker);
  const release = await (await page.request.get(`/api/releases/${made.releaseId}`)).json();
  const credit = { entries: [{ artist_id: release.artist_credit.entries[0].artist.id }] };
  const put = await page.request.put(`/api/releases/${made.releaseId}`, {
    data: {
      title: { original: release.title.original, variants: [] },
      artist_credit: credit,
      media: release.media.map((m: { id: number; position: number; title: unknown; tracks: { id: number; position: number; title: unknown }[] }) => ({
        id: m.id,
        position: m.position,
        title: m.title,
        tracks: m.tracks.map((t) => ({ id: t.id, position: t.position, title: t.title })),
      })),
      packaging: "digipak",
      comes_with: ["obi"],
      labels: [{ label: "Kiln Audio", catalogue_number: "KLN-2210" }],
    },
  });
  expect(put.ok(), await put.text()).toBe(true);
  // What Discogs lists, and that Disc 1's saved details agree with its first.
  let agreeing = false;
  await page.route(`**/api/releases/${made.releaseId}/pressings*`, (route: Route) =>
    route.fulfill({
      json: {
        discogs_id: 1234,
        snapshot_id: 5,
        identifiers: [
          { kind: "matrix", description: "Disc 1", value: "KLN-2210 1A1" },
          { kind: "mould_sid", description: null, value: "IFPI 45R2" },
        ],
        discs: made.media.map((medium_id, i) => ({
          disc_id: i + 1,
          medium_id,
          position: i + 1,
          matrix: i === 0 && agreeing ? "KLN-2210 1A1" : null,
          mastering_sid: null,
          mould_sid: null,
          agrees: i === 0 && agreeing ? [0] : [],
        })),
      },
    }),
  );

  const form = await openSheet(page, made.copyId);
  // The Sleeve type the Packaging suggests, used.
  await expect(form.getByText("Release Packaging: Digipak")).toBeVisible();
  await form.getByRole("button", { name: "Use", exact: true }).click();
  await expect(form.getByLabel("Sleeve type")).toHaveValue("Digipak");
  // Missing parts: only what the Release comes with.
  const parts = form.getByRole("group", { name: "Missing parts" });
  await expect(form).toContainText("The Release comes with an obi.");
  await expect(parts.getByRole("checkbox")).toHaveCount(1);
  await parts.getByRole("checkbox", { name: "Obi missing" }).check();
  // Disc 1's Pressing details, beside Discogs'.
  await form.getByRole("button", { name: "Disc 1 Pressing details" }).click();
  await form.getByLabel("Matrix / runout").fill("KLN-2210 1A1\n  MADE IN JAPAN ");
  await form.getByLabel("Mould SID").fill("IFPI 45R2");
  await expect(form.getByText("KLN-2210 1A1", { exact: true })).toBeVisible();
  agreeing = true;
  await form.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByText("Copy saved")).toBeVisible();

  const saved = await (await page.request.get(`/api/copies/${made.copyId}`)).json();
  expect(saved.sleeve_type).toBe("Digipak");
  expect(saved.missing_parts).toEqual(["obi"]);
  const disc1 = saved.discs.find((d: { position: number }) => d.position === 1);
  expect(disc1.matrix).toBe("KLN-2210 1A1\nMADE IN JAPAN");
  expect(disc1.mould_sid).toBe("IFPI 45R2");
  expect(disc1.mastering_sid ?? null).toBeNull();

  // Opened again: Disc 1 agrees, and says so.
  const again = await openSheet(page, made.copyId);
  await expect(again.getByText(/1 agrees with Discogs/).first()).toBeVisible();
  await expect(again.getByText(/^Release Packaging:/)).toHaveCount(0);
});

test("a Disc marked missing leaves the Copy's condition to the others, and is shown", async ({ page, smoker }) => {
  const made = await makeCopy(page, smoker);
  const s = await openSheet(page, made.copyId);

  // Disc 2 is lost: the Copy's media is Disc 1's.
  await pick(page, "Disc 1 Media Condition", /^VG\+/);
  await expect(copyMedia(page)).toHaveText(/not graded/);
  await pick(page, "Disc 2 Media Condition", /^Missing/);
  await expect(s.getByRole("combobox", { name: "Disc 2 Media Condition" })).toHaveText("Missing");
  await expect(copyMedia(page)).toHaveText(/VG\+.*worst Disc.*Disc 2 missing/);
  await s.getByRole("button", { name: /^Save/ }).click();
  await expect(page.getByText("Copy saved")).toBeVisible();

  const saved = await (await page.request.get(`/api/copies/${made.copyId}`)).json();
  expect(saved.discs.map((d: { missing: boolean }) => d.missing)).toEqual([false, true]);
  expect(saved.discs[1].media_condition).toBeNull();
  expect(saved.media_condition).toBe("VG+");

  // The Release page's Copies say so beside the grade.
  await page.goto(`/releases/${made.releaseId}`);
  await expect(page.getByRole("list", { name: "Copies" }).getByRole("listitem")).toContainText(/Disc 2 missing.*VG\+/);

  // Opened again, Disc 2 is still missing, and found it is graded again.
  const again = await openSheet(page, made.copyId);
  await expect(again.getByRole("combobox", { name: "Disc 2 Media Condition" })).toHaveText("Missing");
  await pick(page, "Disc 2 Media Condition", /^NM/);
  await expect(copyMedia(page)).not.toContainText("missing");
  await again.getByRole("button", { name: /^Save/ }).click();
  await expect(page.getByText("Copy saved")).toBeVisible();
  const found = await (await page.request.get(`/api/copies/${made.copyId}`)).json();
  expect(found.discs.map((d: { missing: boolean }) => d.missing)).toEqual([false, false]);
  expect(found.media_condition).toBe("VG+");
});

test("a row in Browse opens the Copy over Browse, and closing with changes asks", async ({ page, isMobile, smoker }) => {
  const made = await makeCopy(page, smoker);
  await page.goto(`/browse?q=${encodeURIComponent(`Smoke Copy ${made.stamp}`)}`);
  const list = isMobile ? page.getByRole("list", { name: "Copies" }) : page.getByRole("table", { name: "Copies" });
  // Anywhere on the row goes where its title goes: the Copy Sheet.
  const row = list.getByRole(isMobile ? "listitem" : "row").filter({ hasText: `Smoke Copy ${made.stamp}` });
  await row.getByText(`Smoke Artist ${made.stamp}`).click();

  const s = sheet(page);
  await expect(s).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`copy=${made.copyId}`));
  await expect(page).toHaveURL(/q=/);

  await s.getByLabel("Notes").fill("Signed booklet.");
  await page.keyboard.press("Escape");
  const ask = page.getByRole("alertdialog", { name: "Discard your changes to this Copy?" });
  await expect(ask).toBeVisible();
  await ask.getByRole("button", { name: "Keep editing" }).click();
  await expect(s.getByLabel("Notes")).toHaveValue("Signed booklet.");

  await s.getByRole("button", { name: isMobile ? /^Back to/ : "Close" }).click();
  await ask.getByRole("button", { name: "Discard changes" }).click();
  await expect(s).toBeHidden();
  await expect(page).not.toHaveURL(/copy=/);
  await expect(list.getByText(`Smoke Copy ${made.stamp}`)).toBeVisible();
  const kept = await (await page.request.get(`/api/copies/${made.copyId}`)).json();
  expect(kept.notes ?? null).toBeNull();
});

test("the row in Browse whose Sheet is open is marked", async ({ page, isMobile, smoker }) => {
  const made = await makeCopy(page, smoker);
  const other = await makeCopy(page, smoker);
  await page.goto("/browse?sort=created_at&order=desc");
  const list = isMobile ? page.getByRole("list", { name: "Copies" }) : page.getByRole("table", { name: "Copies" });
  await expect(list.getByText(`Smoke Copy ${other.stamp}`)).toBeVisible();
  // Not by role: the open Sheet hides the page under it from assistive technology.
  const marked = page.locator('[aria-current="true"]');
  await expect(marked).toHaveCount(0);

  await list.getByText(`Smoke Copy ${made.stamp}`).click();
  await expect(sheet(page)).toBeVisible();
  await expect(marked).toHaveCount(1);
  await expect(marked).toContainText(`Smoke Copy ${made.stamp}`);
  await page.keyboard.press("Escape");
  await expect(sheet(page)).toBeHidden();
  await expect(marked).toHaveCount(0);

  // Opened by its address, too.
  await page.goto(`/browse?sort=created_at&order=desc&copy=${other.copyId}`);
  await expect(marked).toHaveCount(1);
  await expect(marked).toContainText(`Smoke Copy ${other.stamp}`);
});

test("the Release page's Copies open over it, and a new Location is made in the picker", async ({ page, smoker }) => {
  const made = await makeCopy(page, smoker);
  await page.goto(`/releases/${made.releaseId}`);
  await page.getByRole("list", { name: "Copies" }).getByRole("link", { name: new RegExp(smoker.collection.name) }).click();
  const s = sheet(page);
  await expect(s).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`/releases/${made.releaseId}\\?copy=${made.copyId}$`));

  await s.getByRole("combobox", { name: "Location" }).click();
  await page.getByPlaceholder("Find a Location").fill(`Box ${made.stamp}`);
  await page.getByRole("option", { name: `New Location “Box ${made.stamp}” at the top` }).click();
  await expect(s.getByRole("combobox", { name: "Location" })).toHaveText(`Box ${made.stamp}`);
  await s.getByRole("button", { name: /^Save/ }).click();
  await expect(s).toBeHidden();
  await expect(page).toHaveURL(new RegExp(`/releases/${made.releaseId}$`));
  await expect(page.getByRole("list", { name: "Copies" })).toContainText(`Box ${made.stamp}`);
});

test("moving a Copy to another Collection warns, and saves", async ({ page, smoker }) => {
  const made = await makeCopy(page, smoker);
  const other = await post<{ id: number }>(page, "/api/collections", { name: `Other ${made.stamp}` });
  await page.goto(`/browse?copy=${made.copyId}`);
  const s = sheet(page);
  await expect(s.getByTestId("move-warning")).toHaveCount(0);
  await pick(page, "Collection", new RegExp(`Other ${made.stamp}`));
  await expect(s.getByTestId("move-warning")).toContainText(`Moving to Other ${made.stamp}`);
  await s.getByRole("button", { name: /^Save/ }).click();
  await expect(s).toBeHidden();
  const saved = await (await page.request.get(`/api/copies/${made.copyId}`)).json();
  expect(saved.collection_id).toBe(other.id);
});

test("moving a Discogs item asks first, naming both accounts", async ({ page, smoker }) => {
  const made = await makeCopy(page, smoker);
  const other = await post<{ id: number }>(page, "/api/collections", { name: `Other ${made.stamp}` });
  const accounts = new Map([
    [made.collectionId, "smoke-user"],
    [other.id, "other-user"],
  ]);
  await collectionsAs(page, (c) => ({ ...c, discogs_username: accounts.get(c.id as number) ?? null }));
  let moveQuery: string | null = null;
  await copyAs(
    page,
    made.copyId,
    (copy) => ({ ...copy, discogs_instance_id: 123456789 }),
    async (route) => {
      if (route.request().method() !== "PUT") return route.fallback();
      moveQuery = new URL(route.request().url()).searchParams.get("discogs_move");
      const response = await route.fetch();
      const copy = await response.json();
      await route.fulfill({ response, json: { ...copy, discogs_instance_id: 123456789 } });
    },
  );
  await page.route(`**/api/collections/*/discogs/**`, (route) =>
    route.fulfill({ json: { folders: [], fields: [], refreshed_at: null } }),
  );

  const s = await openSheet(page, made.copyId);
  await pick(page, "Collection", new RegExp(`Other ${made.stamp}`));
  await expect(s.getByTestId("move-warning")).toContainText("adds it to other-user's Discogs collection");
  await s.getByRole("button", { name: /^Save/ }).click();
  const ask = page.getByRole("alertdialog", { name: "Move its Discogs item too?" });
  await expect(ask).toContainText("removes it from smoke-user's");
  await expect(ask).toContainText("The History can't undo what's removed there.");
  await ask.getByRole("button", { name: "Move it on Discogs too" }).click();
  await expect(s).toBeHidden();
  expect(moveQuery).toBe("true");
});

test("a Copy of a linked Collection shows its Discogs item and folder", async ({ page, smoker }) => {
  const made = await makeCopy(page, smoker);
  await linkedTo(page, made.collectionId);
  await copyAs(page, made.copyId, (copy) => ({
    ...copy,
    discogs_instance_id: 123456789,
    discogs_folder_id: 2,
    release: { ...copy.release, discogs_id: 7789130 },
    discogs_pushes: [push({ copy_id: made.copyId, collection_id: made.collectionId })],
  }));
  await page.route(`**/api/collections/${made.collectionId}/discogs/folders`, (route) =>
    route.fulfill({
      json: {
        folders: [
          { id: 0, name: "All", count: 2 },
          { id: 1, name: "Uncategorized", count: 1 },
          { id: 2, name: "Japanese pressings", count: 1 },
        ],
        refreshed_at: null,
      },
    }),
  );
  await page.route(`**/api/collections/${made.collectionId}/discogs/fields`, (route) =>
    route.fulfill({ json: { fields: [], refreshed_at: null } }),
  );

  const sheet = await openSheet(page, made.copyId);
  const status = sheet.getByTestId("discogs-status");
  await expect(status).toHaveAttribute("data-state", "item");
  await expect(status).toContainText("In smoke-user's Discogs collection");
  await expect(status).toContainText("Item 123456789");
  await expect(status).toContainText("Pushed to Discogs");
  await expect(status.getByRole("listitem")).toContainText("Sleeve Condition: none of the account's options means VG+");
  await expect(status.getByRole("link", { name: /View/ })).toHaveAttribute(
    "href",
    "https://www.discogs.com/release/7789130",
  );
  await expect(sheet.getByRole("combobox", { name: "Discogs folder" })).toHaveText("Japanese pressings");
});

test("a failed push retries, and deleting can remove the item", async ({ page, smoker }) => {
  const made = await makeCopy(page, smoker);
  await linkedTo(page, made.collectionId);
  let retried = false;
  let removed: string | null = null;
  await copyAs(
    page,
    made.copyId,
    (copy) => ({
      ...copy,
      discogs_instance_id: 123456789,
      release: { ...copy.release, discogs_id: 7789130 },
      discogs_pushes: [
        push({
          copy_id: made.copyId,
          collection_id: made.collectionId,
          state: retried ? "pending" : "failed",
          problems: [],
          error: retried ? null : "Discogs refused the token: link the Collection to its account again",
        }),
      ],
    }),
    async (route) => {
      if (route.request().method() !== "DELETE") return route.fallback();
      removed = new URL(route.request().url()).searchParams.get("remove_from_discogs");
      await route.fulfill({ status: 204 });
    },
  );
  await page.route("**/api/discogs-pushes/41/retry", (route) => {
    retried = true;
    return route.fulfill({ status: 202, json: push({ copy_id: made.copyId, collection_id: made.collectionId }) });
  });
  await page.route(`**/api/collections/${made.collectionId}/discogs/**`, (route) =>
    route.fulfill({ json: { folders: [], fields: [], refreshed_at: null } }),
  );

  const s = await openSheet(page, made.copyId);
  const status = s.getByTestId("discogs-status");
  await expect(status).toContainText("Not pushed: Discogs refused the token");
  await status.getByRole("button", { name: "Retry now" }).click();
  await expect(status).toContainText("Pushing to Discogs…");
  expect(retried).toBe(true);

  await s.getByRole("button", { name: "Delete Copy" }).click();
  const ask = page.getByRole("alertdialog", { name: /^Delete this Copy/ });
  await ask.getByRole("checkbox", { name: "Also remove it from smoke-user's Discogs collection" }).click();
  await ask.getByRole("button", { name: "Delete Copy" }).click();
  await expect(page.getByText("Copy deleted")).toBeVisible();
  expect(removed).toBe("true");
});

test("a Copy whose Release isn't on Discogs says so", async ({ page, smoker }) => {
  const made = await makeCopy(page, smoker);
  await linkedTo(page, made.collectionId);
  await page.route(`**/api/collections/${made.collectionId}/discogs/**`, (route) =>
    route.fulfill({ json: { folders: [], fields: [], refreshed_at: null } }),
  );
  const status = (await openSheet(page, made.copyId)).getByTestId("discogs-status");
  await expect(status).toHaveAttribute("data-state", "release_not_on_discogs");
  await expect(status.getByRole("link", { name: "Link Discogs release" })).toHaveAttribute(
    "href",
    `/releases/${made.releaseId}?tab=sources`,
  );
});

test("Copies picked in the table move to a Location together", async ({ page, isMobile, smoker }) => {
  test.skip(isMobile, "The table and its selection are desktop only.");
  const made = await makeCopy(page, smoker);
  await post(page, "/api/copies", { release_id: made.releaseId, collection_id: made.collectionId });
  const crate = await post<{ id: number }>(page, "/api/locations", { name: `Crate ${made.stamp}` });

  // Only this test's Copies: the worker's earlier tests left theirs in its Collection too.
  await page.goto(`/browse?view=table&q=${encodeURIComponent(made.stamp)}`);
  const table = page.getByRole("table", { name: "Copies" });
  await expect(table.getByRole("row")).toHaveCount(3);
  // A row can be picked once its Collection is known to be editable, which
  // takes `/api/collections` as well as the list. Until then "Pick every row"
  // has nothing to pick and its click changes nothing (#1103).
  const rowPicks = table.getByRole("checkbox", { name: /^Pick (?!every row)/ });
  await expect(rowPicks).toHaveCount(2);
  await expect(rowPicks.nth(0)).toBeEnabled();
  await expect(rowPicks.nth(1)).toBeEnabled();
  await table.getByRole("checkbox", { name: "Pick every row on this page" }).click();
  // In the picks bar above the table, not the footer (#530).
  const picks = page.getByRole("region", { name: "Picks" });
  await expect(picks).toContainText("2 picked");
  await picks.getByRole("button", { name: "Move 2 Copies" }).click();
  await page.getByRole("combobox", { name: "Move 2 Copies" }).fill(`Crate ${made.stamp}`);
  await page.getByRole("option", { name: new RegExp(`^Crate ${made.stamp}`) }).click();
  await expect(page.getByText(`Moved 2 Copies to Crate ${made.stamp}`)).toBeVisible();
  await expect(picks).toHaveCount(0);

  const listed = await (await page.request.get(`/api/copies?location_id=${crate.id}`)).json();
  expect(listed.total).toBe(2);
});

test("Delete Copy asks, then deletes it", async ({ page, smoker }) => {
  const made = await makeCopy(page, smoker);
  await page.goto(`/browse?copy=${made.copyId}`);
  const s = sheet(page);
  await s.getByRole("button", { name: "Delete Copy" }).click();
  const ask = page.getByRole("alertdialog", { name: /Delete this Copy/ });
  await ask.getByRole("button", { name: "Cancel" }).click();
  await expect(s).toBeVisible();
  await s.getByRole("button", { name: "Delete Copy" }).click();
  await ask.getByRole("button", { name: "Delete Copy" }).click();
  await expect(page.getByText("Copy deleted")).toBeVisible();
  await expect(s).toBeHidden();
  expect((await page.request.get(`/api/copies/${made.copyId}`)).status()).toBe(404);
});

/** A Copy's Discogs update as the API answers it: done, with one problem. */
function push(fields: Record<string, unknown>) {
  return {
    id: 41,
    kind: "update",
    username: null,
    instance_id: null,
    reason: null,
    waiting: false,
    state: "done",
    problems: [{ field: "Sleeve Condition", message: "none of the account's options means VG+" }],
    error: null,
    attempts: 1,
    next_attempt_at: null,
    created_at: "2026-11-12T00:00:00Z",
    updated_at: "2026-11-12T00:00:00Z",
    finished_at: "2026-11-12T00:00:00Z",
    ...fields,
  };
}

test("a save from an older Copy is refused, and keeps the draft", async ({ page, smoker }) => {
  const made = await makeCopy(page, smoker);
  await page.goto(`/browse?copy=${made.copyId}`);
  const s = sheet(page);
  await s.getByLabel("Notes").fill("Bought at the harbour market.");

  // Someone else saves the Copy while the Sheet is open.
  const other = await page.request.put(`/api/copies/${made.copyId}`, {
    data: { collection_id: made.collectionId, sleeve_type: "Digipak" },
  });
  expect(other.ok(), await other.text()).toBe(true);

  await s.getByRole("button", { name: /^Save/ }).click();
  await expect(s).toContainText("This Copy was saved elsewhere while you were editing.");
  await expect(s.getByLabel("Notes")).toHaveValue("Bought at the harbour market.");
  let saved = await (await page.request.get(`/api/copies/${made.copyId}`)).json();
  expect(saved.notes ?? null).toBeNull();

  // Reloading moves the edit on to theirs; saving then goes through.
  // Reload itself saves nothing: inside the form, it once sent the refused
  // save again, racing the reload (#313).
  const puts: string[] = [];
  page.on("request", (request) => {
    if (request.method() === "PUT") puts.push(request.url());
  });
  await s.getByRole("button", { name: "Reload" }).click();
  await expect(s.getByRole("button", { name: "Reload" })).toBeHidden();
  expect(puts).toEqual([]);
  await expect(s.getByLabel("Notes")).toHaveValue("Bought at the harbour market.");
  await s.getByRole("button", { name: /^Save/ }).click();
  await expect(page.getByText("Copy saved")).toBeVisible();
  saved = await (await page.request.get(`/api/copies/${made.copyId}`)).json();
  expect(saved.notes).toBe("Bought at the harbour market.");
});

test("a Digital Copy says Digital in Browse, and its Sheet has no Discs", async ({ page, isMobile, smoker }) => {
  const made = await makeCopy(page, smoker);
  const digital = await post<{ id: number }>(page, "/api/copies", {
    kind: "digital",
    release_id: made.releaseId,
    collection_id: made.collectionId,
  });
  await page.goto(`/browse?q=${encodeURIComponent(`Smoke Copy ${made.stamp}`)}&kind=digital`);
  const list = isMobile ? page.getByRole("list", { name: "Copies" }) : page.getByRole("table", { name: "Copies" });
  const rows = list.getByRole(isMobile ? "listitem" : "row").filter({ hasText: `Smoke Copy ${made.stamp}` });
  await expect(rows).toHaveCount(1);
  await expect(rows.getByText("Digital").first()).toBeVisible();

  const s = await openSheet(page, digital.id);
  await expect(s.getByText(/^A Digital Copy: files/)).toBeVisible();
  await expect(s.getByRole("group", { name: "Discs" })).toHaveCount(0);
  await s.getByLabel("Notes").fill("From the label's shop.");
  await s.getByRole("button", { name: /^Save/ }).click();
  await expect(s).toBeHidden();
  const saved = await (await page.request.get(`/api/copies/${digital.id}`)).json();
  expect(saved.notes).toBe("From the label's shop.");
  expect(saved.kind).toBe("digital");
});
