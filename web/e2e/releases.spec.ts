import type { Page } from "@playwright/test";

import {
  accentText,
  expect,
  listRows,
  pickFilter,
  showAs,
  showEveryColumn,
  shownRows,
  type Smoker,
  sortBy,
  test,
} from "./support";

// Browse › Releases (#263): the sidebar's Browse sub-items, the Release list
// in the worker's Collection (the scope its pages open with), its summary
// line and the filters its counts apply, the table, phone list and cover
// views, and a row opening its Release.

type Summary = { releases: number; copies: number; without_musicbrainz: number; without_ripped_copy: number };

async function makeRelease(page: Page, smoker: Smoker): Promise<{ id: number; title: string }> {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const artist = await post("/api/artists", { name: { original: `Releases Artist ${stamp}`, variants: [] } });
  const title = `Harbour Lists ${stamp}`;
  const release = await post("/api/releases", {
    title: { original: title, variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
    date: "2016",
    country: "PT",
    label: "Maré Discos",
    catalogue_number: `MD-${stamp.slice(-4)}`,
    media: [{ position: 1, tracks: [{ position: 1, title: { original: "Maré", variants: [] } }] }],
  });
  await post("/api/copies", { release_id: release.id, collection_id: smoker.collection.id });
  return { id: release.id, title };
}

async function summaryOf(page: Page, smoker: Smoker): Promise<Summary> {
  const response = await page.request.get(`/api/releases/summary?collection_id=${smoker.collection.id}`);
  expect(response.ok()).toBe(true);
  return response.json();
}

function n(value: number): string {
  return value.toLocaleString("en-US");
}

test("a count of 0 is left out of the summary line", async ({ page }) => {
  await page.route("**/api/releases/summary*", (route) =>
    route.fulfill({ json: { releases: 2, copies: 3, without_musicbrainz: 0, without_ripped_copy: 0, suggested_links: 0 } }),
  );
  await page.goto("/releases");
  await expect(page.getByText("2 Releases · 3 Copies", { exact: true })).toBeVisible();
});

test("the Release list follows the scope, and its counts filter it", async ({ page, isMobile, smoker }) => {
  const made = await makeRelease(page, smoker);
  const summary = await summaryOf(page, smoker);

  await page.goto("/releases");
  await expect(page.getByRole("heading", { level: 1, name: "Releases" })).toBeVisible();
  // Beside the title, or above the toolbar on phones (#406).
  const line =
    `${n(summary.releases)} ${summary.releases === 1 ? "Release" : "Releases"} · ` +
      `${n(summary.copies)} ${summary.copies === 1 ? "Copy" : "Copies"} · ` +
      `${n(summary.without_musicbrainz)} not linked to MusicBrainz · ` +
      `${n(summary.without_ripped_copy)} without a Copy ripped`;
  await expect(page.getByText(line, { exact: true })).toBeVisible();
  // Phones' pager says only which page.
  if (!isMobile) await expect(shownRows(page)).toHaveText(new RegExp(`of ${n(summary.releases)}$`));

  // Its row: one Copy here, not ripped, linked to neither source.
  await page.getByLabel("Filter Releases").fill(made.title);
  const row = listRows(page, isMobile, "Releases").filter({ hasText: made.title });
  await expect(row).toContainText(made.title);
  if (!isMobile) {
    await expect(row).toContainText("2016");
    await expect(row).toContainText("Not ripped");
    await expect(row).toContainText("MB, Not linked to MusicBrainz");
  } else {
    await expect(row).toContainText("1 Copy");
  }
  await page.getByLabel("Filter Releases").fill("");
  await expect(page).not.toHaveURL(/[?&]q=/);

  // "Without a Copy ripped" applies its filter, and agrees with its count.
  const withoutRipped = page.getByRole("link", { name: /without a Copy ripped$/ });
  await expect(withoutRipped).toHaveCSS("color", await accentText(page));
  await withoutRipped.click();
  await expect(page).toHaveURL(/[?&]ripped=false\b/);
  await expect(page.getByRole("button", { name: "Remove Rip state: Without a Copy ripped" })).toBeVisible();
  if (!isMobile) await expect(shownRows(page)).toHaveText(new RegExp(`of ${n(summary.without_ripped_copy)}$`));

  // The cover view, remembered.
  await showAs(page, isMobile, "Covers");
  await expect(page.getByRole("list", { name: "Releases" }).getByRole("listitem").first()).toBeVisible();
  // The User's, on the server (#384), once the save lands.
  await expect
    .poll(async () => (await (await page.request.get("/api/me")).json()).preferences.list_views.releases?.view)
    .toBe("covers");
  await page.goto("/releases");
  await expect(page).toHaveURL(/[?&]view=covers\b/);
  // What the marks mean, under the covers, and the desktop's switch that hides them.
  await expect(page.getByText("No mark: not ripped")).toBeVisible();
  if (!isMobile) {
    await page.getByRole("button", { name: "Status" }).click();
    await expect(page.getByText("No mark: not ripped")).toHaveCount(0);
  }
  // A whole tile opens its Release.
  await page.getByRole("list", { name: "Releases" }).getByRole("listitem").first().getByRole("link").first().click();
  await expect(page).toHaveURL(/\/releases\/\d+$/);
  await page.goBack();
  await showAs(page, isMobile, "Table");

  // A title opens its Release.
  await page.getByLabel("Filter Releases").fill(made.title);
  await listRows(page, isMobile, "Releases").filter({ hasText: made.title }).getByRole("link").first().click();
  await expect(page).toHaveURL(new RegExp(`/releases/${made.id}$`));
});

test("Releases filter, and sort by artist and title", async ({ page, isMobile, smoker }) => {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  // Titles and their Artists in opposite orders.
  for (const [title, name] of [
    [`Sortable Alpha ${stamp}`, `Zebra ${stamp}`],
    [`Sortable Zulu ${stamp}`, `Aardvark ${stamp}`],
  ]) {
    const artist = await post("/api/artists", { name: { original: name, variants: [] } });
    const release = await post("/api/releases", {
      title: { original: title, variants: [] },
      artist_credit: { entries: [{ artist_id: artist.id }] },
      genre: `Genre ${stamp}`,
    });
    await post("/api/copies", { release_id: release.id, collection_id: smoker.collection.id });
  }
  const rows = listRows(page, isMobile, "Releases");
  const pick = (option: string) => sortBy(page, isMobile, "Title · Artist", option);

  await page.goto(`/releases?q=${stamp}`);
  await expect(rows).toHaveCount(2);
  await pick("Artist, A–Z");
  await expect(page).toHaveURL(/[?&]sort=artist\b/);
  await expect(rows.first()).toContainText(`Sortable Zulu ${stamp}`);
  await pick("Title, A–Z");
  await expect(page).toHaveURL(/[?&]sort=title\b/);
  await expect(rows.first()).toContainText(`Sortable Alpha ${stamp}`);

  // The Genre filter offers the summary's genres, and narrows the list.
  await page.goto("/releases");
  await pickFilter(page, `Genre ${stamp}`);
  await expect(page).toHaveURL(/[?&]genre=/);
  await expect(rows).toHaveCount(2);
});

test("Releases show and sort by Labels, Genres, Packaging, status and Original date, and filter by them", async ({
  page,
  isMobile,
  smoker,
}) => {
  // #878: the new columns, sorts and filters.
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const artist = await post("/api/artists", { name: { original: `Metadata Artist ${stamp}`, variants: [] } });
  const make = async (title: string, fields: Record<string, unknown>) => {
    const release = await post("/api/releases", {
      title: { original: `${title} ${stamp}`, variants: [] },
      artist_credit: { entries: [{ artist_id: artist.id }] },
      ...fields,
    });
    await post("/api/copies", { release_id: release.id, collection_id: smoker.collection.id });
    return release.id;
  };
  await make("Paper Lanterns", {
    labels: [
      { label: "Kiln Audio", catalogue_number: "KLN-1450" },
      { label: "Other Label", catalogue_number: "OT-2" },
    ],
    genres: ["City Pop", "Funk"],
    packaging: "digipak",
    comes_with: ["obi"],
    status: "official",
    original_date: "1984",
  });
  await make("Midnight Ferry", { status: "promotion", original_date: "1990-05" });

  // Packaging, Release status and Original date are hidden until the User picks (#1140).
  await showEveryColumn(page, "releases");
  await page.goto(`/releases?q=${stamp}`);
  const rows = listRows(page, isMobile, "Releases");
  await expect(rows).toHaveCount(2);
  if (!isMobile) {
    const row = rows.filter({ hasText: `Paper Lanterns ${stamp}` });
    for (const text of ["Kiln Audio KLN-1450", "+1 more", "City Pop", "Digipak", "obi", "Official", "1984"]) {
      await expect(row).toContainText(text);
    }
    await expect(rows.filter({ hasText: `Midnight Ferry ${stamp}` })).toContainText("Promotion");
  }

  // By Original date, newest first.
  await sortBy(page, isMobile, "Original date", "Original date, newest first");
  await expect(page).toHaveURL(/[?&]sort=original_date\b/);
  await expect(rows.first()).toContainText(`Midnight Ferry ${stamp}`);

  // A Packaging filter, with its chip, then Comes with.
  await pickFilter(page, /^Digipak/);
  // Lists go in the URL as JSON, as every facet's do.
  await expect(page).toHaveURL(/[?&]packaging=%5B%22digipak%22%5D/);
  await expect(page.getByRole("button", { name: "Remove Packaging: Digipak" })).toBeVisible();
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toContainText(`Paper Lanterns ${stamp}`);
  const json = (values: string[]) => encodeURIComponent(JSON.stringify(values));
  await page.goto(`/releases?q=${stamp}&comes_with=${json(["nothing"])}`);
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toContainText(`Midnight Ferry ${stamp}`);
  await page.goto(`/releases?q=${stamp}&status=${json(["official", "not_set"])}`);
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toContainText(`Paper Lanterns ${stamp}`);
});

test("Releases sort by Country, Release status, Copies and Rip, with what has no value last", async ({ page, isMobile, smoker }) => {
  // #1232.
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const artist = await post("/api/artists", { name: { original: `Column Artist ${stamp}`, variants: [] } });
  const make = async (title: string, fields: Record<string, unknown>, copies: Record<string, unknown>[]) => {
    const release = await post("/api/releases", {
      title: { original: `${title} ${stamp}`, variants: [] },
      artist_credit: { entries: [{ artist_id: artist.id }] },
      ...fields,
    });
    for (const copy of copies) await post("/api/copies", { release_id: release.id, collection_id: smoker.collection.id, ...copy });
  };
  await make("Bare", {}, [{ kind: "digital" }]);
  await make("Finnish", { country: "FI", status: "promotion" }, [{}, {}, {}]);
  await make("Japanese", { country: "JP", status: "official" }, [{}, {}]);

  await showEveryColumn(page, "releases");
  await page.goto(`/releases?q=${stamp}`);
  const rows = listRows(page, isMobile, "Releases");
  await expect(rows).toHaveCount(3);
  const sorted = async (header: string, option: string, titles: string[]) => {
    await sortBy(page, isMobile, header, option);
    await expect(rows).toContainText(titles.map((title) => `${title} ${stamp}`));
  };
  await sorted("Country", "Country, A–Z", ["Finnish", "Japanese", "Bare"]);
  await expect(page).toHaveURL(/[?&]sort=country\b/);
  await sorted("Country", "Country, Z–A", ["Japanese", "Finnish", "Bare"]);
  await sorted("Release status", "Release status, A–Z", ["Japanese", "Finnish", "Bare"]);
  await sorted("Release status", "Release status, Z–A", ["Finnish", "Japanese", "Bare"]);
  await sorted("Copies", "Copies, most first", ["Finnish", "Japanese", "Bare"]);
  await sorted("Copies", "Copies, fewest first", ["Bare", "Japanese", "Finnish"]);
  // None is ripped, so they go by title; a Digital Copy alone has no rip state.
  await sorted("Rip", "Rip, best first", ["Finnish", "Japanese", "Bare"]);
  await sorted("Rip", "Rip, worst first", ["Finnish", "Japanese", "Bare"]);
});

test("a search shows what matched when it was a Track, in the table, phone rows and covers", async ({ page, isMobile, smoker }) => {
  // #1053: as Copies show it, under the title and the credit.
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const artist = await post("/api/artists", { name: { original: `Matched Artist ${stamp}`, variants: [] } });
  const title = `Lighthouse ${stamp}`;
  const track = `Tidewater ${stamp}`;
  const release = await post("/api/releases", {
    title: { original: title, variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
    media: [
      {
        position: 1,
        tracks: [
          { position: 1, number: "1", title: { original: "Opening", variants: [] } },
          { position: 2, number: "2", title: { original: track, variants: [] } },
        ],
      },
    ],
  });
  await post("/api/copies", { release_id: release.id, collection_id: smoker.collection.id });
  const matched = `Disc 1 · 2. ${track}`;

  await page.goto(`/releases?view=table&q=${encodeURIComponent(track)}`);
  const row = listRows(page, isMobile, "Releases").filter({ hasText: title });
  await expect(row).toContainText(matched);
  await expect(row).toContainText(`Matched Artist ${stamp}`);

  // A search by the Release's own title has nothing more to say.
  await page.getByLabel("Filter Releases").fill(title);
  await expect(page).toHaveURL(/[?&]q=Lighthouse/);
  await expect(row).toBeVisible();
  await expect(row).not.toContainText(matched);

  await page.goto(`/releases?view=covers&q=${encodeURIComponent(track)}`);
  const tile = page.getByRole("list", { name: "Releases" }).getByRole("listitem").filter({ hasText: title });
  await expect(tile).toContainText(matched);
});

test("the nav is one level: each list is an item of its own, active on its pages", async ({ page, isMobile }) => {
  const side = async () => {
    if (isMobile) {
      await page.getByRole("button", { name: "Open menu" }).click();
      return page.getByRole("dialog");
    }
    return page.getByRole("complementary", { name: "Sidebar" });
  };
  await page.goto("/locations");
  let nav = await side();
  // Every list shows, under its group's heading, and nothing expands (#528).
  for (const heading of ["Browse", "Add", "Manage"]) await expect(nav.getByText(heading, { exact: true })).toBeVisible();
  for (const label of ["Copies", "Releases", "Artists"]) await expect(nav.getByRole("link", { name: label, exact: true })).toBeVisible();
  await expect(nav.getByRole("navigation", { name: "Main" }).locator("[aria-expanded]")).toHaveCount(0);

  await nav.getByRole("link", { name: "Releases", exact: true }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Releases" })).toBeVisible();
  nav = await side();
  await expect(nav.getByRole("link", { name: "Releases", exact: true })).toHaveAttribute("aria-current", "page");
  await expect(nav.getByRole("link", { name: "Copies", exact: true })).not.toHaveAttribute("aria-current", "page");
});
