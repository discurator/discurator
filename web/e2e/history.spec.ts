import type { Locator, Page } from "@playwright/test";

import { FakeAgent } from "./fake-agent";
import { cardFooter, expect, listRows, type Smoker, sortBy, test } from "./support";

// The edit history (#541): an object's History tab, undoing a Change set
// from its preview, the Copy Sheet's History, and Recent Changes with a
// token's change, its filters and a set's Sheet. Each test makes its own
// objects, named with a stamp, and finds its Change sets by them.

const stamp = () => `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

/** The Change sets of today in a history, newest first. */
function changeSets(within: Page | Locator): Locator {
  return within.getByRole("list", { name: "Today" }).getByRole("listitem");
}

type Location = { id: number; name: string; revision: number };

/** A Location made, then renamed with notes, both in the web app's session. */
async function renamedLocation(page: Page): Promise<{ id: number; before: string; after: string }> {
  const s = stamp();
  const before = `Smoke crate ${s}`;
  const after = `Smoke crate B ${s}`;
  const made = await post<Location>(page, "/api/locations", { name: before });
  const renamed = await page.request.put(`/api/locations/${made.id}`, {
    data: { name: after, notes: "Records only", parent_id: null },
    headers: { "If-Match": `"${made.revision}"` },
  });
  expect(renamed.ok(), await renamed.text()).toBe(true);
  return { id: made.id, before, after };
}

test("an edit shows in the object's History, and is undone from its preview", async ({ page }) => {
  const location = await renamedLocation(page);
  await page.goto(`/locations?location=${location.id}&tab=history`);
  const sets = changeSets(page);
  await expect(sets).toHaveCount(2, { timeout: 15_000 });
  // Newest first: the rename, old → new, then the making of it.
  const rename = sets.first();
  await expect(rename.getByText("Web app")).toBeVisible();
  await expect(rename.getByText(location.before)).toBeVisible();
  await expect(rename.getByText(location.after)).toBeVisible();
  await expect(sets.nth(1).getByText(/ made this Location$/)).toBeVisible();

  await rename.getByRole("button", { name: "Undo…" }).click();
  const dialog = page.getByRole("dialog", { name: /^Undo your Change of today/ });
  await expect(dialog.getByText("Puts back 2 fields")).toBeVisible();
  await dialog.getByRole("button", { name: "Undo 2 fields" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText("Undone", { exact: true }).first()).toBeVisible();

  // The undo is a Change set of its own, and the rename says it was undone.
  await expect(sets).toHaveCount(3);
  await expect(sets.first().getByText(/ undid (your|Smoke.*) Change/)).toBeVisible();
  await expect(sets.nth(1).getByText(/^Undone by /)).toBeVisible();
  const now = (await (await page.request.get(`/api/locations/${location.id}`)).json()) as Location & { notes: string | null };
  expect(now.name).toBe(location.before);
  expect(now.notes).toBeNull();
});

test("an undo that only deletes can be left, and its last step says what it deletes (#1226)", async ({ page }) => {
  const name = `Made by mistake ${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const response = await page.request.post("/api/locations", { data: { name } });
  expect(response.ok(), await response.text()).toBe(true);
  const { id } = (await response.json()) as Location;
  await page.goto(`/locations?location=${id}&tab=history`);
  const undo = changeSets(page).first().getByRole("button", { name: "Undo…" });
  await undo.click();
  const dialog = page.getByRole("dialog", { name: /^Undo your Change of today/ });
  await expect(dialog.getByText("Deletes it", { exact: true })).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toBeHidden();
  expect((await page.request.get(`/api/locations/${id}`)).status()).toBe(200);
  await undo.click();
  await dialog.getByRole("button", { name: `Delete ${name}` }).click();
  await expect(dialog).toBeHidden();
  expect((await page.request.get(`/api/locations/${id}`)).status()).toBe(404);
});

test("a Copy's Sheet has its History, and a Release its tab", async ({ page, smoker }) => {
  const made = await copyOf(page, smoker);
  await page.goto(`/browse?copy=${made.copyId}`);
  const sheet = page.getByRole("dialog", { name: /^Smoke History/ });
  await expect(sheet.getByRole("tab", { name: "Details" })).toBeVisible({ timeout: 15_000 });
  await sheet.getByLabel("Notes").fill("Obi missing");
  await sheet.getByRole("button", { name: /^Save/ }).click();
  await expect(page.getByText("Copy saved")).toBeVisible();
  // Saving closes the Sheet: open it again.
  await expect(sheet).toBeHidden();
  await page.goto(`/browse?copy=${made.copyId}`);
  await sheet.getByRole("tab", { name: "History" }).click();
  await expect(changeSets(sheet)).toHaveCount(2);
  await expect(changeSets(sheet).first().getByText("Obi missing")).toBeVisible();

  await page.goto(`/releases/${made.releaseId}?tab=history`);
  await expect(changeSets(page)).toHaveCount(1, { timeout: 15_000 });
  await expect(changeSets(page).getByText(/ made this Release$/)).toBeVisible();
});

test("Recent Changes shows a token's change, filters by what changed, and opens a set", async ({ page, playwright, baseURL, isMobile }) => {
  const location = await renamedLocation(page);
  // A change made with a personal API token, as a script makes it.
  const tokenName = `smoke-script-${stamp()}`;
  const { token } = await post<{ token: string }>(page, "/api/me/tokens", { name: tokenName });
  const script = await playwright.request.newContext({ baseURL, extraHTTPHeaders: { Authorization: `Bearer ${token}` } });
  const current = (await (await script.get(`/api/locations/${location.id}`)).json()) as Location;
  const noted = await script.put(`/api/locations/${location.id}`, {
    data: { name: location.after, notes: "Sorted by label", parent_id: null },
    headers: { "If-Match": `"${current.revision}"` },
  });
  expect(noted.ok(), await noted.text()).toBe(true);
  await script.dispose();

  await page.goto("/recent-changes?object=location");
  await expect(page.getByRole("button", { name: "Remove What changed: Locations" })).toBeVisible({ timeout: 15_000 });
  const byToken = listRows(page, isMobile, "Recent Changes").filter({ hasText: tokenName });
  await expect(byToken).toHaveCount(1);
  await expect(byToken.getByText(location.after)).toBeVisible();

  await byToken.click();
  const sheet = page.getByRole("dialog", { name: location.after });
  await expect(sheet.getByText("Sorted by label")).toBeVisible();
});

test("Recent Changes names the kinds of Change in words, a User group's access and Pressing details too (#1430)", async ({ page, smoker, isMobile }) => {
  const s = stamp();
  const collection = await post<{ id: number }>(page, "/api/collections", { name: `Smoke shared ${s}` });
  const group = await post<{ id: number; name: string }>(page, "/api/user-groups", { name: `Smoke group ${s}` });
  const sharing = `/api/collections/${collection.id}/sharing`;
  const { revision } = (await (await page.request.get(sharing)).json()) as { revision: number };
  const shared = await page.request.put(sharing, {
    data: { household_access: "hidden", grants: [], user_group_grants: [{ user_group_id: group.id, access: "view" }] },
    headers: { "If-Match": `"${revision}"` },
  });
  expect(shared.ok(), await shared.text()).toBe(true);
  const made = await copyOf(page, smoker);
  const release = (await (await page.request.get(`/api/releases/${made.releaseId}`)).json()) as { media: { id: number }[] };
  const copy = (await (await page.request.get(`/api/copies/${made.copyId}`)).json()) as { revision: number };
  const pressed = await page.request.put(`/api/copies/${made.copyId}`, {
    data: { collection_id: smoker.collection.id, discs: [{ medium_id: release.media[0].id, matrix: "SRCL-1 1A" }] },
    headers: { "If-Match": `"${copy.revision}"` },
  });
  expect(pressed.ok(), await pressed.text()).toBe(true);

  await page.goto(`/recent-changes?q=${encodeURIComponent(s)}`);
  const rows = listRows(page, isMobile, "Recent Changes");
  await expect(rows.filter({ hasText: "Collection · Everyone who signs in, Sharing" })).toHaveCount(1, { timeout: 15_000 });
  await page.goto("/recent-changes?object=copy");
  await expect(rows.filter({ hasText: "Copy · Pressing details" }).first()).toBeVisible({ timeout: 15_000 });
  await expect(rows.filter({ hasText: /user_group_grant|pressing/ })).toHaveCount(0);
});

test("Recent Changes finds what changed by its name, what's deleted too, and sorts by time (#1234)", async ({ page, isMobile }) => {
  const location = await renamedLocation(page);
  const gone = await page.request.delete(`/api/locations/${location.id}`);
  expect(gone.ok(), await gone.text()).toBe(true);

  await page.goto("/recent-changes");
  const field = page.getByRole("searchbox", { name: "Filter Recent Changes" });
  await expect(field).toHaveAttribute("placeholder", "Filter titles, names…");
  // By the name it had before too: made, renamed and deleted.
  await field.fill(location.after);
  await expect(page).toHaveURL(/[?&]q=/);
  const rows = listRows(page, isMobile, "Recent Changes");
  await expect(rows).toHaveCount(3, { timeout: 15_000 });
  const inOrder = async () => (await rows.allInnerTexts()).map((text) => (/made/.test(text) ? "made" : /deleted/.test(text) ? "deleted" : "renamed"));
  await expect.poll(inOrder).toEqual(["deleted", "renamed", "made"]);

  await sortBy(page, isMobile, "When", "Oldest first");
  await expect(page).toHaveURL(/[?&]order=asc\b/);
  await expect.poll(inOrder).toEqual(["made", "renamed", "deleted"]);
  // Both are in the URL, for a link or a reload.
  await page.reload();
  await expect(field).toHaveValue(location.after);
  await expect.poll(inOrder).toEqual(["made", "renamed", "deleted"]);

  await expect(page.getByText("3 Changes match", { exact: true })).toBeVisible();

  // One that a single Change has.
  const single = `Smoke crate alone ${stamp()}`;
  await post(page, "/api/locations", { name: single });
  await field.fill(single);
  await expect(page.getByText("1 Change matches", { exact: true })).toBeVisible();

  // A name nothing has: the way back is there.
  await field.fill(`${location.after} nowhere`);
  await expect(rows).toHaveCount(0);
  await page.getByRole("button", { name: "Reset filters" }).last().click();
  await expect(field).toHaveValue("");
  await expect(rows.first()).toBeVisible();
});

test("Recent Changes' columns are the User's own (#1234)", async ({ page, isMobile }) => {
  test.skip(isMobile, "The table and its Columns menu are for desktops");
  await page.goto("/recent-changes");
  await expect(page.getByRole("columnheader", { name: "How" })).toBeVisible();
  await page.getByRole("button", { name: "Columns" }).click();
  await expect(page.getByRole("menuitemcheckbox", { name: "What changed" })).toBeDisabled();
  await page.getByRole("menuitemcheckbox", { name: "How", exact: true }).click();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("columnheader", { name: "How" })).toHaveCount(0);
  const hidden = async () =>
    (await (await page.request.get("/api/me")).json()).preferences.list_views.recent_changes?.hidden_columns;
  await expect.poll(hidden).toEqual(["how"]);
  await page.reload();
  await expect(page.getByRole("columnheader", { name: "Who" })).toBeVisible();
  await expect(page.getByRole("columnheader", { name: "How" })).toHaveCount(0);
});

/** A Release with one Medium, and a Copy of it in the worker's Collection. */
async function copyOf(page: Page, smoker: Smoker) {
  const s = stamp();
  const artist = await post<{ id: number }>(page, "/api/artists", { name: { original: `Smoke Artist ${s}`, variants: [] } });
  const release = await post<{ id: number }>(page, "/api/releases", {
    title: { original: `Smoke History ${s}`, variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
    media: [{ position: 1, tracks: [{ position: 1, title: { original: "Harbour", variants: [] } }] }],
  });
  const copy = await post<{ id: number }>(page, "/api/copies", { release_id: release.id, collection_id: smoker.collection.id });
  return { releaseId: release.id, copyId: copy.id };
}

test("a deleted Location, and a Copy that was in it, are restored from Recent Changes", async ({ page, smoker, isMobile }) => {
  const made = await copyOf(page, smoker);
  const name = `Smoke shelf ${stamp()}`;
  const location = await post<Location>(page, "/api/locations", { name });
  const copy = (await (await page.request.get(`/api/copies/${made.copyId}`)).json()) as { revision: number; release: { title: { original: string } } };
  const moved = await page.request.put(`/api/copies/${made.copyId}`, {
    data: { collection_id: smoker.collection.id, location_id: location.id },
    headers: { "If-Match": `"${copy.revision}"` },
  });
  expect(moved.ok(), await moved.text()).toBe(true);
  // Only an empty Location can be deleted: the Copy goes first.
  expect((await page.request.delete(`/api/copies/${made.copyId}`)).ok()).toBe(true);
  expect((await page.request.delete(`/api/locations/${location.id}`)).ok()).toBe(true);

  // The Location's deletion says Undo brings it back; undone, it is there
  // again with its id, and the Sheet links to it.
  await page.goto("/recent-changes?object=location");
  const row = listRows(page, isMobile, "Recent Changes").filter({ hasText: name }).filter({ hasText: "Location deleted" });
  await expect(row).toHaveCount(1, { timeout: 15_000 });
  await row.click();
  const sheet = page.getByRole("dialog", { name });
  await expect(sheet.getByText("Undo brings back what it deleted, with its id, as it was then.")).toBeVisible();
  await sheet.getByRole("button", { name: "Undo…" }).click();
  const dialog = page.getByRole("dialog", { name: /^Undo / });
  await expect(dialog.getByText("Brings it back")).toBeVisible();
  await dialog.getByRole("button", { name: `Restore ${name}` }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText(`${name} brought back`)).toBeVisible();
  await expect(sheet.getByRole("link", { name })).toBeVisible();
  expect((await page.request.get(`/api/locations/${location.id}`)).ok()).toBe(true);

  // The Copy, with its Location back.
  await page.goto("/recent-changes?object=copy");
  const title = copy.release.title.original;
  const deleted = listRows(page, isMobile, "Recent Changes").filter({ hasText: title }).filter({ hasText: "Copy deleted" });
  await expect(deleted.first()).toBeVisible({ timeout: 15_000 });
  await deleted.first().click();
  await page.getByRole("dialog", { name: title }).getByRole("button", { name: "Undo…" }).click();
  await dialog.getByRole("button", { name: `Restore ${title}` }).click();
  await expect(dialog).toBeHidden();
  const back = (await (await page.request.get(`/api/copies/${made.copyId}`)).json()) as { location_id: number | null };
  expect(back.location_id).toBe(location.id);
});

test("a list field's change shows its entries, as a Media library's Excluded paths", async ({ page, isMobile }) => {
  // Every array has an `entries` method, so a list was once taken for an
  // Artist credit and shown as "none → none" (#1004).
  const agent = await FakeAgent.register(page.request, "history-paths");
  await agent.connect(page.request);
  try {
    const library = await post<{ id: number }>(page, "/api/media-libraries", {
      name: `Smoke paths ${stamp()}`,
      agent_id: agent.id,
      root_path: agent.root,
    });
    await page.goto(`/settings/media-libraries/${library.id}`);
    await page.getByLabel(/Excluded paths/).fill("Audiobooks\nPodcasts");
    await cardFooter(page, isMobile, "Media library").getByRole("button", { name: "Save" }).click();
    await expect(page.getByText(/^Saved /).first()).toBeVisible();

    await page.goto(`/media-libraries/${library.id}/history`);
    const sets = changeSets(page);
    await expect(sets).toHaveCount(2, { timeout: 15_000 });
    const change = sets.first();
    await expect(change.getByText("Excluded paths")).toBeVisible();
    await expect(change.getByText("Audiobooks", { exact: true })).toBeVisible();
    await expect(change.getByText("Podcasts", { exact: true })).toBeVisible();
  } finally {
    await agent.disconnect();
  }
});
