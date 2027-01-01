import type { Locator, Page } from "@playwright/test";

import { clickUncovered, expect, listRows, test } from "./support";

// Locations: building a tree (making, renaming, moving and deleting
// Locations), and moving Copies from one Location to another. Each test
// makes its own Locations, named with a stamp, so it never changes the
// seed's.

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

const stamp = () => `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;

/** Open a Location: the tree on desktops, the drill-down on phones. */
async function open(page: Page, isMobile: boolean, path: string[]) {
  if (isMobile) {
    // The top ones first, then what's inside each.
    for (const name of path) {
      await page
        .getByRole("list", { name: /^(Locations|Inside it)$/ })
        .getByRole("button", { name, exact: true })
        .click();
    }
  } else {
    const find = page.getByRole("searchbox", { name: "Filter Locations…" });
    const items = page.getByRole("tree", { name: "Locations" }).getByRole("treeitem");
    await find.fill(path.at(-1)!);
    await expect(items.filter({ hasNotText: path.at(-1)! })).toHaveCount(0);
    // What's inside it is found with it, after it.
    await items.filter({ hasText: path.join(" › ") }).first().click();
    await find.fill("");
  }
  await expect(page.getByRole("heading", { level: 1, name: path.at(-1)!, exact: true })).toBeVisible();
}

/**
 * Drag one row of the tree onto another, letting go once the page takes the
 * drop. The tree takes one only when it has rendered again after `dragstart`.
 * A person's drag lasts longer than that and keeps sending `dragover`, but
 * `dragTo` moves once and lets go, so a page 50 ms behind refused the drop
 * (#1292).
 */
async function dragOnto(row: Locator, onto: Locator) {
  const page = row.page();
  const over = await onto.evaluateHandle((element) => {
    const last = { taken: false };
    element.ownerDocument.addEventListener("dragover", (event: { target: unknown; defaultPrevented: boolean }) => {
      last.taken = element.contains(event.target) && event.defaultPrevented;
    });
    return last;
  });
  await row.hover();
  await page.mouse.down();
  await expect(async () => {
    const box = (await onto.boundingBox())!;
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    expect(await over.evaluate((last) => last.taken), "the row under the pointer takes the drop").toBe(true);
  }).toPass({ timeout: 10_000 });
  await page.mouse.up();
}

/** Delete, in the Location's header, or in its More menu on phones. */
async function deleteAction(page: Page, isMobile: boolean): Promise<Locator> {
  if (!isMobile) return page.getByRole("button", { name: "Delete Location" });
  // A toast can be over the header's buttons (#1257).
  await clickUncovered(page.getByRole("button", { name: "Location actions" }));
  return page.getByRole("menuitem", { name: /^Delete Location/ });
}

test("a tree is built: Locations made, renamed, moved and deleted", async ({ page, isMobile }) => {
  const s = stamp();
  const room = `Smoke room ${s}`;
  const before = `Shelf 9 ${s}`;
  const after = `Shelf 10 ${s}`;
  await page.goto("/locations");
  await expect(page.getByRole("heading", { level: 1, name: "Locations" })).toBeVisible();

  // A Location at the top.
  await page.getByRole("button", { name: "New Location" }).click();
  let dialog = page.getByRole("dialog", { name: "New Location" });
  await dialog.getByLabel("Name").fill(room);
  await expect(dialog.getByRole("combobox", { name: "Inside" })).toHaveText("At the top");
  await dialog.getByRole("button", { name: "Create Location" }).click();
  await expect(page.getByRole("heading", { level: 1, name: room })).toBeVisible();

  // Another inside it: the one open is where a new one goes.
  await page.getByRole("button", { name: "New Location" }).click();
  dialog = page.getByRole("dialog", { name: "New Location" });
  await expect(dialog.getByRole("combobox", { name: "Inside" })).toHaveText(room);
  await dialog.getByLabel("Name").fill(before);
  await dialog.getByLabel("Notes").fill("By the window");
  await dialog.getByRole("button", { name: "Create Location" }).click();
  await expect(page.getByRole("heading", { level: 1, name: before })).toBeVisible();
  await expect(page.getByText("By the window")).toBeVisible();

  // Renamed, with its notes kept. The two "made" toasts are still up, the
  // older one over the header's buttons.
  await clickUncovered(page.getByRole("button", { name: "Edit", exact: true }));
  dialog = page.getByRole("dialog", { name: `Edit ${before}` });
  await dialog.getByLabel("Name").fill(after);
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(page.getByRole("heading", { level: 1, name: after })).toBeVisible();

  // Moved out of the room, to the top; its own subtree can't be picked.
  await clickUncovered(page.getByRole("button", { name: "Move", exact: true }));
  const find = page.getByPlaceholder("Find a Location").last();
  await find.fill(after);
  await expect(page.getByRole("option", { name: new RegExp(after) })).toHaveAttribute("aria-disabled", "true");
  await find.fill("");
  await page.getByRole("option", { name: "At the top" }).click();
  await expect(page.getByText(`Moved ${after} to the top`)).toBeVisible();
  const listed = await (await page.request.get("/api/locations")).json();
  const moved = (listed as { name: string; parent_id: number | null; id: number }[]).find((l) => l.name === after);
  expect(moved?.parent_id ?? null).toBeNull();

  // Deleted, now that it's empty; it was the last thing in the room too.
  await clickUncovered(await deleteAction(page, isMobile));
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete Location" }).click();
  await expect(page.getByText(`Deleted ${after}`)).toBeVisible();
  await page.request.delete(`/api/locations/${listed.find((l: { name: string }) => l.name === room).id}`);
});

test("Copies move from one Location to another", async ({ page, isMobile, smoker }) => {
  const s = stamp();
  const { collection } = smoker;
  const artist = await post<{ id: number }>(page, "/api/artists", { name: { original: `Locations Artist ${s}`, variants: [] } });
  const hall = await post<{ id: number }>(page, "/api/locations", { name: `Hall ${s}` });
  const from = await post<{ id: number }>(page, "/api/locations", { name: "Shelf 1", parent_id: hall.id });
  await post(page, "/api/locations", { name: "Shelf 2", parent_id: hall.id });
  for (const title of ["Harbour", "Lanterns"]) {
    const release = await post<{ id: number }>(page, "/api/releases", {
      title: { original: `${title} ${s}`, variants: [] },
      artist_credit: { entries: [{ artist_id: artist.id }] },
      media: [{ position: 1, tracks: [{ position: 1, title: { original: "Tide", variants: [] } }] }],
    });
    await post(page, "/api/copies", { release_id: release.id, collection_id: collection.id, location_id: from.id });
  }

  await page.goto("/locations");
  await open(page, isMobile, [`Hall ${s}`, "Shelf 1"]);
  await expect(page.getByRole("main").getByText("2 Copies", { exact: true })).toBeVisible();
  // Not empty: it can't be deleted.
  const remove = await deleteAction(page, isMobile);
  await expect(remove).toBeDisabled();
  if (isMobile) await page.keyboard.press("Escape");
  else {
    await remove.hover();
    await expect(page.getByRole("tooltip")).toHaveText("Only an empty Location can be deleted");
    await page.mouse.move(0, 0);
  }

  await page.getByRole("checkbox", { name: `Pick Harbour ${s}` }).click();
  await page.getByRole("checkbox", { name: `Pick Lanterns ${s}` }).click();
  // The picks bar above the table on desktops (#530); on phones, above the pages.
  const picks = page.getByRole("region", { name: "Picks" });
  await expect(picks).toContainText("2 picked");
  await picks.getByRole("button", { name: "Move 2 Copies" }).click();
  await page.getByRole("combobox", { name: "Move 2 Copies" }).fill(`Hall ${s} › Shelf 2`);
  await page.getByRole("option", { name: /^Shelf 2/ }).click();
  await expect(page.getByText(`Moved 2 Copies to Hall ${s} › Shelf 2`)).toBeVisible();

  // Shelf 1 is empty now, and Shelf 2 has them.
  await expect(page.getByText("No Copies in this Location yet")).toBeVisible();
  await expect(listRows(page, isMobile, "Copies here")).toHaveCount(0);
  if (isMobile) await page.getByRole("link", { name: `Hall ${s}` }).click();
  await open(page, isMobile, isMobile ? ["Shelf 2"] : [`Hall ${s}`, "Shelf 2"]);
  await expect(listRows(page, isMobile, "Copies here").getByText(`Harbour ${s}`)).toBeVisible();
});

test("a Location's Copies are filtered, by the search here alone and by filters that stay", async ({ page, isMobile, smoker }) => {
  const s = stamp();
  // A word of its own for each, since a search takes in what is similar.
  const word = () => Math.random().toString(36).slice(2, 12);
  const titles = { rock: `Quarry ${word()}`, jazz: `Velvet ${word()}`, other: `Meadow ${word()}` };
  const genres = { rock: `Rock ${s}`, jazz: `Jazz ${s}`, other: `Folk ${s}` };
  const artist = await post<{ id: number }>(page, "/api/artists", { name: { original: `Filters ${s}`, variants: [] } });
  const hall = await post<{ id: number }>(page, "/api/locations", { name: `Hall ${s}` });
  const shelf = await post<{ id: number }>(page, "/api/locations", { name: "Shelf 1", parent_id: hall.id });
  const attic = await post<{ id: number }>(page, "/api/locations", { name: `Attic ${s}` });
  for (const [key, at] of [["rock", shelf.id], ["jazz", hall.id], ["other", attic.id]] as const) {
    const release = await post<{ id: number }>(page, "/api/releases", {
      title: { original: titles[key], variants: [] },
      artist_credit: { entries: [{ artist_id: artist.id }] },
      genres: [genres[key]],
    });
    await post(page, "/api/copies", { release_id: release.id, collection_id: smoker.collection.id, location_id: at });
  }
  await page.goto(`/locations?location=${hall.id}`);
  const rows = listRows(page, isMobile, "Copies here");
  await expect(rows).toHaveCount(2);

  // The search finds one of them; going to another Location leaves it behind.
  const field = page.getByRole("searchbox", { name: "Filter Copies" });
  await field.fill(titles.jazz);
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText(titles.jazz);
  await page.reload();
  await expect(field).toHaveValue(titles.jazz);
  await expect(rows).toHaveCount(1);
  await field.fill(titles.other);
  await expect(page.getByText("No Copies match")).toBeVisible();
  await page.goto(`/locations?location=${shelf.id}`);
  await expect(field).toHaveValue("");
  await expect(rows).toHaveCount(1);

  // The Filters offer the Genres here, the sub-Locations' included, and no Location.
  await page.goto(`/locations?location=${hall.id}`);
  await expect(rows).toHaveCount(2);
  await page.getByRole("button", { name: /^Filters/ }).click();
  const filters = page.getByRole("dialog");
  await expect(filters.getByRole("checkbox", { name: genres.rock })).toBeVisible();
  await expect(filters.getByRole("checkbox", { name: genres.jazz })).toBeVisible();
  await expect(filters.getByText(genres.other)).toHaveCount(0);
  await expect(filters.getByText("Without Location")).toHaveCount(0);
  await filters.getByRole("checkbox", { name: genres.rock }).click();
  await page.keyboard.press("Escape");
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText(titles.rock);

  // Kept like the sort: another Location has them on, and says so.
  await page.goto(`/locations?location=${attic.id}`);
  await expect(page.getByText("No Copies match")).toBeVisible();
  await page.getByRole("button", { name: "Reset filters" }).last().click();
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText(titles.other);
});

// From every Collection, then to one of its own.
test.describe(() => {
  test.use({ scope: "all" });

  test("a Location counts its Copies by Collection, and says when the scope hides some", async ({ page, isMobile }) => {
    const s = stamp();
    const mine = await post<{ id: number }>(page, "/api/collections", { name: `Alex's ${s}` });
    const theirs = await post<{ id: number }>(page, "/api/collections", { name: `Sam's ${s}` });
    const artist = await post<{ id: number }>(page, "/api/artists", { name: { original: `Scope Artist ${s}`, variants: [] } });
    const hall = await post<{ id: number }>(page, "/api/locations", { name: `Hall ${s}` });
    const shelf = await post<{ id: number }>(page, "/api/locations", { name: "Shelf 2", parent_id: hall.id });
    const copies: [string, number][] = [
      ["Yoake", mine.id],
      ["Kaze", theirs.id],
      ["Tooi", theirs.id],
    ];
    for (const [title, collection] of copies) {
      const release = await post<{ id: number }>(page, "/api/releases", {
        title: { original: `${title} ${s}`, variants: [] },
        artist_credit: { entries: [{ artist_id: artist.id }] },
        media: [{ position: 1, tracks: [{ position: 1, title: { original: "Tide", variants: [] } }] }],
      });
      await post(page, "/api/copies", { release_id: release.id, collection_id: collection, location_id: shelf.id });
    }

    // Every Collection: both counted, every Copy listed, no notice.
    await page.goto("/locations");
    await open(page, isMobile, [`Hall ${s}`, "Shelf 2"]);
    const counts = page.getByRole("main").locator("header, div").filter({ has: page.getByRole("heading", { level: 1 }) }).last();
    await expect(counts).toContainText(`2 in Sam's ${s} · 1 in Alex's ${s}`);
    const listed = listRows(page, isMobile, "Copies here");
    await expect(listed.getByText(`Tooi ${s}`)).toBeVisible();
    await expect(page.getByText(/also holds/)).toHaveCount(0);

    // Alex's picked: only theirs listed, the notice says what's hidden, and
    // "Show all Collections" brings them back.
    await page.evaluate((id) => localStorage.setItem("discurator.scope", String(id)), mine.id);
    await page.reload();
    // The open Location is in the URL, so it is open again.
    await expect(page.getByRole("heading", { level: 1, name: "Shelf 2", exact: true })).toBeVisible();
    await expect(counts).toContainText(`1 in Alex's ${s} · 2 in Sam's ${s}`);
    await expect(page.getByText(`This Location also holds 2 Copies of Sam's ${s}. Only Alex's ${s} is shown.`)).toBeVisible();
    await expect(listed.getByText(`Yoake ${s}`)).toBeVisible();
    await expect(listed.getByText(`Tooi ${s}`)).toHaveCount(0);
    // The Hall above it holds the same Copies, so it says the same.
    if (!isMobile) {
      await open(page, isMobile, [`Hall ${s}`]);
      await expect(page.getByText(/also holds 2 Copies of Sam's/)).toBeVisible();
      await open(page, isMobile, [`Hall ${s}`, "Shelf 2"]);
    }
    await page.getByRole("button", { name: "Show all Collections" }).click();
    await expect(page.getByText(/also holds/)).toHaveCount(0);
    await expect(listed.getByText(`Tooi ${s}`)).toBeVisible();
  });
});

test("dragging a Location onto another moves it there", async ({ page, isMobile }) => {
  test.skip(isMobile, "phones move Locations with the Move button");
  const s = stamp();
  // Above every Location other specs make (the tree sorts by name), so none
  // made mid-drag can shift these two and take the drop (#313). The stamp
  // comes before the letter, so that a pair another worker makes meanwhile,
  // when this test is repeated, sorts below both of these. After it, that
  // pair's A came between them (#1292).
  const a = await post<{ id: number }>(page, "/api/locations", { name: `0 Drag ${s} A` });
  await post(page, "/api/locations", { name: `0 Drag ${s} B` });
  await page.goto(`/locations?location=${a.id}`);
  const tree = page.getByRole("tree", { name: "Locations" });
  await dragOnto(tree.getByRole("treeitem").filter({ hasText: `0 Drag ${s} B` }), tree.getByRole("treeitem").filter({ hasText: `0 Drag ${s} A` }));
  await expect(page.getByText(`Moved 0 Drag ${s} B into 0 Drag ${s} A`)).toBeVisible();
  await expect(tree.getByRole("treeitem").filter({ hasText: `0 Drag ${s} B` })).toHaveAttribute("aria-level", "2");
});
