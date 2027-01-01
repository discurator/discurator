// What every spec shares: `test`, whose pages are signed in as the worker's
// own User and scoped to the worker's own Collection (#291).
//
// The specs run in parallel against one server and one database, and every
// User sees every Collection (household access). So each Playwright worker
// has a dev User of its own, which nothing else signs in as: its dev pings,
// preferences and tokens reach no other worker. Each worker also makes a
// Collection of its own, the scope its pages open with, so Browse and the
// other scoped lists show only what this worker added there. Tests in one
// worker run one at a time, so the User and the Collection are theirs alone
// while they run.
//
// Agents, Drives, Media libraries and Locations are seen by every User:
// specs name the ones they make uniquely (`FakeAgent.register`, a stamp) and
// find them by that name, never by an exact count.

import { test as base, expect, type Locator, type Page } from "@playwright/test";

export { expect };

/** The API server itself, for the worker's setup, which has no page. */
const server = process.env.DISCURATOR_API ?? "http://127.0.0.1:8080";

/** The worker's User and Collection. */
export type Smoker = {
  /** The dev User's name, which `signIn` turns into its subject. */
  name: string;
  collection: { id: number; name: string };
};

/** The key `src/lib/scope.tsx` remembers the Collection scope under. */
const scopeKey = "discurator.scope";

/**
 * Sign in through the dev sign-in's API; the page shares the cookie. As an
 * Administrator unless `admin` is false, so the Administrator-only screens are
 * there. Only for a test that needs another User than the worker's own
 * (`smoker`).
 */
export async function signIn(page: Page, name: string, { admin = true } = {}) {
  const response = await page.request.post("/api/auth/dev-login", {
    data: { subject: name.toLowerCase(), name, is_admin: admin },
  });
  expect(response.ok()).toBe(true);
}

type Options = {
  /** Whether the page starts signed in as the worker's User. */
  signedIn: boolean;
  /**
   * The Collection scope the page opens with: the worker's Collection, or
   * every Collection, for a spec about the household or the scope itself.
   */
  scope: "worker" | "all";
};

export const test = base.extend<Options, { smoker: Smoker }>({
  signedIn: [true, { option: true }],
  scope: ["worker", { option: true }],

  smoker: [
    async ({ playwright }, use, workerInfo) => {
      // By its slot, not its index: a worker that replaces a failed one
      // takes the same User, never one in use.
      const name = `Smoke ${workerInfo.project.name} ${workerInfo.parallelIndex}`;
      const context = await playwright.request.newContext({ baseURL: server });
      const login = await context.post("/api/auth/dev-login", {
        data: { subject: name.toLowerCase(), name, is_admin: true },
      });
      expect(login.ok(), await login.text()).toBe(true);
      // Afresh for each worker: one left from an earlier run has its Copies.
      const collectionName = `${name} ${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
      const made = await context.post("/api/collections", { data: { name: collectionName } });
      expect(made.ok(), await made.text()).toBe(true);
      const { id } = (await made.json()) as { id: number };
      await context.dispose();
      await use({ name, collection: { id, name: collectionName } });
    },
    { scope: "worker" },
  ],

  page: async ({ page, signedIn, scope, smoker }, use) => {
    if (signedIn) {
      await signIn(page, smoker.name);
      // The User lasts across tests and runs: start from its defaults.
      const prefs = await page.request.patch("/api/me/preferences", {
        data: {
          display_variants: [],
          // Every list as it comes: its sort, view and filters are remembered (#384).
          list_views: { copies: null, releases: null, artists: null, locations: null, jobs: null, bulk_jobs: null, transfers: null, holdings: null, users: null, user_groups: null, recent_changes: null, suggested_copies: null, suggested_links: null, found_albums: null },
          accent: "orange",
          // Not chosen: the web app's own, and the browser's (#1156).
          theme: null,
          user_names: null,
          time_display: null,
          time_zone: null,
          format_locale: null,
          time_locale: null,
          page_size: null,
        },
      });
      expect(prefs.ok()).toBe(true);
    }
    // The worker's Collection, unless the page has picked another scope.
    if (scope === "worker") {
      await page.addInitScript(
        ([key, id]) => {
          if (localStorage.getItem(key) === null) localStorage.setItem(key, id);
        },
        [scopeKey, String(smoker.collection.id)],
      );
    }
    await use(page);
    // The page can fetch once more as its test ends, and a route's handler is
    // then still in `route.fetch()` when the page closes. Its error belongs to
    // no test, so it fails the whole run though every test passed, and no
    // retry helps (#1307).
    await page.unrouteAll({ behavior: "ignoreErrors" });
  },
});

/**
 * Wait for a step of the test's own (a held route reached, a request made),
 * failing with the step's name if it hasn't happened within `ms`. Awaited
 * bare, a promise that never settles ends in the test's timeout, which names
 * no step (#545).
 */
export async function waitFor<T>(step: string, promise: Promise<T>, ms = 10_000): Promise<T> {
  // Made here, so that its stack has the caller's line.
  const late = new Error(`${step}: not within ${ms / 1000} s`);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const deadline = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(late), ms);
  });
  try {
    return await Promise.race([promise, deadline]);
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Click a button once no toast covers it. Toasts show at the top centre,
 * where an older one in the stack sits over a page header's buttons, and
 * Sonner holds every toast while the pointer is over one. A plain click moves
 * the pointer onto the toast and retries, so the toast never closes and the
 * click times out (#1111). This one keeps the pointer away until the button's
 * centre is the button's again. A toast can still get over it between that and
 * the click (#1257), so the click gives up soon, and the pointer goes away
 * again before the next try.
 */
export async function clickUncovered(button: Locator) {
  const page = button.page();
  await expect(async () => {
    await page.mouse.move(0, (page.viewportSize()?.height ?? 1) - 1);
    const uncovered = await button.evaluate(
      (element) => {
        const box = element.getBoundingClientRect();
        const hit = element.ownerDocument.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
        return hit !== null && element.contains(hit);
      },
      undefined,
      { timeout: 1_000 },
    );
    expect(uncovered, "the button is still covered").toBe(true);
    await button.click({ timeout: 3_000 });
  }).toPass({ timeout: 20_000 });
}

/**
 * Show every column of a list's table for the signed-in User, for a test
 * that reads one the list hides until the User picks (#1140). The page
 * fixture puts the lists back before the next test.
 */
export async function showEveryColumn(page: Page, list: "copies" | "releases") {
  const response = await page.request.patch("/api/me/preferences", {
    data: { list_views: { [list]: { hidden_columns: [] } } },
  });
  expect(response.ok(), await response.text()).toBe(true);
}

/**
 * The accent's text colour (the Kit's `--km-accent-text`), as computed: a count in a
 * summary line that's a link wears it (#406).
 */
export async function accentText(page: Page): Promise<string> {
  // A string, since the specs are type-checked without the DOM's types.
  return page.evaluate(`(() => {
    const probe = document.createElement("span");
    probe.style.color = "var(--km-accent-text)";
    document.body.append(probe);
    const color = getComputedStyle(probe).color;
    probe.remove();
    return color;
  })()`);
}

/**
 * A list's rows, in the Kit's `ListView` (#1067): its table's on desktops,
 * its phone rows on phones. `name` is the list's own ("Releases").
 */
export function listRows(page: Page, isMobile: boolean, name: string): Locator {
  return isMobile
    ? page.getByRole("list", { name, exact: true }).getByRole("listitem")
    : page.getByRole("table", { name, exact: true }).locator("tbody tr");
}

/** How much of its list a page shows, in the Kit's pager: "Releases 1–50 of 3,234". */
export function shownRows(page: Page): Locator {
  return page.getByRole("navigation", { name: "Pages" }).getByText(/^\D+ [\d,]+–[\d,]+ of /);
}

/**
 * Sort a list by `option` ("Artist, A–Z"): the menu of the column headed
 * `header` on desktops, the toolbar's sort menu on phones.
 */
export async function sortBy(page: Page, isMobile: boolean, header: string, option: string) {
  if (isMobile) await page.getByRole("button", { name: /^Sort: / }).click();
  else await page.getByRole("columnheader", { name: header, exact: true }).getByRole("button").click();
  await page.getByRole("menuitemradio", { name: option, exact: true }).click();
}

/**
 * Show a list as a table or covers: the switch on desktops, the view menu on
 * phones (#386). The Kit's switch names the table "List" (#1057).
 */
export async function showAs(page: Page, isMobile: boolean, view: "Table" | "Covers") {
  if (isMobile) {
    await page.getByRole("button", { name: /^View:/ }).click();
    await page.getByRole("menuitemradio", { name: view === "Table" ? "List" : "Covers" }).click();
  } else {
    await page.getByRole("radio", { name: view === "Table" ? /^(Table|List)$/ : view }).click();
  }
}

/**
 * Choose `option` in the Select that `combobox` opens: by its name, or a
 * locator of the option. It opens with a click and is chosen with the
 * keyboard (#846). A long list (hours, days, every Agent or Media library
 * the workers made) scrolls to the option, grows as it scrolls and
 * scrolls itself while the pointer rests on its arrows, so on a loaded
 * runner a click can land on another option or none. Then the Select
 * stays open, and the page behind it is hidden from `getByRole`.
 */
export async function choose(combobox: Locator, option: string | RegExp | Locator) {
  await combobox.click();
  const item =
    typeof option === "string" || option instanceof RegExp
      ? combobox.page().getByRole("option", { name: option })
      : option;
  await item.press("Enter");
  await expect(combobox).toHaveAttribute("aria-expanded", "false");
}

/**
 * Pick a choice in a list's Filters (#386), a Popover on desktops and a
 * drawer on phones, and close it. `section` is the filter's heading, for a
 * choice that more than one offers ("Not linked").
 */
export async function pickFilter(page: Page, choice: string | RegExp, section?: string) {
  await page.getByRole("button", { name: /^Filters/ }).click();
  const dialog = page.getByRole("dialog");
  // A single choice is a radio row in the Kit's filters (#1057).
  const within = section ? dialog.getByRole("radiogroup", { name: section, exact: true }) : dialog;
  await within.getByRole("checkbox", { name: choice }).or(within.getByRole("radio", { name: choice })).click();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
}

/** Where a card's form has its Save and Cancel: in the card, or on phones in the bar at the bottom. */
export function cardFooter(page: Page, isMobile: boolean, card: string): Locator {
  return page.getByRole(isMobile ? "group" : "form", { name: card, exact: true });
}
