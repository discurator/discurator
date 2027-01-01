import type { Locator, Page } from "@playwright/test";

import { choose, expect, test } from "./support";

// The Artist page: reaching it from a Release's credit, editing its name and
// links, and accepting MusicBrainz's aliases as Variants. Each test makes
// its own Artist and Release. MusicBrainz is mocked in the browser
// (`page.route` on the offers); accepting them is the real server.

// Every Collection: most of these Releases have no Copy, and one test picks
// a scope of its own.
test.use({ scope: "all" });

test.beforeEach(async ({ page }) => {
  // Romanised names first, so an added ja-Latn Variant is what this User sees.
  const prefs = await page.request.patch("/api/me/preferences", { data: { display_variants: ["ja-Latn"] } });
  expect(prefs.ok()).toBe(true);
});

type Made = { artistId: number; releaseId: number; name: string };

async function makeArtist(page: Page, links: { musicbrainz_id?: string } = {}): Promise<Made> {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const name = `星野 ${stamp}`;
  const artist = await page.request.post("/api/artists", {
    data: { name: { original: name, variants: [] }, ...links },
  });
  expect(artist.ok(), await artist.text()).toBe(true);
  const artistId = (await artist.json()).id as number;
  const release = await page.request.post("/api/releases", {
    data: {
      title: { original: "灯台", variants: [{ tag: "ja-Latn", value: "Tōdai" }] },
      artist_credit: { entries: [{ artist_id: artistId }] },
      label: "Harbour Records",
      date: "2004",
      media: [{ position: 1, tracks: [{ position: 1, title: { original: "Kaze", variants: [] } }] }],
    },
  });
  expect(release.ok(), await release.text()).toBe(true);
  return { artistId, releaseId: (await release.json()).id as number, name };
}

const randomUuid = () =>
  "xxxxxxxx-xxxx-4xxx-8xxx-xxxxxxxxxxxx".replace(/x/g, () => Math.floor(Math.random() * 16).toString(16));

/** A card of the page, by its heading. */
function section(page: Page, name: string): Locator {
  return page.locator("section").filter({ has: page.getByRole("heading", { name, exact: true }) });
}

/** A card's editor, opened with its Edit button: a form in its place, and on phones a Sheet over the page. */
async function edit(page: Page, isMobile: boolean, name: string): Promise<Locator> {
  await section(page, name).getByRole("button", { name: `Edit ${name}` }).click();
  const form = page.getByRole(isMobile ? "dialog" : "form", { name, exact: true });
  await expect(form).toBeVisible();
  return form;
}

/** One of the Artist's tabs. */
async function tab(page: Page, name: string) {
  await page.getByRole("navigation", { name: "Artist", exact: true }).getByRole("link", { name }).click();
}

/** A field on the Pull page, by its name. */
function pullField(page: Page, name: string): Locator {
  return page
    .getByRole("list", { name: "Fields after this Pull" })
    .getByRole("listitem")
    .filter({ has: page.getByText(name, { exact: true }) });
}

test("a Release's credit opens its Artist, which lists its Releases", async ({ page }) => {
  const { releaseId, name } = await makeArtist(page);
  await page.goto(`/releases/${releaseId}`);
  await expect(page.getByRole("heading", { level: 1, name: "Tōdai" })).toBeVisible();
  await section(page, "Artist credit").getByRole("link", { name }).click();

  await expect(page).toHaveURL(/\/artists\/\d+$/);
  await expect(page.getByRole("heading", { level: 1, name })).toBeVisible();
  const releases = section(page, "Releases");
  await expect(releases.getByRole("link", { name: /Tōdai/ })).toBeVisible();
  await expect(releases.getByText("2004 · Harbour Records")).toBeVisible();
  // Not linked to MusicBrainz: nothing to offer.
  await expect(section(page, "Variants from MusicBrainz")).toHaveCount(0);

  await releases.getByRole("link", { name: /Tōdai/ }).click();
  await expect(page).toHaveURL(new RegExp(`/releases/${releaseId}$`));
});

test("a compilation where only a Track credits the Artist is under Appears on, and both follow the scope", async ({
  page,
}) => {
  const made = await makeArtist(page);
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const various = await post("/api/artists", { name: { original: `Various ${Date.now()}`, variants: [] } });
  const other = await post("/api/artists", { name: { original: "Harbour Lights", variants: [] } });
  const sampler = await post("/api/releases", {
    title: { original: "Harbour Nights", variants: [] },
    artist_credit: { entries: [{ artist_id: various.id }] },
    date: "2005",
    media: [
      {
        position: 1,
        tracks: [
          { position: 1, title: { original: "Opening", variants: [] }, artist_credit: { entries: [{ artist_id: other.id }] } },
          {
            position: 2,
            title: { original: "Kazaguruma", variants: [] },
            artist_credit: {
              entries: [
                { artist_id: other.id, join_phrase: " feat. " },
                { artist_id: made.artistId, credited_name: { original: "Mina K.", variants: [] } },
              ],
            },
          },
        ],
      },
    ],
  });
  // A Copy of the compilation only, in a Collection of its own.
  const collection = await post("/api/collections", { name: `Appears ${Date.now()}` });
  await post("/api/copies", { release_id: sampler.id, collection_id: collection.id });

  await page.goto(`/artists/${made.artistId}`);
  const releases = section(page, "Releases");
  const appears = section(page, "Appears on");
  await expect(releases.getByRole("link", { name: /Tōdai/ })).toBeVisible();
  await expect(releases.getByText("Harbour Nights")).toHaveCount(0);
  await expect(appears.getByRole("link", { name: /Harbour Nights/ })).toBeVisible();
  const row = appears.getByRole("listitem");
  await expect(row).toHaveCount(1);
  // Only the Track that credits the Artist.
  await expect(row.getByText(/^Track \d/)).toHaveCount(1);
  await expect(row).toContainText("Track 2 · Kazaguruma · as feat. Mina K.");
  await expect(appears.getByText("On a Track, not the Release · All Collections")).toBeVisible();

  // Scoped to that Collection: its Copy's Release appears, the Artist's own has no Copy there.
  await page.evaluate((id) => localStorage.setItem("discurator.scope", String(id)), collection.id);
  await page.reload();
  await expect(appears.getByRole("link", { name: /Harbour Nights/ })).toBeVisible();
  await expect(releases.getByText("This Collection has no Copy of a Release credited to this Artist.")).toBeVisible();
  await expect(releases.getByText(/^In Appears/)).toBeVisible();
  await page.evaluate(() => localStorage.removeItem("discurator.scope"));
});

test("the name and links edit on their own", async ({ page, isMobile }) => {
  const { artistId, name } = await makeArtist(page);
  await page.goto(`/artists/${artistId}`);
  const nameCard = section(page, "Name");
  const nameForm = await edit(page, isMobile, "Name");
  await nameForm.getByRole("button", { name: "Add Variant" }).click();
  await nameForm.getByRole("combobox", { name: "Name, Variant 1" }).click();
  await page.getByPlaceholder("Type a tag…").fill("ja-Latn");
  await page.getByRole("option", { name: "ja-Latn", exact: true }).click();
  await nameForm.getByLabel("Name in Variant 1").fill("Hoshino Test");
  await nameForm.getByLabel("Sort name").fill("Hoshino, Test");
  await nameForm.getByRole("button", { name: "Save" }).click();

  await expect(nameForm).toBeHidden();
  await expect(page.getByRole("heading", { level: 1, name: "Hoshino Test" })).toBeVisible();
  await expect(page.getByText(`${name} · Original`).first()).toBeVisible();
  await expect(nameCard.getByText("Hoshino, Test")).toBeVisible();

  await tab(page, "Sources");
  const links = section(page, "Links");
  const form = await edit(page, isMobile, "Links");
  await form.getByLabel("MusicBrainz artist").fill("https://musicbrainz.org/artist/not-an-id");
  await form.getByRole("button", { name: "Save" }).click();
  await expect(form.getByText("That isn't a MusicBrainz artist ID or a link to an artist.")).toBeVisible();
  const id = randomUuid();
  await form.getByLabel("MusicBrainz artist").fill(`https://musicbrainz.org/artist/${id}`);
  await form.getByRole("button", { name: "Save" }).click();
  await expect(links.getByRole("link", { name: id })).toHaveAttribute("href", `https://musicbrainz.org/artist/${id}`);
});

test("an Artist's details edit, and pull from MusicBrainz", async ({ page, isMobile }) => {
  // #876: the Details card, and the Pull page with MusicBrainz mocked.
  const mbid = randomUuid();
  const { artistId } = await makeArtist(page, { musicbrainz_id: mbid });
  await page.goto(`/artists/${artistId}`);
  const details = section(page, "Details");
  await expect(details).toContainText("MusicBrainz may have them");
  const form = await edit(page, isMobile, "Details");
  await choose(form.getByLabel("Type", { exact: true }), "Group");
  await form.getByLabel("Formed", { exact: true }).fill("1986");
  await form.getByLabel("Disambiguation", { exact: true }).fill("Japanese jazz ensemble");
  await form.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Details saved")).toBeVisible();
  await expect(details).toContainText("Formed · Broke up");
  await expect(details).toContainText("still active");
  const saved = await (await page.request.get(`/api/artists/${artistId}`)).json();
  expect(saved.artist_type).toBe("group");
  expect(saved.begin_date).toBe("1986");

  // The Pull: only what MusicBrainz has a different value for is offered.
  const current = { sort_name: saved.sort_name, artist_type: "group", begin_date: "1986", disambiguation: "Japanese jazz ensemble" };
  const upstream = { ...current, area: "Tokyo", country: "JP", begin_date: "1986-04" };
  const cmp = (comparison: string) => ({ comparison, changed_upstream: null });
  const posted: unknown[] = [];
  await page.route(`**/api/artists/${artistId}/pull*`, async (route) => {
    if (route.request().method() === "POST") posted.push(route.request().postDataJSON());
    await route.fulfill({
      json: {
        current,
        musicbrainz: {
          source: "musicbrainz",
          external_id: mbid,
          snapshot: { id: 41, source: "musicbrainz", external_id: mbid, fetched_at: "2026-11-12T10:00:00Z", checked_at: "2026-11-12T10:00:00Z", latest: true },
          upstream,
        },
        discogs: null,
        fields: [
          { field: "sort_name", musicbrainz: cmp("same"), discogs: null, pulled: null },
          { field: "artist_type", musicbrainz: cmp("same"), discogs: null, pulled: null },
          { field: "area", musicbrainz: cmp("differs"), discogs: null, pulled: null },
          { field: "country", musicbrainz: cmp("differs"), discogs: null, pulled: null },
          { field: "begin_date", musicbrainz: cmp("differs"), discogs: null, pulled: null },
          { field: "end_date", musicbrainz: cmp("missing"), discogs: null, pulled: null },
          { field: "disambiguation", musicbrainz: cmp("same"), discogs: null, pulled: null },
        ],
      },
    });
  });
  await page.getByRole("link", { name: "Pull…" }).first().click();
  await expect(page).toHaveURL(new RegExp(`/artists/${artistId}/pull$`));
  await expect(pullField(page, "Area")).toContainText("MusicBrainz says Tokyo");
  // What both already say isn't there.
  await expect(pullField(page, "Type")).toHaveCount(0);
  await pullField(page, "Area").getByRole("radio", { name: "MusicBrainz" }).click();
  await pullField(page, "Formed").getByRole("radio", { name: "MusicBrainz" }).click();
  await expect(pullField(page, "Formed")).toContainText("Now 1986");
  await expect(section(page, "What changes")).toContainText("Formed");
  await page.getByRole("button", { name: "Pull 2 fields" }).click();
  await expect(page).toHaveURL(new RegExp(`/artists/${artistId}$`));
  await expect(page.getByText(/^Pulled 2 fields into/)).toBeVisible();
  expect(posted).toEqual([
    { picks: { area: "musicbrainz", begin_date: "musicbrainz" }, musicbrainz_snapshot_id: 41, discogs_snapshot_id: null },
  ]);
});

test("a link another Artist has names it, and opens it", async ({ page, isMobile }) => {
  const discogs = Math.floor(Math.random() * 1e9) + 1;
  const holder = await makeArtist(page);
  const held = await page.request.put(`/api/artists/${holder.artistId}`, {
    data: { name: { original: holder.name, variants: [] }, discogs_id: discogs },
  });
  expect(held.ok(), await held.text()).toBe(true);
  const { artistId } = await makeArtist(page);
  await page.goto(`/artists/${artistId}`);

  await tab(page, "Sources");
  const links = await edit(page, isMobile, "Links");
  await links.getByLabel("Discogs artist").fill(String(discogs));
  await links.getByRole("button", { name: "Save" }).click();
  await expect(links).toContainText(`Already used by ${holder.name}`);
  await links.getByRole("link", { name: holder.name }).click();
  // The draft asks first, then the holder opens.
  await page.getByRole("button", { name: "Discard changes" }).click();
  await expect(page).toHaveURL(new RegExp(`/artists/${holder.artistId}$`));
  await expect(page.getByRole("heading", { level: 1, name: holder.name })).toBeVisible();
});

test("an Artist merges into another, which takes its credits and links", async ({ page, isMobile }) => {
  const discogs = Math.floor(Math.random() * 1e9) + 1;
  const musicbrainz = randomUuid();
  // The one to keep has a MusicBrainz ID; its duplicate, spelt otherwise, a
  // different one and a Discogs ID, and a Release of its own.
  const kept = await makeArtist(page, { musicbrainz_id: musicbrainz });
  const spare = `${kept.name} (spare)`;
  const made = await page.request.post("/api/artists", {
    data: { name: { original: spare, variants: [] }, musicbrainz_id: randomUuid(), discogs_id: discogs },
  });
  expect(made.ok(), await made.text()).toBe(true);
  const merged = (await made.json()).id as number;
  const release = await page.request.post("/api/releases", {
    data: { title: { original: "Spare Parts", variants: [] }, artist_credit: { entries: [{ artist_id: merged }] } },
  });
  expect(release.ok()).toBe(true);
  const releaseId = (await release.json()).id as number;

  await page.goto(`/artists/${merged}`);
  await expect(page.getByRole("heading", { level: 1, name: spare })).toBeVisible();
  if (isMobile) {
    await page.getByRole("button", { name: "More actions" }).click();
    await page.getByRole("menuitem", { name: "Merge into another Artist…" }).click();
  } else {
    await page.getByRole("button", { name: "Merge into another Artist" }).click();
  }
  const dialog = page.getByRole("dialog", { name: `Merge ${spare} into another Artist` });
  await dialog.getByRole("combobox", { name: "Artist to keep" }).click();
  await page.getByPlaceholder("Search Artists…").fill(kept.name);
  // Not itself, though its name matches the search too.
  await expect(page.getByRole("option", { name: new RegExp(`^${spare}`) })).toHaveCount(0);
  await page.getByRole("option", { name: new RegExp(`^${kept.name}`) }).click();

  await expect(dialog).toContainText(`1 Release credits ${spare}. They'll credit ${kept.name}, still reading “${spare}”.`);
  await expect(dialog).toContainText(`Its Discogs ID ${discogs} moves to ${kept.name}.`);
  const merge = dialog.getByRole("button", { name: `Merge into ${kept.name}` });
  await expect(merge).toBeDisabled();
  await dialog.getByRole("radio", { name: new RegExp(`^${kept.name}'s`) }).click();
  await merge.click();

  await expect(page).toHaveURL(new RegExp(`/artists/${kept.artistId}$`));
  await expect(page.getByText(`Merged ${spare} into ${kept.name}`)).toBeVisible();
  await expect(section(page, "Releases").getByRole("link", { name: /Spare Parts/ })).toBeVisible();
  await tab(page, "Sources");
  const links = section(page, "Links");
  await expect(links.getByRole("link", { name: musicbrainz })).toBeVisible();
  await expect(links.getByRole("link", { name: String(discogs) })).toBeVisible();
  // The credit still reads as it did.
  const credit = await (await page.request.get(`/api/releases/${releaseId}`)).json();
  expect(credit.artist_credit.original).toBe(spare);

  // The merged Artist's page says where it went.
  await page.goto(`/artists/${merged}`);
  await expect(page.getByText(`Merged into ${kept.name}`)).toBeVisible();
  await page.getByRole("link", { name: `Go to ${kept.name}` }).click();
  await expect(page).toHaveURL(new RegExp(`/artists/${kept.artistId}$`));
});

test("MusicBrainz's aliases are offered and the ticked ones added", async ({ page }) => {
  const musicbrainz_id = randomUuid();
  const { artistId, name } = await makeArtist(page, { musicbrainz_id });
  let looks = 0;
  await page.route(`**/api/artists/${artistId}/variant-offers`, (route) => {
    looks += 1;
    return route.fulfill({
      json:
        looks === 1
          ? {
              musicbrainz_id,
              offers: [
                { tag: "en", value: "Test Hoshino", primary: true, current: null },
                { tag: "ja-Latn", value: "Hoshino Test", primary: true, current: null },
                { tag: "ko", value: "호시노", primary: false, current: null },
              ],
              skipped: [{ tag: "ja", value: name, reason: "original" }],
              warnings: ["MusicBrainz merged the artist this one is linked to into another; these are that one's aliases."],
            }
          : {
              musicbrainz_id,
              offers: [{ tag: "ko", value: "호시노", primary: false, current: null }],
              skipped: [
                { tag: "ja", value: name, reason: "original" },
                { tag: "en", value: "Test Hoshino", reason: "present" },
                { tag: "ja-Latn", value: "Hoshino Test", reason: "present" },
              ],
              warnings: [],
            },
    });
  });
  await page.goto(`/artists/${artistId}`);
  const offers = section(page, "Variants from MusicBrainz");
  // Nothing asks MusicBrainz until the User clicks (#1016).
  await expect(offers.getByRole("button", { name: "Check MusicBrainz for Variants" })).toBeVisible();
  await expect(section(page, "Name")).toBeVisible();
  expect(looks).toBe(0);
  await offers.getByRole("button", { name: "Check MusicBrainz for Variants" }).click();
  await expect(offers.getByText(/merged the artist/)).toBeVisible();
  // Only the tag this User's preferences name starts ticked.
  await expect(offers.getByRole("checkbox", { name: /Hoshino Test/ })).toBeChecked();
  await expect(offers.getByRole("checkbox", { name: /Test Hoshino/ })).not.toBeChecked();
  await expect(offers.getByRole("checkbox", { name: /호시노/ })).not.toBeChecked();
  await offers.getByRole("checkbox", { name: /Test Hoshino/ }).click();
  await expect(offers.getByRole("button", { name: "Add 2 Variants" })).toBeVisible();
  await offers.getByRole("checkbox", { name: /Test Hoshino/ }).click();
  await offers.getByRole("button", { name: "1 name it has already" }).click();
  await expect(offers.getByText(/is the Original/)).toBeVisible();

  await offers.getByRole("button", { name: "Add 1 Variant" }).click();
  await expect(page.getByText("1 Variant added")).toBeVisible();
  // Shown by this User's preferences (ja-Latn first), the Original under it.
  await expect(page.getByRole("heading", { level: 1, name: "Hoshino Test" })).toBeVisible();
  await expect(section(page, "Name").getByText(/^ja-Latn\s*Hoshino Test$/)).toBeVisible();
  await expect(offers.getByRole("checkbox")).toHaveCount(1);
  await expect(offers.getByRole("button", { name: "3 names it has already" })).toBeVisible();

  const saved = await (await page.request.get(`/api/artists/${artistId}`)).json();
  expect(saved.name.variants).toEqual([{ tag: "ja-Latn", value: "Hoshino Test" }]);
});

test("an Artist MusicBrainz no longer has says so, once the User asks", async ({ page }) => {
  const { artistId } = await makeArtist(page, { musicbrainz_id: randomUuid() });
  await page.route(`**/api/artists/${artistId}/variant-offers`, (route) =>
    route.fulfill({
      status: 409,
      json: { code: "conflict", message: "MusicBrainz no longer has the artist this one is linked to. Link it again." },
    }),
  );
  await page.goto(`/artists/${artistId}`);
  const offers = section(page, "Variants from MusicBrainz");
  await expect(offers.getByText(/no longer has the artist/)).toHaveCount(0);
  await offers.getByRole("button", { name: "Check MusicBrainz for Variants" }).click();
  await expect(offers.getByText(/no longer has the artist/)).toBeVisible();
});

test("a save from an older Artist is refused, and keeps the draft", async ({ page, isMobile }) => {
  const { artistId, name } = await makeArtist(page);
  await page.goto(`/artists/${artistId}`);
  // Discogs IDs are unique, and desktop and phone run at once.
  const discogs = 100000 + Math.floor(Math.random() * 1e8);
  await tab(page, "Sources");
  const links = await edit(page, isMobile, "Links");
  await links.getByLabel("Discogs artist").fill(String(discogs));

  // Someone else saves the Artist while this edit is open.
  const other = await page.request.put(`/api/artists/${artistId}`, {
    data: { name: { original: name, variants: [] }, sort_name: "Hoshino, Elsewhere" },
  });
  expect(other.ok(), await other.text()).toBe(true);

  await links.getByRole("button", { name: "Save" }).click();
  await expect(links).toContainText("This Artist was saved elsewhere while you were editing");
  await expect(links.getByLabel("Discogs artist")).toHaveValue(String(discogs));

  await links.getByRole("button", { name: "Reload" }).click();
  await expect(links.getByRole("button", { name: "Reload" })).toBeHidden();
  await links.getByRole("button", { name: "Save" }).click();
  await expect(links).toBeHidden();
  const saved = await (await page.request.get(`/api/artists/${artistId}`)).json();
  expect(saved.discogs_id).toBe(discogs);
  expect(saved.sort_name).toBe("Hoshino, Elsewhere");
});
