import type { Page } from "@playwright/test";

import { expect, pickFilter, showAs, signIn, test, waitFor } from "./support";

// How a User likes each list (#364, #384): items per page, the table's hidden
// columns, the sort, the view and the filters, kept in their preferences on
// the server, so a reload (or another device) keeps them; and a URL
// overriding them without saving over them.

// Every Collection, for the seed's thousands of Copies.
test.use({ scope: "all" });

function rows(page: Page, isMobile: boolean) {
  return isMobile
    ? page.getByRole("list", { name: "Copies" }).getByRole("listitem")
    : page.getByRole("table", { name: "Copies" }).locator("tbody tr");
}

/** The lists' filter chips are the Kit's (#1057): "Remove Location: Without Location", then Reset filters. */
const filterChip = (page: Page) => page.getByRole("button", { name: /^Remove [^:]+: / });
const resetFilters = (page: Page) => page.getByRole("button", { name: "Reset filters" });

test("the page size and hidden columns are the User's, and survive a reload", async ({ page, isMobile, smoker }) => {
  // A User of its own, so the worker's other tests see the lists as they come.
  const name = `${smoker.name} views ${Date.now()}`;
  await signIn(page, name);

  await page.goto("/browse");
  await expect(rows(page, isMobile)).toHaveCount(50);
  await page.getByRole("button", { name: "Copies per page: 50" }).click();
  await page.getByRole("menuitemradio", { name: "25", exact: true }).click();
  await expect(rows(page, isMobile)).toHaveCount(25);
  await expect(page.getByRole("navigation", { name: "Pages" })).toContainText(/Copies 1–25 of /);

  const header = (name: string) => page.getByRole("columnheader", { name, exact: true });
  if (!isMobile) {
    // Until the User picks, Copies hides Photos and Sleeve (#1140).
    await expect(header("Sleeve")).toHaveCount(0);
    await expect(header("Photos")).toHaveCount(0);
    await page.getByRole("button", { name: "Columns", exact: true }).click();
    await expect(page.getByRole("menuitemcheckbox", { name: /Title · Artist/ })).toBeDisabled();
    await page.getByRole("menuitemcheckbox", { name: "Sleeve" }).click();
    await page.keyboard.press("Escape");
    await expect(header("Sleeve")).toBeVisible();
  }

  // Both are kept on the server, for this User.
  await expect
    .poll(async () => (await (await page.request.get("/api/me")).json()).preferences.list_views.copies)
    .toEqual(isMobile ? { page_size: 25 } : { page_size: 25, hidden_columns: ["photos"] });
  await page.reload();
  await expect(rows(page, isMobile)).toHaveCount(25);
  if (!isMobile) {
    await expect(header("Sleeve")).toBeVisible();
    await expect(header("Photos")).toHaveCount(0);

    // Every column showing is kept too, not taken for the list's own.
    await page.getByRole("button", { name: "Columns", exact: true }).click();
    await page.getByRole("menuitemcheckbox", { name: "Photos" }).click();
    await page.keyboard.press("Escape");
    await expect
      .poll(async () => (await (await page.request.get("/api/me")).json()).preferences.list_views.copies)
      .toEqual({ page_size: 25, hidden_columns: [] });
    await page.reload();
    await expect(rows(page, isMobile)).toHaveCount(25);
    await expect(header("Photos")).toBeVisible();
    await expect(header("Sleeve")).toBeVisible();
  }

  // A link's page size wins over the User's, without changing it.
  await page.goto("/browse?size=100");
  await expect(rows(page, isMobile)).toHaveCount(100);
  await expect(page.getByRole("button", { name: "Copies per page: 100" })).toBeVisible();
  await page.goto("/browse");
  await expect(rows(page, isMobile)).toHaveCount(25);

  // Other lists keep their own.
  await page.goto("/releases");
  await expect(page.getByRole("navigation", { name: "Pages" })).toContainText(/Releases 1–50 of /);
});

/** The User's saved view of Copies, from the server. */
async function savedCopies(page: Page) {
  return (await (await page.request.get("/api/me")).json()).preferences.list_views.copies;
}

/** Copies without a Location, through the toolbar. */
async function filterUnplaced(page: Page) {
  await pickFilter(page, "Without Location");
  await expect(page).toHaveURL(/[?&]unplaced=true\b/);
}

/** Pick a sort of Copies: the Title · Artist header's menu on desktops, the sort menu on phones. */
async function sortCopies(page: Page, isMobile: boolean, sort: string) {
  if (isMobile) await page.getByRole("button", { name: /^Sort: / }).click();
  else await page.getByRole("columnheader", { name: "Title · Artist" }).getByRole("button").click();
  await page.getByRole("menuitemradio", { name: sort, exact: true }).click();
}

async function sortByArtist(page: Page, isMobile: boolean) {
  await sortCopies(page, isMobile, "Artist, A–Z");
  await expect(page).toHaveURL(/[?&]sort=artist\b/);
}

test("the sort, filters and columns are the User's, on another device too", async ({ page, browser, isMobile, smoker }) => {
  const name = `${smoker.name} remembers ${Date.now()}`;
  await signIn(page, name);
  await page.goto("/browse");
  await expect(rows(page, isMobile)).toHaveCount(50);

  await filterUnplaced(page);
  await sortByArtist(page, isMobile);
  if (!isMobile) {
    // Shown: Copies hides it until the User picks (#1140).
    await page.getByRole("button", { name: "Columns", exact: true }).click();
    await page.getByRole("menuitemcheckbox", { name: "Sleeve" }).click();
    await page.keyboard.press("Escape");
  }
  // The search isn't remembered (#384).
  await page.getByRole("searchbox", { name: "Filter Copies" }).fill("blue");
  await expect(page).toHaveURL(/[?&]q=blue\b/);
  await expect
    .poll(() => savedCopies(page))
    .toEqual({
      sort: "artist",
      order: "asc",
      filters: { version: 1, values: { unplaced: true } },
      ...(isMobile ? {} : { hidden_columns: ["photos"] }),
    });

  // Opening Copies afresh puts them back in the URL.
  await page.goto("/browse");
  await expect(page).toHaveURL(/[?&]unplaced=true\b/);
  await expect(page).toHaveURL(/[?&]sort=artist\b/);
  await expect(page).not.toHaveURL(/[?&]q=/);

  // So does another browser, signed in afresh.
  const project = test.info().project.use;
  const other = await browser.newContext({
    baseURL: project.baseURL,
    viewport: project.viewport,
    isMobile: project.isMobile,
    hasTouch: project.hasTouch,
  });
  const elsewhere = await other.newPage();
  await signIn(elsewhere, name);
  await elsewhere.goto("/browse");
  await expect(elsewhere).toHaveURL(/[?&]unplaced=true\b/);
  await expect(elsewhere).toHaveURL(/[?&]sort=artist\b/);
  if (!isMobile) {
    await expect(elsewhere.getByRole("columnheader", { name: "Title · Artist" })).toBeVisible();
    await expect(elsewhere.getByRole("columnheader", { name: "Sleeve" })).toBeVisible();
    await expect(elsewhere.getByRole("columnheader", { name: "Photos" })).toHaveCount(0);
  }
  await other.close();
});

test("a shared link shows what it says and saves nothing until the User changes it", async ({ page, isMobile, smoker }) => {
  const name = `${smoker.name} link ${Date.now()}`;
  await signIn(page, name);
  const saved = { sort: "artist", order: "desc", filters: { version: 1, values: { unplaced: true } } };
  const set = await page.request.patch("/api/me/preferences", { data: { list_views: { copies: saved } } });
  expect(set.ok()).toBe(true);

  // A link with a filter of its own shows only that, and the saved view stays.
  await page.goto(`/browse?genre=${encodeURIComponent(JSON.stringify(["Rock"]))}`);
  await expect(page).toHaveURL(/\/browse\?genre=[^&]*Rock[^&]*$/);
  await expect(rows(page, isMobile).first()).toBeVisible();
  expect(await savedCopies(page)).toEqual(saved);

  // Changing it saves what the User now sees, the link's filter included.
  await showAs(page, isMobile, "Covers");
  await expect(page).toHaveURL(/[?&]view=covers\b/);
  await expect
    .poll(() => savedCopies(page))
    .toEqual({ view: "covers", filters: { version: 1, values: { genre: ["Rock"] } } });

  // Reset clears the filters, keeps the view, and saves that.
  await page.goto("/browse");
  await expect(page).toHaveURL(/[?&]genre=[^&]*Rock/);
  await resetFilters(page).click();
  await expect(page).not.toHaveURL(/genre=/);
  await expect.poll(() => savedCopies(page)).toEqual({ view: "covers" });
});

// #433: clearing the last filter left a URL with no parameters, which the
// route took for opening the list, so it put the saved filter straight back.

/** A list in the sidebar, from a page under it. */
async function openFromNav(page: Page, isMobile: boolean, label: string) {
  if (isMobile) await page.getByRole("button", { name: "Open menu" }).click();
  const side = isMobile ? page.getByRole("dialog") : page.getByRole("navigation", { name: "Main" });
  await side.getByRole("link", { name: label, exact: true }).click();
}

/** The filters the User has saved for `list`, or none. */
async function savedFilters(page: Page, list: string) {
  return (await (await page.request.get("/api/me")).json()).preferences.list_views[list]?.filters?.values ?? null;
}

/** Wait until the cleared view is saved, and reload: still cleared. */
async function reloaded(page: Page, list: string, url: RegExp) {
  await expect.poll(() => savedFilters(page, list)).toBeNull();
  await page.reload();
  await expect(page).toHaveURL(url);
}

// Each way of clearing is a test of its own, as are the sort and the nav:
// together they made one test of a dozen loads of the seed's Copies, which
// a busy CI runner took over 30 seconds to get through (#453).
const clearings: [string, (page: Page) => Promise<void>][] = [
  ["the chip's ×", (page) => filterChip(page).click()],
  ["Reset filters", (page) => resetFilters(page).click()],
  ["unticking it under Filters", (page) => pickFilter(page, "Without Location")],
];

for (const [how, clear] of clearings) {
  test(`a filter on Copies cleared with ${how} stays cleared`, async ({ page, smoker }) => {
    await signIn(page, `${smoker.name} clears ${Date.now()}`);
    await page.goto("/browse");
    await filterUnplaced(page);
    await expect.poll(() => savedFilters(page, "copies")).toEqual({ unplaced: true });
    await clear(page);
    await expect(page).toHaveURL(/\/browse$/);
    await reloaded(page, "copies", /\/browse$/);
  });
}

test("Copies back on the default sort stay on it", async ({ page, isMobile, smoker }) => {
  await signIn(page, `${smoker.name} sorts ${Date.now()}`);
  await page.goto("/browse");
  await sortByArtist(page, isMobile);
  await expect.poll(async () => (await savedCopies(page))?.sort).toBe("artist");
  await sortCopies(page, isMobile, "Title, A–Z");
  await expect(page).not.toHaveURL(/sort=artist/);
  await expect.poll(async () => (await savedCopies(page))?.sort ?? "title").toBe("title");
  await page.reload();
  await expect(page).not.toHaveURL(/sort=artist/);
});

test("opening Copies from the nav brings back a filter the User left", async ({ page, isMobile, smoker }) => {
  await signIn(page, `${smoker.name} nav ${Date.now()}`);
  await page.goto("/browse");
  await filterUnplaced(page);
  await expect.poll(() => savedFilters(page, "copies")).toEqual({ unplaced: true });
  await page.goto("/releases");
  await openFromNav(page, isMobile, "Copies");
  await expect(page).toHaveURL(/[?&]unplaced=true\b/);
});

const artistClearings: [string, (page: Page) => Promise<void>][] = [
  ["the chip's ×", (page) => filterChip(page).click()],
  ["Reset filters", (page) => resetFilters(page).click()],
  ["unticking it under Filters", (page) => pickFilter(page, "Not linked", "MusicBrainz")],
];

for (const [how, clear] of artistClearings) {
  test(`a filter on Artists from the summary line cleared with ${how} stays cleared`, async ({ page, smoker }) => {
    await signIn(page, `${smoker.name} artists ${Date.now()}`);
    await page.goto("/artists");
    await page.getByRole("link", { name: /not linked to MusicBrainz/ }).click();
    await expect(page).toHaveURL(/[?&]musicbrainz=false\b/);
    await expect.poll(() => savedFilters(page, "artists")).toEqual({ musicbrainz: false });
    await clear(page);
    await expect(page).toHaveURL(/\/artists$/);
    await reloaded(page, "artists", /\/artists$/);
  });
}

test("opening Artists from the nav brings back a filter the User left", async ({ page, isMobile, smoker }) => {
  await signIn(page, `${smoker.name} artists nav ${Date.now()}`);
  await page.goto("/artists");
  await page.getByRole("link", { name: /not linked to MusicBrainz/ }).click();
  await expect(page).toHaveURL(/[?&]musicbrainz=false\b/);
  await expect.poll(() => savedFilters(page, "artists")).toEqual({ musicbrainz: false });
  await page.goto("/releases");
  await openFromNav(page, isMobile, "Artists");
  await expect(page).toHaveURL(/[?&]musicbrainz=false\b/);
});

// #445: a save still under way when the page reloads. The reloaded page's
// `me` holds the filter (saved) but not yet its clearing (slow), and the
// restore put the filter back.
test("a cleared filter survives a reload while its save is slow", async ({ page, context, smoker }) => {
  await signIn(page, `${smoker.name} slow ${Date.now()}`);
  // The server takes its time over the save that clears the filters.
  await context.route("**/api/me/preferences", async (route) => {
    if (route.request().postData()?.includes('"filters":null')) await new Promise((r) => setTimeout(r, 2_500));
    await route.continue().catch(() => {});
  });
  await page.goto("/browse");
  await filterUnplaced(page);
  await expect.poll(async () => (await savedCopies(page))?.filters?.values).toEqual({ unplaced: true });
  await filterChip(page).click();
  await expect(page).toHaveURL(/\/browse$/);
  await page.reload();
  await expect(page).toHaveURL(/\/browse$/);
  // Still cleared once the slow save has landed, and saved so.
  await expect.poll(async () => (await savedCopies(page))?.filters ?? null, { timeout: 15_000 }).toBeNull();
  await expect(page).toHaveURL(/\/browse$/);
  await page.reload();
  await expect(page).toHaveURL(/\/browse$/);
});

// #1408: the page asks for the User again while a change to a list is being
// saved, as when someone comes back to the browser's tab. The server may read
// that before the save and answer after it.

/** Do `act`, which changes Copies' view, and give the page an answer about the User from before it after it is saved. */
async function withAnOlderAnswer(page: Page, act: () => Promise<void>) {
  let saving = false;
  let read = () => {};
  const asked = new Promise<void>((resolve) => (read = resolve));
  let answer = () => {};
  const held = new Promise<void>((resolve) => (answer = resolve));
  let given = () => {};
  const answered = new Promise<void>((resolve) => (given = resolve));
  // The first one asked while the save is on its way is the one held back.
  let holding = false;
  await page.route("**/api/me", async (route) => {
    if (!saving || holding) return route.continue();
    holding = true;
    const old = await route.fetch();
    read();
    await held;
    // The page may have dropped it, which is as well.
    await route.fulfill({ response: old }).catch(() => undefined);
    given();
  });
  await page.route("**/api/me/preferences", async (route) => {
    saving = true;
    // What coming back to the tab tells the page.
    await page.evaluate("window.dispatchEvent(new Event('visibilitychange'))");
    await asked;
    await route.continue();
  });
  const saved = page.waitForResponse(
    (r) => r.url().endsWith("/api/me/preferences") && r.request().method() === "PATCH",
  );
  await act();
  await waitFor("the page to ask for the User again", asked);
  expect((await saved).ok()).toBe(true);
  answer();
  await waitFor("the older answer to be given", answered);
  // Time for the page to take it, if it would.
  await page.waitForTimeout(500);
}

const changes: {
  what: string;
  act: (page: Page, isMobile: boolean) => Promise<void>;
  shown: (page: Page, isMobile: boolean) => Promise<void>;
  saved: object;
  desktopOnly?: boolean;
}[] = [
  {
    what: "the rows per page",
    act: async (page) => {
      await page.getByRole("button", { name: "Copies per page: 50" }).click();
      await page.getByRole("menuitemradio", { name: "25", exact: true }).click();
    },
    shown: (page, isMobile) => expect(rows(page, isMobile)).toHaveCount(25),
    saved: { page_size: 25 },
  },
  {
    what: "the columns",
    act: async (page) => {
      await page.getByRole("button", { name: "Columns", exact: true }).click();
      await page.getByRole("menuitemcheckbox", { name: "Sleeve" }).click();
      await page.keyboard.press("Escape");
    },
    shown: (page) => expect(page.getByRole("columnheader", { name: "Sleeve", exact: true })).toBeVisible(),
    saved: { hidden_columns: ["photos"] },
    // Phones have no columns.
    desktopOnly: true,
  },
  {
    what: "the sort",
    act: sortByArtist,
    shown: (page) => expect(page).toHaveURL(/[?&]sort=artist\b/),
    saved: { sort: "artist", order: "asc" },
  },
  {
    what: "a filter",
    act: filterUnplaced,
    shown: (page) => expect(page).toHaveURL(/[?&]unplaced=true\b/),
    saved: { filters: { version: 1, values: { unplaced: true } } },
  },
  {
    what: "the covers",
    act: (page, isMobile) => showAs(page, isMobile, "Covers"),
    shown: (page) => expect(page).toHaveURL(/[?&]view=covers\b/),
    saved: { view: "covers" },
  },
];

for (const { what, act, shown, saved, desktopOnly } of changes) {
  test(`${what} on Copies stays when an older answer comes after the save`, async ({ page, isMobile, smoker }) => {
    test.skip(!!desktopOnly && isMobile, "phones have no columns");
    await signIn(page, `${smoker.name} older ${Date.now()}`);
    await page.goto("/browse");
    await expect(rows(page, isMobile)).toHaveCount(50);
    await withAnOlderAnswer(page, () => act(page, isMobile));
    await shown(page, isMobile);
    // Opened again from the nav, the list takes what the page has of it.
    await openFromNav(page, isMobile, "Copies");
    // The address it had may be the very one expected: let the new one come.
    await page.waitForTimeout(500);
    await shown(page, isMobile);
    expect(await savedCopies(page)).toEqual(saved);
  });
}
