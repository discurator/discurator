import type { Page } from "@playwright/test";

import { expect, test } from "./support";

const nav = [
  "Copies",
  "Releases",
  "Artists",
  "Locations",
  "Media libraries",
  "Add Copy",
  "Ripping",
  "Collections",
  "Jobs",
  "Settings",
];

/** On phones the sidebar is an off-canvas sheet: open it first. */
async function sidebar(page: Page, isMobile: boolean) {
  if (isMobile) {
    await page.getByRole("button", { name: "Open menu" }).click();
    return page.getByRole("dialog");
  }
  return page.getByRole("complementary", { name: "Sidebar" });
}

test.describe(() => {
  test.use({ signedIn: false });

  test("a signed-out visit goes to sign-in and comes back", async ({ page, isMobile, smoker }) => {
    await page.goto("/locations");
    await expect(page).toHaveURL(/\/sign-in\?redirect=%2Flocations$/);
    await expect(page.getByRole("heading", { name: "Sign in to Discurator" })).toBeVisible();
    // The mark (#638), the full drawing, in its own colours.
    await expect(page.getByRole("main").locator("img")).toHaveJSProperty("complete", true);
    await expect(page.getByRole("main").locator("img")).not.toHaveJSProperty("naturalWidth", 0);

    await page.getByLabel("Name", { exact: true }).fill(smoker.name);
    await page.getByRole("button", { name: `Sign in as ${smoker.name}` }).click();

    await expect(page).toHaveURL(/\/locations$/);
    await expect(page.getByRole("heading", { level: 1, name: "Locations" })).toBeVisible();

    // The sidebar's footer names the User. About has the server's version.
    const side = await sidebar(page, isMobile);
    await expect(side.getByRole("button", { name: "user menu" })).toContainText(smoker.name);
  });
});

test("the icons: the tab's, the installed app's and the sidebar's", async ({ page, isMobile, request }) => {
  await page.goto("/");
  await expect(page.locator('link[rel=icon][type="image/svg+xml"]')).toHaveAttribute("href", "/favicon.svg");
  await expect(page.locator("link[rel=apple-touch-icon]")).toHaveAttribute("href", "/apple-touch-icon.png");
  const manifest = await (await request.get("/manifest.webmanifest")).json();
  expect(manifest.name).toBe("Discurator");
  expect(manifest.icons.map((icon: { purpose: string }) => icon.purpose)).toContain("maskable");
  for (const path of ["/favicon.svg", "/favicon-16.png", "/favicon-32.png", "/favicon.ico", "/apple-touch-icon.png", ...manifest.icons.map((icon: { src: string }) => icon.src)]) {
    const response = await request.get(path);
    expect(response.ok(), path).toBe(true);
    expect(response.headers()["content-type"], path).toMatch(/^image\//);
  }
  // The small drawing beside the name.
  const side = await sidebar(page, isMobile);
  const mark = side.getByRole("link", { name: "Discurator home" }).locator("img");
  await expect(mark).toBeVisible();
  await expect(mark).not.toHaveJSProperty("naturalWidth", 0);
});

test("every nav item opens its page", async ({ page, isMobile }) => {
  await page.goto("/");
  await expect(page).toHaveURL(/\/browse$/);

  for (const label of nav) {
    const side = await sidebar(page, isMobile);
    // From the start: the Media libraries page has a link for each library
    // ("Smoke jobs-…"), and Jobs' name ends with its count of jobs not finished.
    const item = side.getByRole("link", { name: new RegExp(`^${label}( |$)`) });
    await item.click();
    if (label === "Media libraries" && !isMobile) {
      // On desktops it opens the first library, beside the column of them all (#528).
      await expect(page).toHaveURL(/\/media-libraries(\/\d+)?$/);
      await expect(page.getByRole("complementary", { name: "Sidebar" }).getByRole("link", { name: label, exact: true })).toHaveAttribute("aria-current", "page");
    } else {
      await expect(page.getByRole("heading", { level: 1, name: label })).toBeVisible();
      await expect(page).toHaveTitle(`${label} · Discurator`);
    }
    // The sheet closes behind a nav click.
    if (isMobile) await expect(page.getByRole("dialog")).toHaveCount(0);
  }
});

test("the sidebar's Copy count opens Copies, as the nav's Copies does", async ({ page, isMobile }) => {
  // A saved view, which only opening the list as the nav does restores (#384).
  const saved = { sort: "artist", order: "desc" };
  const set = await page.request.patch("/api/me/preferences", { data: { list_views: { copies: saved } } });
  expect(set.ok(), await set.text()).toBe(true);

  const openFromCount = async () => {
    const side = await sidebar(page, isMobile);
    await side.getByRole("status").getByRole("link", { name: /^[\d,]+ (Copy|Copies)$/ }).click();
    await expect(page).toHaveURL(/\/browse\?(?=.*\bsort=artist\b)(?=.*\border=desc\b)/);
    // The sheet closes behind it, as behind a nav item.
    if (isMobile) await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(page.getByRole("heading", { level: 1, name: "Copies" })).toBeVisible();
  };

  // From another page.
  await page.goto("/locations");
  await expect(page.getByRole("heading", { level: 1, name: "Locations" })).toBeVisible();
  await openFromCount();

  // From the list itself, on a view of its own.
  await page.goto("/browse?sort=title");
  await expect(page).toHaveURL(/\/browse\?sort=title$/);
  await openFromCount();
});

test("search goes to a page", async ({ page, isMobile }) => {
  await page.goto("/browse");
  await expect(page.getByRole("heading", { level: 1, name: "Copies" })).toBeVisible();
  if (isMobile) {
    await page.getByRole("button", { name: "Search" }).click();
  } else {
    await page.keyboard.press("ControlOrMeta+k");
  }
  await page.getByPlaceholder("Search everything").fill("Jobs");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { level: 1, name: "Jobs" })).toBeVisible();
});

test("search finds Releases and Artists", async ({ page, isMobile }) => {
  await page.goto("/browse");
  await expect(page.getByRole("heading", { level: 1, name: "Copies" })).toBeVisible();
  const open = async () => {
    if (isMobile) await page.getByRole("button", { name: "Search", exact: true }).click();
    else await page.keyboard.press("ControlOrMeta+k");
  };
  // The seed's 夜の光, by its romanised Variant: the Releases' own search.
  await open();
  await page.getByPlaceholder("Search everything").fill("Yoru no Hikari");
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("group", { name: "Releases" })).toBeVisible();
  await dialog.getByRole("option", { name: /夜の光/ }).first().click();
  await expect(page.getByRole("heading", { name: "夜の光" })).toBeVisible();

  // More than it shows: on to the list, searched the same way.
  await open();
  await page.getByPlaceholder("Search everything").fill("Yoru no Hikari");
  await page.getByRole("option", { name: /^All [\d,]+ Releases matching/ }).click();
  await expect(page).toHaveURL(/\/releases\?.*q=Yoru/);

  // An Artist, by a name without its accent.
  await open();
  await page.getByPlaceholder("Search everything").fill("Angstrom");
  const artists = page.getByRole("dialog").getByRole("group", { name: "Artists" });
  await expect(artists).toBeVisible();
  await artists.getByRole("option", { name: /Ångström/ }).first().click();
  await expect(page).toHaveURL(/\/artists\/\d+/);
});

test("the theme switch", async ({ page, isMobile }) => {
  await page.goto("/settings/preferences");
  const html = page.locator("html");
  // Dark is the default.
  await expect(html).toHaveClass(/\bdark\b/);

  await page.getByRole("radio", { name: "Light" }).click();
  await expect(html).not.toHaveClass(/\bdark\b/);
  await page.reload();
  await expect(html).not.toHaveClass(/\bdark\b/);

  await page.emulateMedia({ colorScheme: "dark" });
  await page.getByRole("radio", { name: "Match system" }).click();
  await expect(html).toHaveClass(/\bdark\b/);
  await page.emulateMedia({ colorScheme: "light" });
  await expect(html).not.toHaveClass(/\bdark\b/);

  // The User menu offers the same choice.
  const side = await sidebar(page, isMobile);
  await side.getByRole("button", { name: "User menu" }).click();
  await page.getByRole("menuitemradio", { name: "Dark" }).click();
  await expect(html).toHaveClass(/\bdark\b/);
});

test("a live event arrives", async ({ page }) => {
  await page.goto("/browse");
  await expect(page.locator("[data-live=open]")).toBeVisible();

  const message = `hello ${Date.now()}`;
  const response = await page.request.post("/api/events/dev-ping", { data: { message } });
  expect(response.ok()).toBe(true);
  await expect(page.getByText(`Test event: ${message}`)).toBeVisible();
});

test("the strip shows while live updates are down", async ({ page }) => {
  await page.route("**/api/events", (route) => route.abort());
  await page.goto("/browse");
  const strip = page.getByRole("status").filter({ hasText: "Live updates paused" });
  await expect(strip).toContainText("Live updates paused. Reconnecting…");

  await page.unroute("**/api/events");
  await expect(page.locator("[data-live=open]")).toBeVisible({ timeout: 15_000 });
  await expect(strip).toHaveCount(0);
});

test.describe("over plain HTTP, off a loopback address", () => {
  test.use({ signedIn: false });

  /** The tests' own address is a loopback one, which browsers count as secure. */
  async function openSignIn(page: Page, plain_http: boolean) {
    await page.addInitScript('Object.defineProperty(window, "isSecureContext", { value: false })');
    await page.route("**/api/auth/options", (route) => route.fulfill({ json: { password: true, setup_needed: false, plain_http } }));
    await page.goto("/sign-in");
  }

  test("sign-in says that it needs HTTPS, and offers nothing that can't work", async ({ page }) => {
    await openSignIn(page, false);
    await expect(page.getByText("Signing in needs HTTPS")).toBeVisible();
    await expect(page.getByRole("link", { name: /set up HTTPS/ })).toHaveAttribute("href", "https://docs.discurator.org/server/reverse-proxy.html");
    await expect(page.getByLabel("Username")).toHaveCount(0);
    await expect(page.getByRole("button", { name: /Sign in/ })).toHaveCount(0);
  });

  test("sign-in is as ever where the server allows it", async ({ page }) => {
    await openSignIn(page, true);
    await expect(page.getByRole("button", { name: "Sign in", exact: true })).toBeVisible();
    await expect(page.getByRole("button", { name: "Sign in as Dev" })).toBeVisible();
    await expect(page.getByText("Signing in needs HTTPS")).toHaveCount(0);
  });
});

test("an ended session goes back to sign-in", async ({ page }) => {
  await page.goto("/jobs");
  await expect(page.getByRole("heading", { level: 1, name: "Jobs" })).toBeVisible();
  // The list loaded, not just the title (#851). A refetch on focus joins a
  // fetch already in flight rather than starting another, so one that
  // reached the server before the sign-out answers 200, and on a phone,
  // with no sidebar's queries, nothing else would ask again.
  await expect(page.getByText("Jobs update live.")).toBeVisible();
  await expect(page.getByText("Loading Jobs")).toHaveCount(0);

  // Signed out behind the app's back; its next request gets a 401.
  await page.request.post("/api/auth/logout");
  // TanStack Query refetches stale queries when the page becomes visible.
  await page.evaluate('window.dispatchEvent(new Event("visibilitychange"))');

  await expect(page).toHaveURL(/\/sign-in\?redirect=%2Fjobs$/);
});

test("signing out", async ({ page, isMobile }) => {
  await page.goto("/browse");
  const side = await sidebar(page, isMobile);
  await side.getByRole("button", { name: "User menu" }).click();
  await page.getByRole("menuitem", { name: "Sign out" }).click();

  await expect(page).toHaveURL(/\/sign-in\?signed_out=true$/);
  await expect(page.getByText("You're signed out.")).toBeVisible();
  await page.goto("/browse");
  await expect(page).toHaveURL(/\/sign-in\?redirect=%2Fbrowse$/);
});
