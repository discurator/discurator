import type { Locator, Page, Route } from "@playwright/test";

import { expect, test } from "./support";

// The Add flow: a barcode typed (or scanned, with the camera and the
// BarcodeDetector faked) finds a Release already here, MusicBrainz's and
// Discogs' candidates arrive each on its own, a busy source is retried
// alone, and the Copy is added, then undone. The sources' lookups and
// searches are mocked in the browser (`page.route`): CI never reaches them.
// Each test makes its own Collection and Release.

type Made = { stamp: string; barcode: string; collectionId: number; collectionName: string; releaseId: number };

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

/** A Collection, and a Release of one Medium with a barcode no other test uses, and `extra` fields. */
async function makeRelease(page: Page, extra: Record<string, unknown> = {}): Promise<Made> {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const barcode = `49${String(Date.now()).slice(-9)}${String(Math.floor(Math.random() * 100)).padStart(2, "0")}`;
  const collectionName = `Add ${stamp}`;
  const collection = await post<{ id: number }>(page, "/api/collections", { name: collectionName });
  const artist = await post<{ id: number }>(page, "/api/artists", {
    name: { original: `Add Artist ${stamp}`, variants: [] },
  });
  const release = await post<{ id: number }>(page, "/api/releases", {
    title: { original: `Add Smoke ${stamp}`, variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
    barcode,
    media: [{ position: 1, tracks: [{ position: 1, title: { original: "Dawn", variants: [] }, length_ms: 200000 }] }],
    ...extra,
  });
  return { stamp, barcode, collectionId: collection.id, collectionName, releaseId: release.id };
}

/** Copies go in `collectionId`, as if it were the last one used. */
async function addTo(page: Page, collectionId: number) {
  await page.addInitScript((id) => {
    localStorage.setItem("discurator.add.target", JSON.stringify({ collectionId: id, locationId: null }));
  }, collectionId);
}

async function copiesIn(page: Page, collectionId: number): Promise<number> {
  const response = await page.request.get(`/api/copies?collection_id=${collectionId}`);
  expect(response.ok()).toBe(true);
  const body = (await response.json()) as { total: number };
  return body.total;
}

const none = { candidates: [], truncated: false, releases: [] };

function musicbrainzCandidate(id: string, title: string) {
  return {
    id,
    title,
    artist: "Mina Kurosawa",
    artist_credit: [],
    date: "2018-03-07",
    country: "JP",
    labels: [{ name: "Sunfield Records", catalogue_number: "SFCD-2201" }],
    media: [{ format: "CD", position: 1, track_count: 12 }],
    score: 100,
  };
}

function discogsCandidate(id: number, title: string) {
  return {
    id,
    title,
    barcodes: [],
    formats: ["CD", "Album"],
    genres: [],
    labels: ["Sunfield Records"],
    styles: [],
    year: 2018,
    country: "Japan",
    catalogue_number: "SFCD-2201",
  };
}

/** Answer the source lookups for any barcode with `musicbrainz` and `discogs`, counting the requests. */
async function sources(
  page: Page,
  musicbrainz: (n: number) => { status: number; json: unknown },
  discogs: (n: number) => { status: number; json: unknown },
) {
  const asked = { musicbrainz: 0, discogs: 0 };
  await page.route("**/api/barcodes/*/musicbrainz*", async (route: Route) => {
    asked.musicbrainz += 1;
    await route.fulfill(musicbrainz(asked.musicbrainz));
  });
  await page.route("**/api/barcodes/*/discogs*", async (route: Route) => {
    asked.discogs += 1;
    await route.fulfill(discogs(asked.discogs));
  });
  return asked;
}

/** The Releases already here that it may be: rows on phones, cards to pick from on desktops. */
function knownReleases(page: Page, isMobile: boolean): Locator {
  return page.getByRole(isMobile ? "list" : "radiogroup", { name: "Already in Discurator" });
}

/** Choose one of them, which on a phone goes on to the New Copy form. */
async function pickKnown(known: Locator, isMobile: boolean, title: string) {
  await known.getByRole(isMobile ? "button" : "radio", { name: title }).click();
}

async function typeBarcode(page: Page, barcode: string, isMobile: boolean) {
  await page.goto("/add");
  if (isMobile) await page.getByRole("radio", { name: "Type barcode" }).click();
  await page.getByRole("textbox", { name: "Barcode" }).fill(barcode);
  await page.getByRole("button", { name: "Look up" }).click();
}

test("a barcode finds the Release already here, and a second Copy is added, then undone", async ({
  page,
  isMobile,
}) => {
  const made = await makeRelease(page);
  await post(page, "/api/copies", { release_id: made.releaseId, collection_id: made.collectionId });
  await addTo(page, made.collectionId);
  await sources(
    page,
    () => ({ status: 200, json: none }),
    () => ({ status: 409, json: { code: "conflict", message: `${made.collectionName} isn't linked to a Discogs account` } }),
  );

  await typeBarcode(page, made.barcode, isMobile);
  const known = knownReleases(page, isMobile);
  await expect(known.getByText(`Add Smoke ${made.stamp}`)).toBeVisible();
  await expect(known.getByText("1 Copy, in this Collection")).toBeVisible();
  // Discogs can't be asked without the Collection's own link, and says so.
  if (isMobile) await page.getByRole("radio", { name: /^Discogs · / }).click();
  await expect(page.getByText(/isn't linked to a Discogs account, so Discogs wasn't searched/)).toBeVisible();

  await pickKnown(known, isMobile, `Add Smoke ${made.stamp}`);
  // On phones its button is in the bar at the bottom, outside the form.
  const form = page.getByRole("form", { name: "New Copy" });
  await expect(form.getByText(`${made.collectionName} already has this`)).toBeVisible();
  await page.getByRole("button", { name: "Add a second Copy", exact: true }).click();

  const toast = page.locator("[data-sonner-toast]").filter({ hasText: "Copy added" });
  await expect(toast).toBeVisible();
  await expect(toast).toContainText(`Add Smoke ${made.stamp} to ${made.collectionName}`);
  expect(await copiesIn(page, made.collectionId)).toBe(2);
  // Back to finding the next one.
  await expect(form).toHaveCount(0);

  await toast.getByRole("button", { name: "Undo" }).click();
  await expect(page.locator("[data-sonner-toast]").filter({ hasText: "Copy removed" })).toBeVisible();
  expect(await copiesIn(page, made.collectionId)).toBe(1);
});

test("a Copy is added missing the obi its Release comes with, and its Sheet says so", async ({ page, isMobile }) => {
  const made = await makeRelease(page, { comes_with: ["obi"] });
  await addTo(page, made.collectionId);
  await sources(
    page,
    () => ({ status: 200, json: none }),
    () => ({ status: 200, json: none }),
  );

  await typeBarcode(page, made.barcode, isMobile);
  const known = knownReleases(page, isMobile);
  await expect(known.getByText(`Add Smoke ${made.stamp}`)).toBeVisible();
  await pickKnown(known, isMobile, `Add Smoke ${made.stamp}`);
  const form = page.getByRole("form", { name: "New Copy" });
  // Only what the Release comes with: an obi, no slipcase.
  const parts = form.getByRole("group", { name: "Missing parts" });
  await expect(form).toContainText("The Release comes with an obi.");
  await expect(parts.getByRole("checkbox")).toHaveCount(1);
  await parts.getByRole("checkbox", { name: "Obi missing" }).check();
  // A Digital Copy has no parts to miss.
  await form.getByRole("radio", { name: "Digital" }).click();
  await expect(parts).toHaveCount(0);
  await form.getByRole("radio", { name: "Physical" }).click();
  await expect(parts.getByRole("checkbox", { name: "Obi missing" })).toBeChecked();
  await page.getByRole("button", { name: "Add Copy", exact: true }).click();
  await expect(page.locator("[data-sonner-toast]").filter({ hasText: "Copy added" })).toBeVisible();

  const listed = (await (await page.request.get(`/api/copies?collection_id=${made.collectionId}`)).json()) as {
    copies: { id: number; missing_parts: string[] }[];
  };
  expect(listed.copies.map((copy) => copy.missing_parts)).toEqual([["obi"]]);
  await page.goto(`/browse?copy=${listed.copies[0].id}`);
  const sheet = page.getByRole("dialog");
  await expect(sheet.getByRole("group", { name: "Missing parts" }).getByRole("checkbox", { name: "Obi missing" })).toBeChecked({
    timeout: 15_000,
  });
});

test("a busy MusicBrainz shows beside Discogs' candidates, and its Retry asks it alone", async ({ page, isMobile }) => {
  const made = await makeRelease(page);
  await addTo(page, made.collectionId);
  const asked = await sources(
    page,
    (n) =>
      n === 1
        ? { status: 503, json: { code: "busy", message: "MusicBrainz is busy: try again in a minute" } }
        : { status: 200, json: { ...none, candidates: [musicbrainzCandidate("mb-1", "Yoake no Machi")] } },
    () => ({ status: 200, json: { ...none, candidates: [discogsCandidate(101, "Mina Kurosawa – Yoake no Machi")] } }),
  );

  await typeBarcode(page, made.barcode, isMobile);
  if (isMobile) await page.getByRole("radio", { name: /^Discogs · / }).click();
  await expect(page.getByRole("radio", { name: /Mina Kurosawa – Yoake no Machi/ })).toBeVisible();
  if (isMobile) await page.getByRole("radio", { name: /^MusicBrainz · / }).click();
  await expect(page.getByText("MusicBrainz is busy, so its releases aren't here.", { exact: false })).toBeVisible();

  await page.getByRole("button", { name: "Retry MusicBrainz" }).click();
  await expect(page.getByRole("radio", { name: /Yoake no Machi · Mina Kurosawa/ })).toBeVisible();
  expect(asked).toEqual({ musicbrainz: 2, discogs: 1 });
});

test("a candidate of each source is added as one new Release", async ({ page, isMobile }) => {
  const made = await makeRelease(page);
  await addTo(page, made.collectionId);
  await sources(
    page,
    () => ({ status: 200, json: { ...none, candidates: [musicbrainzCandidate("mb-1", "Yoake no Machi")] } }),
    () => ({ status: 200, json: { ...none, candidates: [discogsCandidate(101, "Mina Kurosawa – Yoake no Machi")] } }),
  );
  // Making the Release would fetch from the sources: the add is mocked too.
  let posted: Record<string, unknown> | undefined;
  await page.route("**/api/copies/add", async (route: Route) => {
    posted = route.request().postDataJSON();
    const copy = await post<Record<string, unknown>>(page, "/api/copies", {
      release_id: made.releaseId,
      collection_id: made.collectionId,
    });
    await route.fulfill({ status: 201, json: { copy, release_created: false, linked: [], warnings: [] } });
  });

  await typeBarcode(page, made.barcode, isMobile);
  await page.getByRole("radio", { name: /Yoake no Machi · Mina Kurosawa/ }).click();
  if (isMobile) await page.getByRole("radio", { name: /^Discogs · / }).click();
  await page.getByRole("radio", { name: /Mina Kurosawa – Yoake no Machi/ }).click();
  if (isMobile) {
    await expect(page.getByText("MusicBrainz release chosen · Discogs release chosen")).toBeVisible();
    await page.getByRole("button", { name: "Continue" }).click();
  }
  const form = page.getByRole("form", { name: "New Copy" });
  await expect(form.getByText("New Release", { exact: true })).toBeVisible();
  await form.getByRole("combobox", { name: "Disc 1" }).click();
  await page.getByRole("option", { name: /^NM/ }).click();
  await page.getByRole("button", { name: "Add Copy", exact: true }).click();

  await expect(page.locator("[data-sonner-toast]").filter({ hasText: "Copy added" })).toBeVisible();
  expect(posted).toMatchObject({
    collection_id: made.collectionId,
    musicbrainz_id: "mb-1",
    discogs_id: 101,
    discs: [{ position: 1, media_condition: "NM" }],
  });
});

test("nobody knowing a barcode offers a search by title", async ({ page, isMobile }) => {
  const made = await makeRelease(page);
  await addTo(page, made.collectionId);
  await sources(
    page,
    () => ({ status: 200, json: none }),
    () => ({ status: 504, json: { code: "timed_out", message: "Discogs didn't answer in time" } }),
  );
  await page.route("**/api/musicbrainz/releases*", (route: Route) =>
    route.fulfill({ json: { releases: [musicbrainzCandidate("mb-2", "Paper Lanterns")], total: 1 } }),
  );
  await page.route("**/api/discogs/releases*", (route: Route) => route.fulfill({ json: { releases: [], total: 0 } }));

  await typeBarcode(page, "4710000000001", isMobile);
  await expect(page.getByRole("heading", { name: "No match for 4710000000001" })).toBeVisible();
  await expect(page.getByText(/Discogs didn't answer in time/)).toBeVisible();
  const searchForm = page.getByRole("form", { name: "Search Discurator, MusicBrainz and Discogs" });
  await searchForm.getByRole("textbox", { name: "Search by title and artist" }).fill("Paper Lanterns");
  await searchForm.getByRole("button", { name: "Search" }).click();
  await expect(page.getByRole("radio", { name: /Paper Lanterns · Mina Kurosawa/ })).toBeVisible();
});

/** Search by title and artist from the start of Add. */
async function searchText(page: Page, q: string) {
  await page.goto("/add");
  await page.getByRole("radio", { name: "Search", exact: true }).click();
  const form = page.getByRole("form", { name: "Search Discurator, MusicBrainz and Discogs" });
  await form.getByRole("textbox", { name: "Search by title and artist" }).fill(q);
  await form.getByRole("button", { name: "Search" }).click();
}

/** Answer the sources' text searches with these. */
async function searches(page: Page, musicbrainz: unknown[], discogs: unknown[]) {
  await page.route("**/api/musicbrainz/releases*", (route: Route) =>
    route.fulfill({ json: { releases: musicbrainz, total: musicbrainz.length } }),
  );
  await page.route("**/api/discogs/releases*", (route: Route) =>
    route.fulfill({ json: { releases: discogs, total: discogs.length } }),
  );
}

test("a search by title finds the Release already here that neither source has, and adds a Copy", async ({
  page,
  isMobile,
}) => {
  const made = await makeRelease(page);
  await post(page, "/api/copies", { release_id: made.releaseId, collection_id: made.collectionId });
  await addTo(page, made.collectionId);
  await searches(page, [], []);
  const title = `Add Smoke ${made.stamp}`;

  await searchText(page, title);
  const known = knownReleases(page, isMobile);
  const own = known.getByRole(isMobile ? "button" : "radio", { name: title });
  await expect(own).toBeVisible();
  await expect(known.getByText("1 Copy, in this Collection")).toBeVisible();
  await expect(page.getByRole("heading", { name: /^No match for|^Nothing found/ })).toHaveCount(0);

  await own.click();
  await expect(page.getByText("already has this")).toBeVisible();
  await page.getByRole("button", { name: "Add a second Copy" }).click();
  await expect(page.getByText("Copy added")).toBeVisible();
  expect(await copiesIn(page, made.collectionId)).toBe(2);
});

test("a search by title and artist together finds the Release already here", async ({ page, isMobile }) => {
  const made = await makeRelease(page);
  await addTo(page, made.collectionId);
  await searches(page, [], []);
  const artist = await post<{ id: number }>(page, "/api/artists", {
    name: { original: `黒沢${made.stamp}`, variants: [{ tag: "ja-Latn", value: `Mína Kurosawa${made.stamp}` }] },
  });
  const title = `Paper Lanterns ${made.stamp}`;
  await post(page, "/api/releases", {
    title: { original: title, variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
  });
  const known = knownReleases(page, isMobile);
  const own = known.getByRole(isMobile ? "button" : "radio", { name: title });

  for (const q of [`${title} mina kurosawa`, `kurosawa mina ${title.toLowerCase()}`]) {
    await searchText(page, q);
    await expect(own).toBeVisible();
  }
});

test("a search shows the Releases here before the sources answer, the best few of many", async ({ page, isMobile }) => {
  const made = await makeRelease(page);
  await addTo(page, made.collectionId);
  const artist = `Add Artist ${made.stamp}`;
  const { artist_credit } = (await (await page.request.get(`/api/releases/${made.releaseId}`)).json()) as {
    artist_credit: { entries: { artist: { id: number } }[] };
  };
  for (let n = 1; n <= 5; n++) {
    await post(page, "/api/releases", {
      title: { original: `Encore ${n} ${made.stamp}`, variants: [] },
      artist_credit: { entries: [{ artist_id: artist_credit.entries[0].artist.id }] },
    });
  }
  // A Copy of the linked Release is known even when it isn't among the best few.
  await post(page, "/api/copies", { release_id: made.releaseId, collection_id: made.collectionId });
  let answer = () => {};
  const held = new Promise<void>((resolve) => (answer = resolve));
  await page.route("**/api/musicbrainz/releases*", async (route: Route) => {
    await held;
    const linked = { ...musicbrainzCandidate("mb-3", "Linked Lanterns"), release_id: made.releaseId };
    await route.fulfill({ json: { releases: [linked], total: 1 } });
  });
  await page.route("**/api/discogs/releases*", (route: Route) => route.fulfill({ json: { releases: [], total: 0 } }));

  await searchText(page, artist);
  const known = knownReleases(page, isMobile);
  await expect(known.getByRole(isMobile ? "button" : "radio")).toHaveCount(5);
  const more = page.getByRole("link", { name: /^All \d+ Releases matching/ });
  await expect(more).toBeVisible();

  answer();
  await page.getByRole("radio", { name: /Linked Lanterns/ }).click();
  if (isMobile) await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByText("already has this")).toBeVisible();
  if (isMobile) await page.getByRole("button", { name: "Back to matches" }).click();

  await more.click();
  await expect(page).toHaveURL(/\/releases\?q=Add/);
});

test("a search Discurator couldn't answer isn't taken for no match", async ({ page, isMobile }) => {
  const made = await makeRelease(page);
  await addTo(page, made.collectionId);
  await searches(page, [], []);
  // Only the click may end the failure. A live event (another worker making a
  // Release) searches again by itself, so this page gets none (#1206).
  await page.route("**/api/events", () => {});
  let failing = true;
  await page.route("**/api/releases?*", (route: Route) =>
    failing
      ? route.fulfill({ status: 500, json: { code: "internal", message: "the database is away" } })
      : route.fallback(),
  );
  await searchText(page, `Add Smoke ${made.stamp}`);
  await expect(page.getByText(/already in Discurator couldn't be searched/)).toBeVisible();
  await expect(page.getByRole("heading", { name: /^No match for/ })).toHaveCount(0);
  failing = false;
  await page.getByRole("button", { name: "Retry Discurator" }).click();
  await expect(knownReleases(page, isMobile).getByText(`Add Smoke ${made.stamp}`)).toBeVisible();
});

test("the camera reads a barcode, and a blocked camera offers typing it", async ({ page, isMobile }) => {
  test.skip(!isMobile, "Only phones scan with the camera.");
  const made = await makeRelease(page);
  await addTo(page, made.collectionId);
  await sources(
    page,
    () => ({ status: 200, json: none }),
    () => ({ status: 200, json: none }),
  );
  // A camera showing a blank picture (blocked once `smoke.camera` says so),
  // and a detector that reads the barcode in it. A string, since the specs
  // are type-checked without the DOM's types.
  await page.addInitScript({
    content: `
      navigator.mediaDevices.getUserMedia = async () => {
        if (localStorage.getItem("smoke.camera") === "blocked") {
          throw new DOMException("Permission denied", "NotAllowedError");
        }
        const canvas = document.createElement("canvas");
        canvas.width = 64;
        canvas.height = 64;
        canvas.getContext("2d").fillRect(0, 0, 64, 64);
        return canvas.captureStream(5);
      };
      window.BarcodeDetector = class {
        static async getSupportedFormats() { return ["ean_13", "upc_a"]; }
        async detect() { return [{ rawValue: ${JSON.stringify(made.barcode)} }]; }
      };
    `,
  });

  // The camera reads the barcode at once, before the Collections have
  // loaded: until they have, the lookup can't start, and that isn't "No
  // match" (#276). Hold them back until the scan is in.
  let releaseCollections = () => {};
  const collectionsHeld = new Promise<void>((resolve) => (releaseCollections = resolve));
  await page.route("**/api/collections", async (route: Route) => {
    await collectionsHeld;
    await route.continue();
  });

  await page.goto("/add");
  await expect(page.getByText(made.barcode)).toBeVisible();
  await expect(page.getByRole("heading", { name: /^No match for/ })).toHaveCount(0);
  releaseCollections();
  await expect(knownReleases(page, isMobile)).toContainText(`Add Smoke ${made.stamp}`);
  await expect(page.getByRole("heading", { name: /^No match for/ })).toHaveCount(0);

  await page.evaluate(() => localStorage.setItem("smoke.camera", "blocked"));
  await page.getByRole("button", { name: "Back to scanning" }).click();
  await expect(page.getByRole("heading", { name: "The camera is blocked" })).toBeVisible();
  await page.getByRole("button", { name: "Type barcode" }).click();
  await expect(page.getByRole("textbox", { name: "Barcode" })).toBeVisible();
});

/** A name no other test uses, after `what`. */
const unique = (what: string) => `${what} ${Date.now()}-${Math.floor(Math.random() * 1e6)}`;

/**
 * Close the Copy's Sheet with its X, once the Copy has loaded: until then its
 * footer's button is called Close too (#1214).
 */
async function closeCopy(page: Page, isMobile: boolean) {
  const sheet = page.getByRole("dialog");
  await expect(sheet.getByRole("button", { name: /^Save/ })).toBeVisible();
  await sheet.getByRole("button", { name: isMobile ? /^Back to / : "Close" }).click();
  await expect(sheet).toHaveCount(0);
}

/** The dialog for entering a Release by hand (#1017). */
const byHand = (page: Page) => page.getByRole("dialog", { name: "Enter a Release yourself" });

/** Search the open credit's Artist `row` for `name`. */
async function searchArtist(page: Page, row: number, name: string) {
  // One row is just "Artist" on desktops, numbered on phones.
  await byHand(page).getByRole("combobox", { name: /^Artist( \d+)?$/ }).nth(row).click();
  await page.getByPlaceholder("Search Artists…").fill(name);
}

test("a Release nobody knows is entered by hand, with its barcode, and gets a Copy", async ({ page, isMobile }) => {
  const made = await makeRelease(page);
  const location = await post<{ id: number }>(page, "/api/locations", { name: `Shelf ${made.stamp}` });
  await page.addInitScript(
    (target) => localStorage.setItem("discurator.add.target", JSON.stringify(target)),
    { collectionId: made.collectionId, locationId: location.id },
  );
  await sources(
    page,
    () => ({ status: 200, json: none }),
    () => ({ status: 200, json: none }),
  );
  const barcode = `48${made.barcode.slice(2)}`;
  const [title, romaji, newArtist] = [unique("手作り"), unique("Tezukuri"), unique("Hand Band")];

  await typeBarcode(page, barcode, isMobile);
  // In No match, whose own form it's under.
  await expect(page.getByRole("heading", { name: `No match for ${barcode}` })).toBeVisible();
  await page.getByRole("button", { name: "Enter it yourself" }).last().click();
  const dialog = byHand(page);
  await expect(dialog.getByRole("textbox", { name: "Barcode" })).toHaveValue(barcode);

  // Without a title or an Artist, the fields say what's missing.
  await dialog.getByRole("button", { name: "Add Release" }).click();
  await expect(dialog.getByText("Title needs its Original.")).toBeVisible();
  await expect(dialog.getByText("Pick an Artist, or remove the row.")).toBeVisible();

  await dialog.getByRole("textbox", { name: "Title", exact: true }).fill(title);
  await dialog.getByRole("button", { name: "Add Variant" }).click();
  await dialog.getByRole("combobox", { name: /Variant|Tag|Language/ }).click();
  await page.getByPlaceholder("Type a tag…").fill("ja-Latn");
  await page.getByRole("option", { name: "ja-Latn", exact: true }).click();
  await dialog.getByRole("textbox", { name: /Variant|Name/ }).fill(romaji);

  // An Artist here already, whose exact name comes first and marked…
  await searchArtist(page, 0, `add artist ${made.stamp}`);
  await expect(page.getByText("Goes by this name")).toBeVisible();
  await expect(page.getByRole("option").first()).toHaveText(`Add Artist ${made.stamp}`);
  await page.getByRole("option").first().click();
  // …and one there isn't yet.
  await dialog.getByRole("button", { name: "Add Artist" }).click();
  await searchArtist(page, 1, newArtist);
  await page.getByRole("option", { name: `Add Artist “${newArtist}”` }).click();
  await expect(dialog).toContainText(`Reads as: Add Artist ${made.stamp} & ${newArtist}`);

  // The server takes 50 characters between two Artists: the field says so.
  const joined = dialog.getByRole("combobox", { name: /^Joined by/ }).first();
  await joined.fill("x".repeat(51));
  await dialog.getByRole("button", { name: "Add Release" }).click();
  await expect(dialog.getByText("What joins two Artists is at most 50 characters.")).toBeVisible();
  await joined.fill(" & ");
  await page.keyboard.press("Tab");
  await dialog.getByRole("button", { name: "Add Release" }).click();

  // Its page, with Add Copy open on Add's Collection and Location.
  await expect(page).toHaveURL(/\/releases\/\d+$/);
  const id = Number(new URL(page.url()).pathname.split("/").pop());
  const addCopy = page.getByRole("dialog", { name: "Add Copy" });
  await expect(addCopy).toContainText("has no Media yet: each Medium its Tracklist gains gives the Copy a Disc");
  await expect(addCopy.getByRole("combobox", { name: "Collection" })).toContainText(made.collectionName);
  await expect(addCopy.getByRole("combobox", { name: "Location" })).toContainText(`Shelf ${made.stamp}`);
  await addCopy.getByRole("button", { name: "Add Copy" }).click();
  await expect(page).toHaveURL(/[?&]copy=\d+/);

  const saved = await (await page.request.get(`/api/releases/${id}`)).json();
  expect(saved.title).toMatchObject({ original: title, variants: [{ tag: "ja-Latn", value: romaji }] });
  expect(saved.barcode).toBe(barcode);
  expect(saved.artist_credit.original).toBe(`Add Artist ${made.stamp} & ${newArtist}`);
  const { copies } = await (await page.request.get(`/api/copies?collection_id=${made.collectionId}`)).json();
  expect(copies).toHaveLength(1);
  expect(copies[0]).toMatchObject({ release: { id }, location_id: location.id });

  // It counts as added this session, on phones, which say so.
  await closeCopy(page, isMobile);
  if (isMobile) {
    await page.getByRole("link", { name: "Back to Releases" }).click();
    await page.getByRole("button", { name: "Open menu" }).click();
    await page.getByRole("link", { name: "Add Copy" }).click();
    await expect(page.getByText("1 added this session")).toBeVisible();
  }
  // Neither coming back nor a reload opens Add Copy again.
  await page.goto(`/releases/${id}`);
  await page.reload();
  await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
  await expect(addCopy).toHaveCount(0);
});

test("a title already here is noticed while entering a Release, which needn't get a Copy", async ({ page }) => {
  const made = await makeRelease(page);
  await addTo(page, made.collectionId);
  const title = `Add Smoke ${made.stamp}`;
  // Another Artist's Release of the same title, in a Variant.
  const other = await post<{ id: number }>(page, "/api/artists", { name: { original: unique("Other"), variants: [] } });
  await post(page, "/api/releases", {
    title: { original: unique("別の"), variants: [{ tag: "ja-Latn", value: title }] },
    artist_credit: { entries: [{ artist_id: other.id }] },
  });

  await page.goto("/add");
  await page.getByRole("radio", { name: "Search", exact: true }).click();
  // What was typed fills in the Title, searched for or not.
  await page.getByRole("textbox", { name: "Search by title and artist" }).fill(title.toUpperCase());
  await page.getByRole("button", { name: "Enter it yourself" }).click();
  const dialog = byHand(page);
  await expect(dialog.getByRole("textbox", { name: "Title", exact: true })).toHaveValue(title.toUpperCase());
  await expect(dialog.getByRole("textbox", { name: "Barcode" })).toHaveCount(0);
  const notice = dialog.getByRole("status").filter({ hasText: "have the same title" });
  await expect(notice.getByRole("link")).toHaveCount(2);

  // The credited Artist's come first.
  await searchArtist(page, 0, `Add Artist ${made.stamp}`);
  await page.getByRole("option", { name: `Add Artist ${made.stamp}`, exact: true }).click();
  await expect(notice.getByRole("link").first()).toHaveAttribute("href", `/releases/${made.releaseId}`);

  // Its link asks first, since what's entered would be lost.
  await notice.getByRole("link").first().click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Keep editing" }).click();
  await dialog.getByRole("checkbox", { name: "Add a Copy of it next" }).uncheck();
  await dialog.getByRole("button", { name: "Add Release" }).click();
  await expect(page).toHaveURL(/\/releases\/\d+$/);
  expect(page.url()).not.toMatch(new RegExp(`/releases/${made.releaseId}$`));
  await expect(page.getByRole("button", { name: "Add Copy" }).first()).toBeVisible();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(await copiesIn(page, made.collectionId)).toBe(0);
});

test("a Release entered by hand is filled in like any other, and its Copy gains a Disc", async ({ page, isMobile }) => {
  const made = await makeRelease(page);
  await addTo(page, made.collectionId);
  const title = unique("Filled In");
  await page.goto("/add");
  await page.getByRole("radio", { name: "Search", exact: true }).click();
  await page.getByRole("button", { name: "Enter it yourself" }).click();
  await byHand(page).getByRole("textbox", { name: "Title", exact: true }).fill(title);
  await searchArtist(page, 0, `Add Artist ${made.stamp}`);
  await page.getByRole("option", { name: `Add Artist ${made.stamp}`, exact: true }).click();
  await byHand(page).getByRole("button", { name: "Add Release" }).click();
  await page.getByRole("dialog", { name: "Add Copy" }).getByRole("button", { name: "Add Copy" }).click();
  await expect(page).toHaveURL(/[?&]copy=\d+/);
  const copyId = Number(new URL(page.url()).searchParams.get("copy"));
  const discs = async () => (await (await page.request.get(`/api/copies/${copyId}`)).json()).discs.length;
  expect(await discs()).toBe(0);
  await closeCopy(page, isMobile);

  // A card becomes a form in its place, and on phones a Sheet.
  const editor = (card: string) => page.getByRole(isMobile ? "dialog" : "form", { name: card, exact: true });
  await page.getByRole("button", { name: "Edit Details" }).click();
  await editor("Details").getByRole("textbox", { name: "Date", exact: true }).fill("1999");
  await editor("Details").getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Details saved")).toBeVisible();

  await page.getByRole("button", { name: "Edit Tracklist" }).click();
  await editor("Tracklist").getByRole("button", { name: "Add Medium" }).click();
  // Its first Track is a row on desktops, and on phones a drawer the row opens.
  const track = page.getByRole("dialog", { name: "Track 1" });
  if (isMobile) {
    if (!(await track.isVisible())) await editor("Tracklist").getByRole("button", { name: /^1\b/ }).click();
    await track.getByLabel("Title", { exact: true }).fill("Dawn");
    await track.getByRole("button", { name: "Done" }).click();
  } else {
    await editor("Tracklist").getByLabel("Title 1", { exact: true }).fill("Dawn");
  }
  await editor("Tracklist").getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Tracklist saved")).toBeVisible();
  await expect.poll(discs).toBe(1);
});
