import type { Locator, Page, Request, Route } from "@playwright/test";

import { choose, expect, test, waitFor } from "./support";

// The Release page: opening it from Browse, editing one section at a time,
// and pulling fields from MusicBrainz and Discogs. Each test makes its own
// Artist and Release, so it never changes the seed's. The sources are
// mocked in the browser (`page.route`): CI never reaches them.

type Made = { id: number; artistId: number };

/** A Release of two Tracks by a new Artist, linked as `links` say. */
async function makeRelease(
  page: Page,
  links: { musicbrainz_id?: string; discogs_id?: number; comes_with?: string[] } = {},
): Promise<Made> {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const artist = await page.request.post("/api/artists", {
    data: { name: { original: `Smoke Artist ${stamp}`, variants: [] } },
  });
  expect(artist.ok()).toBe(true);
  const artistId = (await artist.json()).id as number;
  const release = await page.request.post("/api/releases", {
    data: {
      title: { original: "夜の窓", variants: [] },
      artist_credit: { entries: [{ artist_id: artistId }] },
      label: "Harbour Records",
      date: "1999",
      media: [
        {
          position: 1,
          tracks: [
            { position: 1, title: { original: "Shiokaze", variants: [] }, length_ms: 252000 },
            { position: 2, title: { original: "Hikari no ato", variants: [] }, length_ms: 238000 },
          ],
        },
      ],
      ...links,
    },
  });
  expect(release.ok(), await release.text()).toBe(true);
  return { id: (await release.json()).id as number, artistId };
}

/** A card of the page, by its heading. */
function section(page: Page, name: string): Locator {
  return page.locator("section").filter({ has: page.getByRole("heading", { name, exact: true }) });
}

/** What a card turns into while it's edited: a form in its place, and on phones a Sheet over the page. */
function editor(page: Page, isMobile: boolean, name: string): Locator {
  return page.getByRole(isMobile ? "dialog" : "form", { name, exact: true });
}

/** A card's editor, opened with its Edit button. */
async function edit(page: Page, isMobile: boolean, name: string): Promise<Locator> {
  await section(page, name).getByRole("button", { name: `Edit ${name}` }).click();
  const form = editor(page, isMobile, name);
  await expect(form).toBeVisible();
  return form;
}

/** A Track's fields in the Tracklist's editor: its row, or on phones the drawer that the row opens. */
async function editTrack(
  page: Page,
  isMobile: boolean,
  form: Locator,
  n: number,
  { title, length }: { title?: string; length?: string },
) {
  const fields = isMobile ? page.getByRole("dialog", { name: `Track ${n}` }) : form;
  const field = (name: string) => fields.getByLabel(isMobile ? name : `${name} ${n}`, { exact: true });
  if (isMobile && !(await fields.isVisible())) await form.getByRole("button", { name: new RegExp(`^${n}\\b`) }).click();
  if (title !== undefined) await field("Title").fill(title);
  if (length !== undefined) await field("Length").fill(length);
  if (isMobile) await fields.getByRole("button", { name: "Done" }).click();
}

/** A field on the Pull page, by its name. */
function pullField(page: Page, name: string): Locator {
  return page
    .getByRole("list", { name: "Fields after this Pull" })
    .getByRole("listitem")
    .filter({ has: page.getByText(name, { exact: true }) });
}

test("a Copy in Browse opens its Release", async ({ page, isMobile, smoker }) => {
  // Browse is scoped to the worker's Collection: a Copy there to open.
  const { id } = await makeRelease(page);
  const copy = await page.request.post("/api/copies", { data: { release_id: id, collection_id: smoker.collection.id } });
  expect(copy.ok(), await copy.text()).toBe(true);
  await page.goto("/browse");
  await expect(page.getByRole("heading", { level: 1, name: "Copies" })).toBeVisible();
  // A row's title opens the Copy (#1057): its Release is in the row's More
  // menu on desktops, and in the Copy Sheet the row opens on phones.
  const list = isMobile ? page.getByRole("list", { name: "Copies" }) : page.getByRole("table", { name: "Copies" });
  const title = (await list.locator("[data-km-row-target]").first().innerText()).trim();
  if (isMobile) {
    await list.getByRole("listitem").first().click();
    await page.getByRole("dialog").getByRole("link", { name: "Open Release" }).click();
  } else {
    await list.locator("tbody tr").first().getByRole("button", { name: "More actions" }).click();
    await page.getByRole("menuitem", { name: "Open Release" }).click();
  }
  await expect(page).toHaveURL(/\/releases\/\d+$/);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(title);
  await expect(section(page, "Tracklist")).toBeVisible();
});

test("a section edits on its own and saves", async ({ page, isMobile }) => {
  const { id } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  await expect(page.getByRole("heading", { level: 1, name: "夜の窓" })).toBeVisible();

  const details = section(page, "Details");
  const form = await edit(page, isMobile, "Details");
  await form.getByRole("textbox", { name: "Label 1", exact: true }).fill("Smoke Records");
  await form.getByRole("button", { name: "Add Variant" }).click();
  const tag = form.getByRole("combobox", { name: "Title, Variant 1" });
  await tag.click();
  await page.getByPlaceholder("Type a tag…").fill("ja-Latn");
  await page.getByRole("option", { name: "ja-Latn", exact: true }).click();
  await form.getByLabel("Title in Variant 1").fill("Yoru no Mado");
  // Escape in a picker closes the picker, not the section.
  await tag.click();
  await expect(page.getByPlaceholder("Type a tag…")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByPlaceholder("Type a tag…")).toBeHidden();
  await expect(form).toBeVisible();

  if (!isMobile) {
    // Only one section edits at a time: opening another asks first. (On
    // phones the editing section covers the page.)
    await section(page, "Notes").getByRole("button", { name: "Edit Notes" }).click();
    const ask = page.getByRole("alertdialog");
    await expect(ask).toContainText("Discard your changes to Details?");
    await ask.getByRole("button", { name: "Keep editing" }).click();
    await expect(form.getByLabel("Title in Variant 1")).toHaveValue("Yoru no Mado");
  }

  await form.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Details saved")).toBeVisible();
  await expect(form).toBeHidden();
  await expect(details).toContainText("Smoke Records");
  await expect(details).toContainText("Yoru no Mado");

  // It was saved, not just shown.
  await page.reload();
  await expect(section(page, "Details")).toContainText("Smoke Records");
  const saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.label).toBe("Smoke Records");
  expect(saved.title.variants).toEqual([{ tag: "ja-Latn", value: "Yoru no Mado" }]);
  // The rest of the Release is as it was.
  expect(saved.media[0].tracks.map((t: { title: { original: string } }) => t.title.original)).toEqual([
    "Shiokaze",
    "Hikari no ato",
  ]);
});

test("the Tracklist gains a Track, and Variants for every Track", async ({ page, isMobile }) => {
  const { id } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  const tracklist = section(page, "Tracklist");
  const form = await edit(page, isMobile, "Tracklist");
  await form.getByRole("button", { name: "Add Track" }).click();
  await editTrack(page, isMobile, form, 3, { title: "Tooi Kaigan", length: "4:47" });
  await form.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Tracklist saved")).toBeVisible();
  await expect(tracklist).toContainText("Tooi Kaigan");
  await expect(tracklist).toContainText(/3 Tracks · 12:57/i);

  let saved = await (await page.request.get(`/api/releases/${id}`)).json();
  const tracks = saved.media[0].tracks;
  expect(tracks.map((t: { title: { original: string } }) => t.title.original)).toEqual([
    "Shiokaze",
    "Hikari no ato",
    "Tooi Kaigan",
  ]);
  expect(tracks[2].length_ms).toBe(287000);

  // Every Track's Variants, a column per tag, or on phones one tag at a time.
  await tracklist.getByRole("button", { name: "Edit Variants" }).click();
  const grid = editor(page, isMobile, "Variants for all Tracks");
  await grid.getByRole("textbox").nth(0).fill("Shiokaze");
  await grid.getByRole("textbox").nth(2).fill("Tooi Kaigan (romaji)");
  await grid.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Track Variants saved")).toBeVisible();
  saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.media[0].tracks.map((t: { title: { variants: unknown[] } }) => t.title.variants)).toEqual([
    [{ tag: "ja-Latn", value: "Shiokaze" }],
    [],
    [{ tag: "ja-Latn", value: "Tooi Kaigan (romaji)" }],
  ]);
  // Track ids are kept, so Discs and images referring to them stay.
  expect(saved.media[0].tracks[0].id).toBe(tracks[0].id);
});

test("a Medium's Format is picked in the Tracklist", async ({ page, isMobile }) => {
  const { id } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  const tracklist = section(page, "Tracklist");
  await expect(tracklist).toContainText("CD · 2 Tracks");
  const form = await edit(page, isMobile, "Tracklist");
  await form.getByRole("combobox", { name: "Format" }).click();
  await page.getByRole("option", { name: "Vinyl" }).click();
  await form.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Tracklist saved")).toBeVisible();
  await expect(tracklist).toContainText("Vinyl · 2 Tracks");
  const saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.media[0].format).toBe("vinyl");
});

test("an answer from before a save doesn't undo it", async ({ page, isMobile }) => {
  const { id } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  const tracklist = section(page, "Tracklist");
  await expect(tracklist).toContainText("CD · 2 Tracks");
  const form = await edit(page, isMobile, "Tracklist");
  await choose(form.getByRole("combobox", { name: "Format" }), "Vinyl");

  // The next refresh reads the Release before the save, and is held until
  // after it. The save's own answer waits until its live event has come,
  // which is while that refresh is still on its way (#1463). Refreshes after
  // that wait too: another worker's Artist would bring one, and hide the fault.
  let older: Request | undefined;
  let read = () => {};
  const reading = new Promise<void>((resolve) => (read = resolve));
  let letGo = () => {};
  const held = new Promise<void>((resolve) => (letGo = resolve));
  let end = () => {};
  const ended = new Promise<void>((resolve) => (end = resolve));
  let refresh = () => {};
  const refreshing = new Promise<void>((resolve) => (refresh = resolve));
  for (const event of ["requestfinished", "requestfailed"] as const) {
    page.on(event as "requestfinished", (request) => {
      if (request === older) end();
    });
  }
  // Only this Release's own change fetches its Copies again.
  let told = () => {};
  const event = new Promise<void>((resolve) => (told = resolve));
  await page.route(`**/api/releases/${id}`, async (route) => {
    const request = route.request();
    if (request.method() === "PUT") {
      const response = await route.fetch();
      await event;
      await route.fulfill({ response });
    } else if (!older) {
      older = request;
      const response = await route.fetch();
      read();
      await held;
      // The page may have given up on it by now.
      await route.fulfill({ response }).catch(() => {});
    } else {
      await refreshing;
      await route.continue().catch(() => {});
    }
  });
  // Any Artist's change makes every Release stale.
  const artist = await page.request.post("/api/artists", {
    data: { name: { original: `Smoke Other ${Date.now()}`, variants: [] } },
  });
  expect(artist.ok(), await artist.text()).toBe(true);
  await waitFor("a refresh from before the save", reading);

  page.on("request", (request) => {
    if (new URL(request.url()).pathname === `/api/releases/${id}/copies`) told();
  });
  await form.getByRole("button", { name: "Save" }).click();
  await waitFor("the save's live event", event);
  await expect(page.getByText("Tracklist saved")).toBeVisible();
  await expect(tracklist).toContainText("Vinyl · 2 Tracks");

  letGo();
  await waitFor("the older answer", ended);
  // Time for the page to show it, if it took it.
  await page.waitForTimeout(300);
  expect(await tracklist.textContent()).toContain("Vinyl · 2 Tracks");

  // And the page still ends with the newest Release.
  const saved = await (await page.request.get(`/api/releases/${id}`)).json();
  const newer = await page.request.put(`/api/releases/${id}`, {
    data: {
      title: { original: "夜の窓", variants: [] },
      artist_credit: { entries: [{ artist_id: saved.artist_credit.entries[0].artist.id }] },
      media: [{ id: saved.media[0].id, position: 1, format: "dvd", tracks: [] }],
    },
  });
  expect(newer.ok(), await newer.text()).toBe(true);
  refresh();
  await expect(tracklist).toContainText("DVD");
});

test("a save's late answer doesn't undo a newer save", async ({ page, isMobile }) => {
  const { id } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  const details = section(page, "Details");
  await expect(details).toContainText("Harbour Records");
  const form = await edit(page, isMobile, "Notes");
  await form.getByRole("textbox").fill("Bought at the harbour market");

  // The save is made, but its answer is held.
  let save = () => {};
  const saved = new Promise<void>((resolve) => (save = resolve));
  let letGo = () => {};
  const held = new Promise<void>((resolve) => (letGo = resolve));
  // Refreshes after theirs was fetched wait: one would hide the fault.
  let fetched = false;
  let refresh = () => {};
  const refreshing = new Promise<void>((resolve) => (refresh = resolve));
  await page.route(`**/api/releases/${id}`, async (route) => {
    if (route.request().method() !== "PUT") {
      if (fetched) await refreshing;
      return route.continue().catch(() => {});
    }
    const response = await route.fetch();
    save();
    await held;
    await route.fulfill({ response });
  });
  await form.getByRole("button", { name: "Save" }).click();
  await waitFor("the save", saved);

  // Someone else saves after it, and the page fetches theirs first.
  const now = await (await page.request.get(`/api/releases/${id}`)).json();
  const other = await page.request.put(`/api/releases/${id}`, {
    data: {
      title: { original: "夜の窓", variants: [] },
      artist_credit: { entries: [{ artist_id: now.artist_credit.entries[0].artist.id }] },
      notes: now.notes,
      label: "Other Records",
      date: "1999",
    },
  });
  expect(other.ok(), await other.text()).toBe(true);
  // In Details itself, since Copies are fetched apart and can say it first. A
  // phone's Sheet over the page hides its heading from `getByRole`.
  const heading = page.getByRole("heading", { name: "Details", exact: true, includeHidden: true });
  await expect(page.locator("section").filter({ has: heading })).toContainText("Other Records");
  fetched = true;

  letGo();
  await expect(page.getByText("Notes saved")).toBeVisible();
  // Time for the page to show the save's answer, if it took it.
  await page.waitForTimeout(300);
  expect(await details.textContent()).toContain("Other Records");
  refresh();
  await expect(section(page, "Notes")).toContainText("Bought at the harbour market");
});

test("a Release's type is picked in Details", async ({ page, isMobile }) => {
  const { id } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  const form = await edit(page, isMobile, "Details");
  await form.getByRole("combobox", { name: "Type" }).click();
  await page.getByRole("option", { name: "EP" }).click();
  await form.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Details saved")).toBeVisible();
  const saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.release_type).toBe("ep");
});

test("the Artist credit gains an Artist made on the spot", async ({ page, isMobile }) => {
  const { id } = await makeRelease(page);
  const guest = `Smoke Guest ${Date.now()}`;
  await page.goto(`/releases/${id}`);
  const credit = await edit(page, isMobile, "Artist credit");
  await credit.getByRole("button", { name: "Add Artist" }).click();
  await credit.getByRole("combobox").filter({ hasText: "Pick an Artist" }).click();
  await page.getByPlaceholder("Search Artists…").fill(guest);
  await page.getByRole("option", { name: `Add Artist “${guest}”` }).click();
  await expect(credit).toContainText(`& ${guest}`);
  await credit.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Artist credit saved")).toBeVisible();
  const saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.artist_credit.original).toMatch(new RegExp(` & ${guest}$`));
  expect(saved.artist_credit.entries).toHaveLength(2);
});

test("a save from an older Release is refused, and keeps the draft", async ({ page, isMobile }) => {
  const { id, artistId } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  const notes = section(page, "Notes");
  const form = await edit(page, isMobile, "Notes");
  await form.getByRole("textbox").fill("Bought at the harbour market");

  // Someone else saves the Release while this edit is open.
  const other = await page.request.put(`/api/releases/${id}`, {
    data: {
      title: { original: "夜の窓", variants: [] },
      artist_credit: { entries: [{ artist_id: artistId }] },
      label: "Other Records",
      date: "1999",
    },
  });
  expect(other.ok(), await other.text()).toBe(true);

  await form.getByRole("button", { name: "Save" }).click();
  await expect(form).toContainText("This Release was saved elsewhere while you were editing");
  await expect(form.getByRole("textbox")).toHaveValue("Bought at the harbour market");
  let saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.notes ?? null).toBeNull();

  // Their save didn't touch the Notes: reloading moves the edit on to their
  // Release without asking anything, and saving then keeps both.
  await form.getByRole("button", { name: "Reload" }).click();
  await expect(form.getByRole("button", { name: "Reload" })).toBeHidden();
  await expect(form.getByRole("textbox")).toHaveValue("Bought at the harbour market");
  await expect(form).not.toContainText("saved elsewhere");
  await form.getByRole("button", { name: "Save" }).click();
  await expect(form).toBeHidden();
  await expect(notes).toContainText("Bought at the harbour market");
  saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.notes).toBe("Bought at the harbour market");
  expect(saved.label).toBe("Other Records");
});

test("the Details read and edit every Label, the Genres, Packaging, Comes with, status and Original date", async ({
  page,
  isMobile,
}) => {
  // #873, ADR 0020.
  const { id } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  const details = section(page, "Details");
  await expect(details).toContainText("Label · Catalogue number");
  await expect(details).toContainText("Not set");
  await expect(details).toContainText("Nothing");

  const form = await edit(page, isMobile, "Details");
  await form.getByLabel("Catalogue number 1", { exact: true }).fill("HR-001");
  await form.getByRole("button", { name: "Add Label" }).click();
  await form.getByRole("textbox", { name: "Label 2", exact: true }).fill("Tidewater");
  await form.getByLabel("Catalogue number 2", { exact: true }).fill("TWR-0088");
  await form.getByRole("button", { name: "Move Label 2 up" }).click();
  await expect(form.getByRole("textbox", { name: "Label 1", exact: true })).toHaveValue("Tidewater");
  const genre = form.getByLabel("Genres", { exact: true });
  await genre.fill("Jazz");
  await genre.press("Enter");
  await genre.fill("City Pop");
  await genre.press("Enter");
  await form.getByRole("button", { name: "Remove Jazz" }).click();
  await genre.fill("Jazz");
  await genre.press("Enter");
  await form.getByLabel("Original date", { exact: true }).fill("1989-07-21");
  await form.getByLabel("Release status", { exact: true }).click();
  await page.getByRole("option", { name: "Official", exact: true }).click();
  await form.getByLabel("Packaging", { exact: true }).click();
  await page.getByRole("option", { name: /^Digipak/ }).click();
  await form.getByRole("checkbox", { name: "Obi" }).check();
  await form.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Details saved")).toBeVisible();

  const saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.labels).toEqual([
    { label: "Tidewater", catalogue_number: "TWR-0088" },
    { label: "Harbour Records", catalogue_number: "HR-001" },
  ]);
  expect(saved.genres).toEqual(["City Pop", "Jazz"]);
  expect(saved.packaging).toBe("digipak");
  expect(saved.comes_with).toEqual(["obi"]);
  expect(saved.status).toBe("official");
  expect(saved.original_date).toBe("1989-07-21");

  // Read back: the main label marked, the Genres as chips.
  await expect(details).toContainText("Labels · 2");
  await expect(details).toContainText(/Tidewater\s*Main\s*TWR-0088/);
  for (const text of ["City Pop", "Digipak", "Obi", "Unknown · Official", "1989-07-21"]) {
    await expect(details).toContainText(text);
  }

  // The History marks what a list gained.
  await page.goto(`/releases/${id}?tab=history`);
  const latest = page.getByRole("list", { name: "Today" }).getByRole("listitem").first();
  await expect(latest).toContainText(/Added.*Tidewater/);
  await expect(latest).toContainText(/Added.*City Pop/);
});

test("after a refused save, their changes in the section are shown and never overwritten unasked", async ({
  page,
  context,
  isMobile,
}) => {
  const { id } = await makeRelease(page);
  // Two pages edit Details.
  await page.goto(`/releases/${id}`);
  const mine = await edit(page, isMobile, "Details");
  const other = await context.newPage();
  await other.goto(`/releases/${id}`);
  const theirs = await edit(other, isMobile, "Details");

  // This page changes the Label and the Date; the other the Label and the Genre, and saves first.
  await mine.getByRole("textbox", { name: "Label 1", exact: true }).fill("Mine Records");
  await mine.getByLabel("Date", { exact: true }).fill("1999-04-22");
  await theirs.getByRole("textbox", { name: "Label 1", exact: true }).fill("Their Records");
  await theirs.getByPlaceholder("Add a genre").fill("City pop");
  await theirs.getByPlaceholder("Add a genre").press("Enter");
  await theirs.getByRole("button", { name: "Save" }).click();
  await expect(other.getByText("Details saved")).toBeVisible();
  await other.close();

  // This page's save is refused; after Reload it shows what the other save changed.
  await mine.getByRole("button", { name: "Save" }).click();
  await expect(mine).toContainText("This Release was saved elsewhere while you were editing");
  await mine.getByRole("button", { name: "Reload" }).click();
  await expect(mine).toContainText(/Details was saved elsewhere\s*2 fields differ from what you started with\./);

  // Changed by both: no pick until one is made, and Save waits for it.
  const label = mine.getByRole("radiogroup", { name: "Labels: yours or theirs" });
  await expect(mine).toContainText("You both changed this. Theirs: Their Records");
  await expect(label.getByRole("radio", { name: "Keep mine" })).not.toBeChecked();
  await expect(label.getByRole("radio", { name: "Take theirs" })).not.toBeChecked();
  await expect(mine.getByRole("textbox", { name: "Label 1", exact: true })).toHaveValue("Mine Records");
  // Only they changed it: it starts on theirs.
  const genre = mine.getByRole("radiogroup", { name: "Genres: yours or theirs" });
  await expect(mine).toContainText("They changed this. Theirs: City pop");
  await expect(genre.getByRole("radio", { name: "Take theirs" })).toBeChecked();
  await expect(mine.getByRole("button", { name: "Remove City pop" })).toBeVisible();
  // Fields only this page changed aren't asked about.
  await expect(mine.getByRole("radiogroup", { name: "Date: yours or theirs" })).toHaveCount(0);
  await expect(mine.getByText("1 of 2 still to pick")).toBeVisible();
  await expect(mine.getByRole("button", { name: "Save" })).toBeDisabled();

  // Taking theirs puts their value in the field; keeping mine puts it back.
  await label.getByRole("radio", { name: "Take theirs" }).click();
  await expect(mine.getByRole("textbox", { name: "Label 1", exact: true })).toHaveValue("Their Records");
  await label.getByRole("radio", { name: "Keep mine" }).click();
  await expect(mine.getByRole("textbox", { name: "Label 1", exact: true })).toHaveValue("Mine Records");
  await expect(mine.getByText("All 2 picked")).toBeVisible();

  await mine.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Details saved")).toBeVisible();
  const saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.label).toBe("Mine Records");
  expect(saved.genre).toBe("City pop");
  expect(saved.date).toBe("1999-04-22");
});

test("a Track the other save retitled is asked about in the Tracklist", async ({ page, isMobile }) => {
  const { id } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  const form = await edit(page, isMobile, "Tracklist");
  await editTrack(page, isMobile, form, 1, { title: "Shiokaze (mine)" });

  // Someone else retitles Track 2.
  const release = await (await page.request.get(`/api/releases/${id}`)).json();
  const media = release.media.map((m: { id: number; position: number; tracks: { id: number; position: number; title: { original: string }; length_ms: number }[] }) => ({
    id: m.id,
    position: m.position,
    tracks: m.tracks.map((t) => ({
      id: t.id,
      position: t.position,
      title: { original: t.position === 2 ? "Hikari no Ato" : t.title.original, variants: [] },
      length_ms: t.length_ms,
    })),
  }));
  const put = await page.request.put(`/api/releases/${id}`, {
    data: {
      title: { original: release.title.original, variants: [] },
      artist_credit: { entries: release.artist_credit.entries.map((e: { artist: { id: number } }) => ({ artist_id: e.artist.id })) },
      label: release.label,
      date: release.date,
      media,
    },
  });
  expect(put.ok(), await put.text()).toBe(true);

  await form.getByRole("button", { name: "Save" }).click();
  await form.getByRole("button", { name: "Reload" }).click();
  const track = form.getByRole("radiogroup", { name: "Medium 1, Track 2: yours or theirs" });
  await expect(form).toContainText("They changed this. Theirs: Hikari no Ato");
  await expect(track.getByRole("radio", { name: "Take theirs" })).toBeChecked();
  if (isMobile) await expect(form.getByRole("button", { name: /Hikari no Ato/ })).toBeVisible();
  else await expect(form.getByLabel("Title 2", { exact: true })).toHaveValue("Hikari no Ato");
  await form.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Tracklist saved")).toBeVisible();
  const saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.media[0].tracks.map((t: { title: { original: string } }) => t.title.original)).toEqual([
    "Shiokaze (mine)",
    "Hikari no Ato",
  ]);
});

test("Cancel leaves the Release as it was, after asking", async ({ page, isMobile }) => {
  const { id } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  const form = await edit(page, isMobile, "Notes");
  await form.getByRole("textbox").fill("Not to be kept");
  await form.getByRole("button", { name: "Cancel" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Discard changes" }).click();
  await expect(form).toBeHidden();
  await expect(section(page, "Notes")).toContainText("No notes yet.");
  const saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.notes ?? null).toBeNull();
});

test("leaving the page or the tab with unsaved changes asks first", async ({ page, isMobile }) => {
  // On phones the section being edited covers the page, header included.
  test.skip(isMobile, "the editing section is full screen on phones");
  const { id } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  const tabs = page.getByRole("navigation", { name: "Release", exact: true });
  const form = await edit(page, isMobile, "Notes");
  await form.getByRole("textbox").fill("A draft");

  const ask = page.getByRole("alertdialog");
  await tabs.getByRole("link", { name: "Sources" }).click();
  await expect(ask).toContainText("Discard your changes to Notes?");
  await ask.getByRole("button", { name: "Keep editing" }).click();
  await expect(page).toHaveURL(new RegExp(`/releases/${id}$`));
  await expect(form.getByRole("textbox")).toHaveValue("A draft");

  const back = page.getByRole("navigation", { name: "breadcrumb" }).getByRole("link", { name: "Releases" });
  await back.click();
  await expect(ask).toContainText("Discard your changes to Notes?");
  await ask.getByRole("button", { name: "Keep editing" }).click();
  await expect(page).toHaveURL(new RegExp(`/releases/${id}$`));
  await expect(form.getByRole("textbox")).toHaveValue("A draft");

  await tabs.getByRole("link", { name: "Sources" }).click();
  await ask.getByRole("button", { name: "Discard changes" }).click();
  await expect(page).toHaveURL(new RegExp(`/releases/${id}\\?tab=sources$`));
  await expect(section(page, "Links")).toBeVisible();

  // Nothing is left to ask about.
  await back.click();
  await expect(page).toHaveURL(/\/releases(\?|$)/);
});

const text = (original: string) => ({ original, variants: [], display: { value: original, tag: null } });

/** Both sources beside the Release (#874): what `GET /api/releases/{id}/pull` answers. */
function combinedFor(mbid: string, discogsId: number, artistId: number) {
  const credit = {
    entries: [{ artist_id: artistId, name: text("Smoke Artist"), credited_name: null, join_phrase: "" }],
    original: "Smoke Artist",
  };
  const tracks = [
    { position: 1, number: "1", title: text("Shiokaze"), length_ms: 252000, isrcs: [] },
    { position: 2, number: "2", title: text("Hikari no ato"), length_ms: 238000, isrcs: [] },
  ];
  const values = (over: Record<string, unknown>) => ({
    title: text("夜の窓"),
    artist_credit: credit,
    date: "1999",
    labels: [{ label: "Harbour Records", catalogue_number: null }],
    barcode: null,
    country: null,
    genres: [],
    release_type: null,
    packaging: null,
    comes_with: [],
    status: null,
    original_date: null,
    tracklist: [{ position: 1, disc_ids: [], tracks }],
    offers_isrcs: true,
    ...over,
  });
  const side = (source: "musicbrainz" | "discogs", id: number, external_id: string, upstream: unknown) => ({
    source,
    external_id,
    snapshot: { id, source, external_id, fetched_at: "2026-11-02T10:00:00Z", checked_at: "2026-11-02T10:00:00Z", latest: true },
    related_snapshots: [],
    warnings: [],
    current: values({}),
    upstream,
    fields: [],
  });
  const cmp = (comparison: string, changed_upstream: boolean | null = null) => ({ comparison, changed_upstream });
  const field = (name: string, mb: unknown, dg: unknown, extra: Record<string, unknown> = {}) => ({
    field: name,
    combinable: ["labels", "genres", "isrcs"].includes(name),
    musicbrainz: mb,
    discogs: dg,
    combined: null,
    ...extra,
  });
  const label = (l: string, c: string | null) => ({ label: l, catalogue_number: c });
  return {
    revision: 1,
    current: values({}),
    musicbrainz: side(
      "musicbrainz",
      77,
      mbid,
      values({ date: "1999-04-22", labels: [label("Harbour Records", "HR-1")], status: "official" }),
    ),
    discogs: side("discogs", 78, String(discogsId), values({ packaging: "digipak", labels: [label("Tidewater", "TWR-8")] })),
    failed: [] as { source: string; reason: string }[],
    fields: [
      field("title", cmp("same"), cmp("same")),
      field("date", cmp("differs", true), cmp("same")),
      field("label", cmp("same"), cmp("differs")),
      field("labels", cmp("differs"), cmp("differs"), {
        combined: {
          entries: [
            { origin: "release", label: label("Harbour Records", "HR-1") },
            { origin: "discogs", label: label("Tidewater", "TWR-8") },
          ],
          left_out: [{ origin: "musicbrainz", label: label("Harbour Records", "HR-1"), duplicate_of: 0 }],
        },
      }),
      field("genres", cmp("missing"), cmp("missing"), { combined: { entries: [], left_out: [] } }),
      field("status", cmp("differs"), cmp("missing")),
      field("packaging", cmp("missing"), cmp("differs")),
      field("tracklist", cmp("same"), cmp("same")),
    ],
  };
}

test("Pull picks each field from either source and combines the Labels, in one save", async ({ page, isMobile }) => {
  const mbid = crypto.randomUUID();
  const discogsId = Math.floor(1e6 + Math.random() * 1e9);
  const { id, artistId } = await makeRelease(page, { musicbrainz_id: mbid, discogs_id: discogsId });
  const posted: { body: unknown; ifMatch: string | undefined }[] = [];
  let refuse = true;
  await page.route(`**/api/releases/${id}/pull*`, async (route: Route) => {
    const diff = combinedFor(mbid, discogsId, artistId);
    if (route.request().method() !== "POST") return route.fulfill({ json: diff });
    posted.push({ body: route.request().postDataJSON(), ifMatch: route.request().headers()["if-match"] });
    // The first is refused: the Release was saved elsewhere meanwhile.
    if (refuse) {
      refuse = false;
      return route.fulfill({
        status: 412,
        json: { code: "precondition_failed", message: "The Release has changed since then: it is at revision 2 now." },
      });
    }
    return route.fulfill({ json: diff });
  });

  await page.goto(`/releases/${id}`);
  await expect(page.getByRole("heading", { level: 1, name: "夜の窓" })).toBeVisible();
  await page.getByRole("link", { name: "Pull…" }).click();
  await expect(page).toHaveURL(new RegExp(`/releases/${id}/pull$`));
  await expect(page.getByText("夜の窓 after this Pull")).toBeVisible();

  const row = (field: string) => pullField(page, field);
  // The same everywhere: behind the switch.
  await expect(row("Title")).toHaveCount(0);
  await expect(page.getByText("Show the 3 fields that are the same")).toBeVisible();
  // Nothing is picked to begin with. Phones have the button once something is.
  const pull = page.getByRole("button", { name: /^Pull/ });
  if (isMobile) await expect(pull).toBeHidden();
  else await expect(pull).toBeDisabled();
  const changes = section(page, "What changes");
  await expect(changes).toContainText("Nothing yet");
  await expect(page.getByText("Date changed upstream since it was last pulled.")).toBeVisible();

  // A source with the Release's value, or none, isn't offered, and the row says which.
  await expect(row("Date").getByRole("radio", { name: "Discogs" })).toHaveCount(0);
  await expect(row("Date")).toContainText("Discogs says the same");
  await row("Date").getByRole("radio", { name: "MusicBrainz" }).click();
  await expect(row("Date").getByRole("radio", { name: "MusicBrainz" })).toBeChecked();
  await expect(row("Date")).toContainText("1999-04-22");
  await expect(row("Date")).toContainText("Now 1999");
  await expect(row("Release status").getByRole("radio", { name: "Discogs" })).toHaveCount(0);
  await expect(row("Release status")).toContainText("Discogs has none");
  await row("Release status").getByRole("radio", { name: "MusicBrainz" }).click();
  await row("Packaging").getByRole("radio", { name: "Discogs" }).click();
  // Combine shows the list it makes, each entry's origin, and what it left out.
  await expect(row("Genres")).toHaveCount(0);
  await row("Labels").getByRole("radio", { name: "Combine" }).click();
  await expect(row("Labels")).toContainText(/Tidewater TWR-8\s*from Discogs/);
  await expect(row("Labels")).toContainText("1 duplicate left out");
  await expect(changes).toContainText("Release status");
  await expect(page.getByRole("button", { name: "Take all 3 that differ from MusicBrainz" })).toBeVisible();

  await expect(pull).toHaveText("Pull 4 fields");
  await pull.click();
  // Refused: nothing was pulled, and Reload keeps the picks that still apply.
  await expect(page.getByText("was saved elsewhere while you were picking, so nothing was pulled")).toBeVisible();
  await page.getByRole("button", { name: "Reload and compare" }).click();
  await expect(pull).toHaveText("Pull 4 fields");
  await pull.click();

  await expect(page).toHaveURL(new RegExp(`/releases/${id}$`));
  await expect(page.getByText("Pulled 4 fields into 夜の窓")).toBeVisible();
  expect(posted).toHaveLength(2);
  expect(posted[1]).toEqual({
    body: {
      picks: { date: "musicbrainz", labels: "combine", status: "musicbrainz", packaging: "discogs" },
      musicbrainz_snapshot_id: 77,
      discogs_snapshot_id: 78,
    },
    ifMatch: '"1"',
  });
});

test("Add Copy on the Release records what the new Copy is missing", async ({ page }) => {
  const { id } = await makeRelease(page, { comes_with: ["obi", "slipcase"] });
  const name = `Missing ${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const made = await page.request.post("/api/collections", { data: { name } });
  expect(made.ok()).toBe(true);
  await page.goto(`/releases/${id}`);
  await section(page, "Copies").getByRole("button", { name: "Add Copy" }).click();
  const dialog = page.getByRole("dialog", { name: "Add Copy" });
  await dialog.getByRole("combobox", { name: "Collection" }).click();
  await page.getByRole("option", { name, exact: true }).click();
  const parts = dialog.getByRole("group", { name: "Missing parts" });
  await expect(dialog).toContainText("The Release comes with an obi and a slipcase.");
  await parts.getByRole("checkbox", { name: "Slipcase missing" }).check();
  await dialog.getByRole("button", { name: "Add Copy" }).click();
  // The new Copy's Sheet opens, missing its slipcase.
  const sheet = page.getByRole("dialog").filter({ has: page.getByRole("group", { name: "Missing parts" }) });
  await expect(sheet.getByRole("checkbox", { name: "Slipcase missing" })).toBeChecked();
  await expect(sheet.getByRole("checkbox", { name: "Obi missing" })).not.toBeChecked();
});

test("Pull goes on with MusicBrainz when Discogs doesn't answer, and tries Discogs alone again", async ({ page }) => {
  const mbid = crypto.randomUUID();
  const discogsId = Math.floor(1e6 + Math.random() * 1e9);
  const { id, artistId } = await makeRelease(page, { musicbrainz_id: mbid, discogs_id: discogsId });
  // Discogs answers once it has been fetched again.
  let answered = false;
  const fetched: unknown[] = [];
  const posted: unknown[] = [];
  await page.route(`**/api/releases/${id}/pull*`, async (route: Route) => {
    const diff = combinedFor(mbid, discogsId, artistId);
    if (route.request().method() === "POST") posted.push(route.request().postDataJSON());
    if (answered) return route.fulfill({ json: diff });
    return route.fulfill({
      json: {
        ...diff,
        discogs: null,
        failed: [{ source: "discogs", reason: "Discogs refused the token" }],
        fields: diff.fields.map((field) => ({ ...field, discogs: null })),
      },
    });
  });
  await page.route(`**/api/releases/${id}/snapshots`, async (route: Route) => {
    if (route.request().method() !== "POST") return route.fallback();
    fetched.push(route.request().postDataJSON());
    answered = true;
    return route.fulfill({ json: { snapshots: [] } });
  });

  await page.goto(`/releases/${id}/pull`);
  await expect(page.getByText("夜の窓 after this Pull")).toBeVisible();
  const discogs = section(page, "Discogs");
  await expect(discogs).toContainText("Discogs didn't answer");
  await expect(discogs).toContainText("Discogs refused the token.");
  await expect(discogs).toContainText("Pull from MusicBrainz now, or try Discogs again.");

  // MusicBrainz's values and picks are there; Discogs can't be picked, and
  // what only Discogs had waits for it.
  const row = (field: string) => pullField(page, field);
  await expect(row("Labels").getByRole("radio", { name: "MusicBrainz" })).toBeVisible();
  await expect(row("Labels").getByRole("radio", { name: "Discogs" })).toHaveCount(0);
  await expect(row("Packaging")).toHaveCount(0);
  await expect(row("Date")).toContainText("Discogs didn't answer");
  await row("Date").getByRole("radio", { name: "MusicBrainz" }).click();
  const pull = page.getByRole("button", { name: /^Pull/ });
  await expect(pull).toHaveText("Pull 1 field");
  await pull.click();
  await expect(page).toHaveURL(new RegExp(`/releases/${id}$`));
  expect(posted).toEqual([
    { picks: { date: "musicbrainz" }, musicbrainz_snapshot_id: 77, discogs_snapshot_id: null },
  ]);

  // Try again fetches Discogs alone, and its column comes in.
  await page.goto(`/releases/${id}/pull`);
  await discogs.getByRole("button", { name: "Try Discogs again" }).click();
  await expect(discogs).not.toContainText("didn't answer");
  await expect(discogs.getByRole("button", { name: "Take all 2 that differ from Discogs" })).toBeVisible();
  await expect(row("Packaging").getByRole("radio", { name: "Discogs" })).toBeEnabled();
  expect(fetched).toEqual([{ source: "discogs" }]);
});

test("a pasted MusicBrainz link links the Release", async ({ page, isMobile }) => {
  const { id } = await makeRelease(page);
  const mbid = crypto.randomUUID();
  const discogs = Math.floor(1e6 + Math.random() * 1e9);
  await page.goto(`/releases/${id}?tab=sources`);
  const links = section(page, "Links");
  await expect(links).toContainText("Not linked");
  const form = await edit(page, isMobile, "Links");
  await form.getByLabel("MusicBrainz release").fill(`https://musicbrainz.org/release/${mbid}`);
  await form.getByLabel("Discogs release").fill("not a release");
  await form.getByRole("button", { name: "Save" }).click();
  await expect(form).toContainText("That isn't a Discogs release number");
  await form.getByLabel("Discogs release").fill(`https://www.discogs.com/release/${discogs}-Some-Title`);
  await form.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Links saved")).toBeVisible();
  const saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.musicbrainz_id).toBe(mbid);
  expect(saved.discogs_id).toBe(discogs);
  // Linked, it can pull: no hint to link it first.
  await expect(page.getByRole("link", { name: "Pull…" }).first()).not.toHaveAttribute("title");
});

test("a snapshot is deleted after asking, unless fields were pulled from it", async ({ page }) => {
  const mbid = crypto.randomUUID();
  const { id } = await makeRelease(page, { musicbrainz_id: mbid });
  const snapshot = (sid: number, day: string, latest: boolean) => ({
    id: sid,
    source: "musicbrainz",
    external_id: mbid,
    fetched_at: `${day}T10:00:00Z`,
    checked_at: `${day}T10:00:00Z`,
    latest,
  });
  let kept = [snapshot(902, "2026-11-20", true), snapshot(901, "2026-11-01", false)];
  const deleted: number[] = [];
  await page.route(`**/api/releases/${id}/snapshots*`, (route) =>
    route.fulfill({ json: { snapshots: kept } }),
  );
  await page.route(`**/api/releases/${id}/snapshots/*`, async (route) => {
    if (route.request().method() !== "DELETE") return route.fallback();
    const sid = Number(route.request().url().split("/").pop());
    if (sid === 901)
      return route.fulfill({
        status: 409,
        json: {
          code: "conflict",
          message: "the Release's title was last pulled from this Snapshot: pull it from a newer one first",
        },
      });
    deleted.push(sid);
    kept = [snapshot(901, "2026-11-01", true)];
    return route.fulfill({ status: 204 });
  });
  await page.goto(`/releases/${id}?tab=sources`);
  const snapshots = section(page, "MusicBrainz");
  await expect(snapshots).toContainText("Fetched Nov 20, 2026");

  // The newest: the dialog says what goes, and Cancel keeps it.
  const newest = snapshots.getByRole("listitem").filter({ hasText: "Fetched Nov 20, 2026" });
  await newest.getByRole("button", { name: "Delete…" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("It's the newest");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toBeHidden();
  expect(deleted).toEqual([]);
  await newest.getByRole("button", { name: "Delete…" }).click();
  await dialog.getByRole("button", { name: "Delete Snapshot" }).click();
  await expect(page.getByText("Deleted the Snapshot")).toBeVisible();
  expect(deleted).toEqual([902]);
  await expect(snapshots).not.toContainText("Fetched Nov 20, 2026");
  await expect(snapshots.getByRole("listitem")).toContainText("Newest");

  // One a field was pulled from is refused, and the dialog says why.
  const older = snapshots.getByRole("listitem").filter({ hasText: "Fetched Nov 1, 2026" });
  await older.getByRole("button", { name: "Delete…" }).click();
  await dialog.getByRole("button", { name: "Delete Snapshot" }).click();
  await expect(dialog).toContainText("The Release's title was last pulled from this Snapshot");
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(snapshots).toContainText("Fetched Nov 1, 2026");
});

test("a Release that isn't linked can't pull, and says where to link it", async ({ page }) => {
  const { id } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  await page.getByRole("link", { name: "Pull…" }).click();
  await expect(page.getByText("Nothing to pull from yet")).toBeVisible();
  await page.getByRole("link", { name: "Open Sources" }).click();
  await expect(page).toHaveURL(new RegExp(`/releases/${id}\\?tab=sources`));
});

test("images import from MusicBrainz by that name, and an unlinked source says how to link it", async ({ page }) => {
  // Linked to MusicBrainz only: the Cover Art Archive is offered as
  // MusicBrainz (#435), and Discogs says what to do instead of being dead.
  const { id } = await makeRelease(page, { musicbrainz_id: crypto.randomUUID() });
  await page.route(`**/api/releases/${id}/image-sources/cover_art_archive`, (route) =>
    route.fulfill({ json: { source: "cover_art_archive", images: [] } }),
  );
  await page.goto(`/releases/${id}`);
  const images = section(page, "Images");
  await images.getByRole("button", { name: "Import", exact: true }).click();
  const musicbrainz = page.getByRole("menuitem", { name: /^MusicBrainz/ });
  await expect(musicbrainz).toContainText("Cover Art Archive");
  const discogs = page.getByRole("menuitem", { name: /^Discogs/ });
  await expect(discogs).toContainText("Link a Discogs release on Sources first");
  await musicbrainz.click();
  const dialog = page.getByRole("dialog", { name: "Images from MusicBrainz" });
  await expect(dialog).toContainText("MusicBrainz has no images of this release.");
  await dialog.getByRole("button", { name: "Cancel" }).click();

  // The hint leads to where it's linked.
  await images.getByRole("button", { name: "Import", exact: true }).click();
  await discogs.click();
  await expect(page).toHaveURL(new RegExp(`/releases/${id}\\?tab=sources$`));
  await expect(section(page, "Links")).toBeVisible();
});

test("a Release without a MusicBrainz link says where to link it for images", async ({ page }) => {
  const { id } = await makeRelease(page);
  await page.goto(`/releases/${id}`);
  await section(page, "Images").getByRole("button", { name: "Import", exact: true }).click();
  const item = page.getByRole("menuitem", { name: /^MusicBrainz/ });
  await expect(item).toContainText("Link a MusicBrainz release on Sources first");
  await item.click();
  await expect(page).toHaveURL(new RegExp(`/releases/${id}\\?tab=sources$`));
  await expect(section(page, "Links")).toContainText("Not linked");
});

test("artwork is picked from Apple Music's albums, in a store of the User's choosing", async ({ page }) => {
  // Mocked: CI never asks Apple (tests/apple_music.rs asks a fake).
  const { id } = await makeRelease(page);
  const album = (sourceId: string, title: string, foundBy: string, storefront: string) => ({
    source_id: sourceId,
    kind: "front",
    medium_id: null,
    types: [],
    comment: null,
    thumbnail_url: null,
    image_url: `https://is1-ssl.mzstatic.com/image/thumb/x/${sourceId}.jpg/10000x10000-100.jpg`,
    width: null,
    height: null,
    image_id: null,
    album: { title, artist: "Smoke Artist", year: 1999, track_count: 2, storefront, found_by: foundBy },
  });
  const listed: string[] = [];
  await page.route(`**/api/releases/${id}/image-sources/apple_music*`, async (route) => {
    const request = route.request();
    if (request.method() === "POST") {
      return route.fulfill({ json: { added: [{ id: 1 }], skipped: [], body: request.postDataJSON() } });
    }
    const storefront = new URL(request.url()).searchParams.get("storefront") ?? "us";
    listed.push(storefront);
    return route.fulfill({
      json: {
        source: "apple_music",
        storefront,
        images:
          storefront === "jp"
            ? [album("100", "夜の窓", "barcode", "jp"), album("300", "夜の窓 (Live)", "search", "jp")]
            : [],
      },
    });
  });
  await page.goto(`/releases/${id}`);
  await section(page, "Images").getByRole("button", { name: "Import", exact: true }).click();
  await page.getByRole("menuitem", { name: "Apple Music" }).click();
  const dialog = page.getByRole("dialog", { name: "Images from Apple Music" });
  await expect(dialog).toContainText("Apple Music's US store has no album with this Release's barcode or name.");
  // Not "all": the candidates are different albums.
  await expect(dialog.getByRole("button", { name: /^Import all/ })).toHaveCount(0);

  await dialog.getByRole("textbox", { name: "Apple Music store" }).fill("jp");
  await dialog.getByRole("button", { name: "Search this store" }).click();
  await expect(dialog.getByRole("checkbox")).toHaveCount(2);
  await expect(dialog.getByText("1999 · 2 tracks")).toHaveCount(2);
  // Only the album with the Release's barcode is under that.
  await expect(dialog.getByRole("group", { name: "Same barcode" }).getByRole("checkbox")).toHaveCount(1);
  expect(listed).toEqual(["us", "jp"]);

  await dialog.getByRole("checkbox", { name: /夜の窓 \(Live\)/ }).check();
  const imported = page.waitForRequest((r) => r.method() === "POST" && r.url().includes("/image-sources/apple_music"));
  await dialog.getByRole("button", { name: "Import 1 image" }).click();
  expect((await imported).postDataJSON()).toEqual({ images: ["300"], set_front: false, storefront: "jp" });
  await expect(page.getByText("1 image added")).toBeVisible();
  await expect(dialog).toBeHidden();
});
