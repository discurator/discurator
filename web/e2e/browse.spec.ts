import type { Page } from "@playwright/test";

import { accentText, expect, listRows, pickFilter, showAs, showEveryColumn, sortBy, test } from "./support";

// Browse, against one of the seeded household's Collections (`crates/server/
// tests/fixtures/seed.sql`: Seed vinyl, a thousand Copies): both views, a
// filter, a search and paging, at desktop and phone width. No spec adds to
// or changes the seed's Collections, so its counts hold while other workers
// run (#291).

type Summary = {
  total: number;
  without_location: number;
  rip_states: { suspect: number; not_ripped: number };
};

const seedName = "Seed vinyl";

/** The seed Collection's id. */
async function seedCollection(page: Page): Promise<number> {
  const response = await page.request.get("/api/collections");
  expect(response.ok()).toBe(true);
  const seed = ((await response.json()) as { id: number; name: string }[]).find((c) => c.name === seedName);
  expect(seed, "Browse's smoke test needs the seed").toBeDefined();
  return seed!.id;
}

async function summary(page: Page, collection: number): Promise<Summary> {
  const response = await page.request.get(`/api/copies/summary?collection_id=${collection}`);
  expect(response.ok()).toBe(true);
  return response.json();
}

/**
 * Open Browse and wait for its first page of Copies: under CI's load the list
 * can take longer than an assertion's 5 s to answer, and an answer that
 * isn't a page should fail here, saying so (#387).
 */
async function open(page: Page, path = "/browse") {
  const listed = page.waitForResponse(
    (response) => new URL(response.url()).pathname === "/api/copies" && response.request().method() === "GET",
  );
  await page.goto(path);
  const response = await listed;
  expect(response.ok(), `GET /api/copies answered ${response.status()}`).toBe(true);
}

/** The rows of the List display style: the table on desktops, the phone rows on phones. */
function rows(page: Page, isMobile: boolean) {
  return isMobile
    ? page.getByRole("list", { name: "Copies" }).getByRole("listitem")
    : page.getByRole("table", { name: "Copies" }).locator("tbody tr");
}

/** The pager's "Copies 1–50 of 1,000", read out but not shown on phones. */
function shown(page: Page) {
  return page.getByRole("navigation", { name: "Pages" }).getByText(/^Copies [\d,]+–/);
}

/** The covers of the Covers display style. */
function tiles(page: Page) {
  return page.getByRole("list", { name: "Copies" }).getByRole("listitem");
}

function n(value: number): string {
  return value.toLocaleString("en-US");
}

// Each test has a fresh browser, so it starts from the table view, scoped
// to the seed Collection.
test.use({ scope: "all" });

let seed: number;

test.beforeEach(async ({ page }) => {
  seed = await seedCollection(page);
  await page.addInitScript(
    ([key, id]) => {
      if (localStorage.getItem(key) === null) localStorage.setItem(key, id);
    },
    ["discurator.scope", String(seed)],
  );
});

test("the table view pages through the Copies", async ({ page, isMobile }) => {
  const { total, without_location, rip_states } = await summary(page, seed);
  expect(total, "Browse's smoke test needs the seed").toBeGreaterThan(100);

  await open(page);
  await expect(page.getByRole("heading", { level: 1, name: "Copies" })).toBeVisible();
  // Beside the title, or above the toolbar on phones (#406).
  // Ripped: every Disc has a Rip, whatever its Verdict.
  const ripped = total - rip_states.not_ripped;
  const line =
    `${n(total)} Copies · ${n(ripped)} ripped (${Math.round((ripped / total) * 100)}%) · ` +
      // A count of 0 is left out (#1227).
      (rip_states.suspect ? `${n(rip_states.suspect)} Suspect · ` : "") +
      `${n(without_location)} without Location`;
  await expect(page.getByText(line, { exact: true })).toBeVisible();
  // Its links look like links.
  await expect(page.getByRole("link", { name: /without Location$/ })).toHaveCSS(
    "color",
    await accentText(page),
  );
  await expect(rows(page, isMobile)).toHaveCount(50);
  await expect(shown(page)).toHaveText(`Copies 1–50 of ${n(total)}`);

  const first = await rows(page, isMobile).first().innerText();
  await page.getByRole("button", { name: "Next page" }).click();
  await expect(page).toHaveURL(/[?&]page=2\b/);
  await expect(shown(page)).toHaveText(`Copies 51–100 of ${n(total)}`);
  await expect(rows(page, isMobile)).toHaveCount(50);
  await expect(rows(page, isMobile).first()).not.toHaveText(first);

  // The page is in the URL: a reload shows the same one.
  await page.reload();
  await expect(shown(page)).toHaveText(`Copies 51–100 of ${n(total)}`);

  await page.getByRole("button", { name: "Last page" }).click();
  await expect(shown(page)).toHaveText(new RegExp(`^Copies [\\d,]+–${n(total)} of ${n(total)}$`));
  await expect(page.getByRole("button", { name: "Next page" })).toBeDisabled();
});

/**
 * The gap between the page footer's bottom edge and the top of what follows
 * its slot in the shell: the status bar, on phones and desktops alike.
 */
async function footerGap(page: Page): Promise<number> {
  return page.getByRole("navigation", { name: "Pages" }).evaluate((pager) => {
    const footer = pager.parentElement!;
    // After the shell's footer slot: the first thing that shows.
    let next = footer.parentElement!.nextElementSibling;
    while (next && next.getBoundingClientRect().height === 0) next = next.nextElementSibling;
    return Math.abs(next!.getBoundingClientRect().top - footer.getBoundingClientRect().bottom);
  });
}

test("the page footer stays directly above the status bar", async ({ page }) => {
  // A long list, at its top and scrolled to its end (#381).
  await open(page);
  await expect(shown(page)).toHaveText(/^Copies 1–50 of/);
  expect(await footerGap(page)).toBeLessThan(1);
  await page.locator("#km-content").evaluate((el) => (el.scrollTop = el.scrollHeight));
  expect(await footerGap(page)).toBeLessThan(1);

  // A list shorter than the screen.
  await open(page, "/browse?year_min=1990&year_max=1990&genre=Jazz");
  await expect(shown(page)).toHaveText(/^Copies 1–\d+ of \d+$/);
  expect(await footerGap(page)).toBeLessThan(1);
});

test("Copies per page sits beside the pager, as on Releases and Artists", async ({ page, isMobile }) => {
  // On the right end of the footer, just before First page, not at its left
  // end (#1015). On phones the Kit's Pager is centred, and wraps onto a
  // second row when the page count is long (#1057).
  await open(page);
  await expect(shown(page)).toHaveText(/^Copies 1–50 of/);
  const pager = page.getByRole("navigation", { name: "Pages" });
  const footer = (await pager.locator("..").boundingBox())!;
  const picker = (await page.getByRole("button", { name: /^Copies per page: / }).boundingBox())!;
  const first = (await page.getByRole("button", { name: "First page" }).boundingBox())!;
  if (isMobile) {
    expect(picker.y + picker.height).toBeLessThanOrEqual(footer.y + footer.height);
    return;
  }
  expect(picker.x + picker.width).toBeLessThanOrEqual(first.x);
  expect(Math.abs(picker.y + picker.height / 2 - (first.y + first.height / 2))).toBeLessThan(4);
  expect(picker.x).toBeGreaterThan(footer.x + footer.width / 2);
});

test("search finds Copies by a Variant and by a Track title", async ({ page, isMobile }) => {
  await open(page);
  await expect(rows(page, isMobile)).toHaveCount(50);

  // 夜の空 is romanised "Yoru no Sora" in its Variant.
  await page.getByLabel("Filter Copies").fill("yoru no sora");
  await expect(page).toHaveURL(/[?&]q=yoru/);
  await expect(rows(page, isMobile).first()).toContainText("夜の空");
  // Some are found by a Track of that title, and say so.
  await expect(page.getByText(/Disc \d+ · \d+\. 夜の空/).first()).toBeVisible();

  await page.getByLabel("Filter Copies").fill("zzzz no such title");
  await expect(page.getByRole("heading", { name: "No Copies match" })).toBeVisible();
  await page.getByRole("button", { name: "Reset filters" }).click();
  await expect(page.getByLabel("Filter Copies")).toHaveValue("");
  await expect(rows(page, isMobile)).toHaveCount(50);
});

test("the filter field finds Copies by Label, Genre, Location, Collection and notes", async ({ page, isMobile, smoker }) => {
  // #1231: what the columns show, and the notes. Each value has a word of its
  // own: a stamp they shared would make the title similar to every search.
  const word = () => Array.from({ length: 10 }, () => "abcdefghijklmnopqrstuvwxyz"[Math.floor(Math.random() * 26)]).join("");
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const [title, label, genre, attic, loft, box, notes] = Array.from({ length: 7 }, word);
  const artist = await post("/api/artists", { name: { original: `Artist ${word()}`, variants: [] } });
  const release = await post("/api/releases", {
    title: { original: title, variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
    labels: [{ label: `Maré ${label}` }],
    genres: [`Fado ${genre}`],
  });
  const collection = await post("/api/collections", { name: `Attic ${attic}` });
  const room = await post("/api/locations", { name: `Loft ${loft}` });
  const inside = await post("/api/locations", { name: `Box ${box}`, parent_id: room.id });
  await post("/api/copies", {
    release_id: release.id,
    collection_id: collection.id,
    location_id: inside.id,
    notes: `Signed on the obi, ${notes}`,
  });
  await post("/api/copies", { release_id: release.id, collection_id: smoker.collection.id });

  // In every Collection: the seed's scope is only this file's default.
  await page.addInitScript(() => localStorage.setItem("discurator.scope", "all"));
  await open(page);
  const field = page.getByPlaceholder("Filter titles, Artists, Labels, catalogue numbers…");
  const finds = async (words: string, copies: number) => {
    await field.fill(words);
    await expect(page).toHaveURL((url) => url.searchParams.get("q") === words);
    await expect(rows(page, isMobile)).toHaveCount(copies);
    await expect(rows(page, isMobile).first()).toContainText(title);
  };
  // The Release's Label and Genre find both of its Copies, accents or not.
  await finds(`mare ${label}`, 2);
  await finds(`fado ${genre}`, 2);
  // What one Copy has finds that Copy alone, a Location above its own too.
  await finds(`attic ${attic}`, 1);
  await finds(`box ${box}`, 1);
  await finds(`loft ${loft}`, 1);
  await finds(`obi, ${notes}`, 1);

  // Releases are found by what they have themselves.
  await page.goto("/releases");
  await field.fill(`mare ${label}`);
  await expect(listRows(page, isMobile, "Releases")).toHaveCount(1);
  await expect(listRows(page, isMobile, "Releases").first()).toContainText(title);
  await field.fill(notes);
  await expect(page.getByRole("heading", { name: "No Releases match" })).toBeVisible();
});

test("Copies sort by Collection, Sleeve, Kind and Rip, with what has no value last", async ({ page, isMobile }) => {
  // #1232: one Copy with no sleeve grade and no rip state (Digital), and two graded ones.
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const artist = await post("/api/artists", { name: { original: `Column Artist ${stamp}`, variants: [] } });
  const add = async (title: string, collection: string, copy: Record<string, unknown>) => {
    const release = await post("/api/releases", {
      title: { original: `${title} ${stamp}`, variants: [] },
      artist_credit: { entries: [{ artist_id: artist.id }] },
    });
    const { id } = await post("/api/collections", { name: `${collection} ${stamp}` });
    await post("/api/copies", { release_id: release.id, collection_id: id, ...copy });
  };
  await add("Mint", "Beta", { sleeve_condition: "NM" });
  await add("Worn", "Gamma", { sleeve_condition: "G" });
  await add("Files", "Alpha", { kind: "digital" });

  await showEveryColumn(page, "copies");
  await page.addInitScript(() => localStorage.setItem("discurator.scope", "all"));
  await open(page, `/browse?q=${stamp}`);
  const list = rows(page, isMobile);
  await expect(list).toHaveCount(3);
  const sorted = async (header: string, option: string, titles: string[]) => {
    await sortBy(page, isMobile, header, option);
    await expect(list).toContainText(titles.map((title) => `${title} ${stamp}`));
  };
  await sorted("Collection", "Collection, A–Z", ["Files", "Mint", "Worn"]);
  await expect(page).toHaveURL(/[?&]sort=collection\b/);
  await sorted("Collection", "Collection, Z–A", ["Worn", "Mint", "Files"]);
  await sorted("Sleeve", "Sleeve Condition, best first", ["Mint", "Worn", "Files"]);
  await sorted("Sleeve", "Sleeve Condition, worst first", ["Worn", "Mint", "Files"]);
  await sorted("Kind", "Kind, Digital first", ["Files", "Mint", "Worn"]);
  await sorted("Kind", "Kind, Physical first", ["Mint", "Worn", "Files"]);
  // Neither is ripped, so they go by title; a Digital Copy has no rip state.
  await sorted("Rip", "Rip, worst first", ["Mint", "Worn", "Files"]);
  await sorted("Rip", "Rip, best first", ["Mint", "Worn", "Files"]);

  // The sort is in the URL: a reload keeps it.
  await page.reload();
  await expect(page).toHaveURL(/[?&]sort=rip_state\b.*[?&]order=desc\b/);
  await expect(list).toContainText([`Mint ${stamp}`, `Worn ${stamp}`, `Files ${stamp}`]);
});

test("a filter narrows the Copies, and its link shares it", async ({ page, isMobile }) => {
  const { without_location } = await summary(page, seed);
  await open(page);
  await expect(rows(page, isMobile)).toHaveCount(50);

  await pickFilter(page, "Without Location");
  await expect(page.getByRole("button", { name: "Remove Location: Without Location" })).toBeVisible();
  await expect(page.getByRole("button", { name: /^Filters\s*1 set$/ })).toBeVisible();
  await expect(page).toHaveURL(/[?&]unplaced=true\b/);
  await expect(shown(page)).toHaveText(`Copies 1–50 of ${n(without_location)}`);

  // The same link, opened afresh, shows the same Copies.
  const url = page.url();
  await open(page);
  await open(page, url);
  await expect(shown(page)).toHaveText(`Copies 1–50 of ${n(without_location)}`);
});

test("the Holdings column and filter follow the libraries", async ({ page, isMobile }) => {
  test.skip(isMobile, "the phone list has no Holdings column");
  // However many Holdings the database has: the seed has none, a
  // database a library was used with has some.
  const response = await page.request.get(`/api/copies?has_holdings=false&limit=1&collection_id=${seed}`);
  expect(response.ok()).toBe(true);
  const without = ((await response.json()) as { total: number }).total;
  expect(without, "Browse's smoke test needs the seed").toBeGreaterThan(50);

  await open(page);
  await expect(rows(page, isMobile)).toHaveCount(50);
  await expect(page.getByRole("columnheader", { name: "Holdings" })).toBeVisible();

  await pickFilter(page, "No Holdings");
  await expect(page).toHaveURL(/[?&]holdings=false\b/);
  await expect(shown(page)).toHaveText(`Copies 1–50 of ${n(without)}`);
  // None of them is held anywhere.
  const table = page.getByRole("table", { name: "Copies" });
  const headers = (await table.locator("thead th").allTextContents()).map((h) => h.trim());
  const column = headers.indexOf("Holdings");
  expect(column, headers.join(" | ")).toBeGreaterThan(-1);
  // A muted "—", read as "None".
  await expect(table.locator(`tbody tr td:nth-child(${column + 1})`).first()).toHaveText(/^—/);
});

test("the cover view pages like the table, and is remembered", async ({ page, isMobile }) => {
  const { total } = await summary(page, seed);
  await open(page);
  await expect(rows(page, isMobile)).toHaveCount(50);

  await showAs(page, isMobile, "Covers");
  await expect(page).toHaveURL(/[?&]view=covers\b/);
  await expect(tiles(page)).toHaveCount(48);
  await expect(shown(page)).toHaveText(`Copies 1–48 of ${n(total)}`);
  await expect(page.getByRole("button", { name: "Show more" })).toHaveCount(0);

  const first = await tiles(page).first().innerText();
  await page.getByRole("button", { name: "Next page" }).click();
  await expect(page).toHaveURL(/[?&]page=2\b/);
  await expect(shown(page)).toHaveText(`Copies 49–96 of ${n(total)}`);
  await expect(tiles(page)).toHaveCount(48);
  await expect(tiles(page).first()).not.toHaveText(first);

  // The page is in the URL: a reload shows the same one.
  await page.reload();
  await expect(shown(page)).toHaveText(`Copies 49–96 of ${n(total)}`);

  await page.getByRole("button", { name: "Last page" }).click();
  await expect(shown(page)).toHaveText(new RegExp(`^Copies [\\d,]+–${n(total)} of ${n(total)}$`));
  await expect(page.getByRole("button", { name: "Next page" })).toBeDisabled();

  if (!isMobile) {
    // The cover size steps down to the smallest and back.
    const smaller = page.getByRole("button", { name: "Smaller covers" });
    while (await smaller.isEnabled()) await smaller.click();
    await expect(page.getByRole("button", { name: "Bigger covers" })).toBeEnabled();
  }

  // Browse without a view in its URL opens the one picked last.
  await open(page);
  await expect(tiles(page)).toHaveCount(48);
});

test("the Copies sort by artist", async ({ page, isMobile }) => {
  const response = await page.request.get(`/api/copies?collection_id=${seed}&sort=artist&limit=1`);
  expect(response.ok()).toBe(true);
  const first = ((await response.json()) as { copies: { release: { artist_credit: { display: string } } }[] }).copies[0];
  await open(page);
  await expect(rows(page, isMobile)).toHaveCount(50);

  const header = page.getByRole("columnheader", { name: "Title · Artist" });
  if (isMobile) await page.getByRole("button", { name: /^Sort: / }).click();
  else await header.getByRole("button").click();
  await page.getByRole("menuitemradio", { name: "Artist, A–Z", exact: true }).click();
  await expect(page).toHaveURL(/[?&]sort=artist\b/);
  await expect(rows(page, isMobile).first()).toContainText(first.release.artist_credit.display);
  if (!isMobile) {
    // The sorted header says so to assistive technology.
    await expect(header).toHaveAttribute("aria-sort", "ascending");
    await expect(page.getByRole("columnheader", { name: "Year" })).toHaveAttribute("aria-sort", "none");
  }

  // The cover view sorts the same way, from its sort menu.
  await showAs(page, isMobile, "Covers");
  await expect(page.getByRole("button", { name: "Sort: Artist, A–Z" })).toBeVisible();
  await expect(tiles(page).first()).toContainText(first.release.artist_credit.display);
});

test("the Collection's settings export it as CSV and JSON", async ({ page, isMobile }) => {
  // Export left the Copies toolbar for the Collection's page (#1057).
  await open(page);
  await expect(page.getByRole("button", { name: "Export" })).toHaveCount(0);
  await page.goto(`/collections/${seed}`);
  // In the header, or in its More menu on phones.
  await page.getByRole("button", { name: isMobile ? "Collection actions" : "Export" }).click();
  await expect(page.getByText(`Export ${seedName}`)).toBeVisible();
  const csv = page.getByRole("menuitem", { name: /CSV/ });
  await expect(csv).toHaveAttribute("href", `/api/export/csv?collection_id=${seed}`);
  await expect(page.getByRole("menuitem", { name: /JSON/ })).toHaveAttribute(
    "href",
    `/api/export/json?collection_id=${seed}`,
  );

  const [download] = await Promise.all([page.waitForEvent("download"), csv.click()]);
  expect(download.suggestedFilename()).toMatch(/^discurator-\d{4}-\d{2}-\d{2}\.csv$/);
  const stream = await download.createReadStream();
  let text = "";
  for await (const chunk of stream) {
    text += chunk.toString();
    if (text.includes("\n")) break;
  }
  stream.destroy();
  expect(text.split("\r\n")[0]).toMatch(/^release_id,title,title_display,/);
});
