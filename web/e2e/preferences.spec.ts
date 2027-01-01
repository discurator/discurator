// Settings › Preferences (#1156): how the app reads for the User, kept with
// their account. Each choice shows at once, across the app, survives a
// reload, and follows them to another browser. The accent has a spec of its
// own (accent.spec.ts), as have the formats of the app's own text
// (locales.spec.ts), and how Users are named (user-names.spec.ts).

import type { Page } from "@playwright/test";

import { appearanceStorageKey } from "../src/lib/appearance-key";
import { expect, signIn, test, waitFor } from "./support";

/** What the server has of the User's preferences. */
async function saved(page: Page) {
  return (await (await page.request.get("/api/me")).json()).preferences;
}

/** Do something that saves a preference, and wait until the server has it. */
async function saves(page: Page, act: () => Promise<void>) {
  const answer = page.waitForResponse(
    (r) => r.url().endsWith("/api/me/preferences") && r.request().method() === "PATCH",
  );
  await act();
  expect((await answer).ok()).toBe(true);
}

const radio = (page: Page, name: string) => page.getByRole("radio", { name, exact: true });

/** This browser as another one: nothing kept in it, and signed in afresh. */
async function anotherBrowser(page: Page, name: string) {
  await page.evaluate("localStorage.clear()");
  await page.context().clearCookies();
  await signIn(page, name);
}

/** One Agent, last seen at 11:30 on 5 March in Auckland, and late the day before in UTC. */
async function anAgent(page: Page) {
  const at = "2025-03-04T22:30:00Z";
  await page.route("**/api/agents", (route) =>
    route.fulfill({
      json: [
        {
          id: 1,
          name: "far-away",
          agent_version: null,
          allowed_library_roots: null,
          can_host_media_libraries: false,
          can_rip: true,
          created_at: at,
          enabled: true,
          last_seen_at: at,
          online: false,
          token_created_at: at,
        },
      ],
    }),
  );
}

test("the old address leads to Preferences", async ({ page }) => {
  await page.goto("/settings/appearance");
  await expect(page).toHaveURL(/\/settings\/preferences$/);
  for (const name of ["Preferences", "Appearance", "Dates and times", "Lists"]) {
    await expect(page.getByRole("heading", { name, exact: true })).toBeVisible();
  }
  await expect(radio(page, "Dark")).toBeChecked();
});

test("dates and times follow the User across the app and to another browser", async ({ page, smoker }) => {
  await anAgent(page);
  await page.goto("/settings/preferences");
  await saves(page, () => radio(page, "Date and time").click());
  await saves(page, async () => {
    await page.getByLabel("Time zone").click();
    await page.getByPlaceholder("Find a time zone").fill("Auckland");
    await page.getByRole("option", { name: "Pacific/Auckland" }).click();
  });
  await saves(page, async () => {
    await page.getByLabel("Date and number format").click();
    await page.getByRole("option", { name: /^German/ }).click();
  });
  await saves(page, async () => {
    await page.getByLabel("Clock").click();
    await page.getByRole("option", { name: /^English \(United Kingdom\)/ }).click();
  });
  expect(await saved(page)).toMatchObject({
    time_display: "absolute",
    time_zone: "Pacific/Auckland",
    format_locale: "de-DE",
    time_locale: "en-GB",
  });

  const seen = page.getByText("Last seen 5. März 2025 11:30");
  await page.goto("/settings/agents");
  await expect(seen).toBeVisible();
  await anotherBrowser(page, smoker.name);
  await page.goto("/settings/agents");
  await expect(seen).toBeVisible();
});

test("the theme is there before the server answers, after a reload", async ({ page }) => {
  await page.goto("/settings/preferences");
  await saves(page, () => radio(page, "Light").click());
  let answer = () => {};
  const held = new Promise<void>((resolve) => (answer = resolve));
  await page.route("**/api/me", async (route) => {
    await held;
    await route.continue();
  });
  await page.reload({ waitUntil: "domcontentloaded" });
  await expect(page.locator("html")).toHaveAttribute("data-km-mode", "light");
  answer();
  await expect(radio(page, "Light")).toBeChecked();
  await expect(page.locator("html")).toHaveAttribute("data-km-mode", "light");
});

test("a choice that can't be saved is put back", async ({ page }) => {
  await page.goto("/settings/preferences");
  let refuse = () => {};
  const held = new Promise<void>((resolve) => (refuse = resolve));
  await page.route("**/api/me/preferences", async (route) => {
    await held;
    await route.fulfill({ status: 500, json: { code: "internal", message: "No" } });
  });
  await radio(page, "Light").click();
  // At once, before the answer.
  await expect(page.locator("html")).toHaveAttribute("data-km-mode", "light");
  refuse();
  await expect(page.getByText("Couldn't save your preferences")).toBeVisible();
  await expect(page.locator("html")).toHaveAttribute("data-km-mode", "dark");
  await expect(radio(page, "Dark")).toBeChecked();
});

/** Leave in this browser what a version before 1.9 kept there. */
async function keepAsBefore(page: Page, copy: object) {
  await page.evaluate(
    `localStorage.setItem(${JSON.stringify(appearanceStorageKey)}, ${JSON.stringify(JSON.stringify(copy))})`,
  );
}

test("what this browser chose before 1.9 is kept on the account, once", async ({ page, isMobile }) => {
  await page.goto("/settings/preferences");
  await expect(radio(page, "Dark")).toBeChecked();
  await keepAsBefore(page, { mode: "light", accent: "orange", timeDisplay: "absolute" });
  await saves(page, async () => void (await page.reload()));
  await expect(radio(page, "Light")).toBeChecked();
  await expect(radio(page, "Date and time")).toBeChecked();
  expect(await saved(page)).toMatchObject({ theme: "light", time_display: "absolute" });

  // From then on the account says, also when it says nothing.
  await page.request.patch("/api/me/preferences", { data: { theme: null, time_display: null } });
  await page.reload();
  await expect(radio(page, "Dark")).toBeChecked();
  await expect(radio(page, "Time ago")).toBeChecked();
  expect(await saved(page)).not.toHaveProperty("theme");

  // Signing out leaves nothing of it for the next User.
  await saves(page, () => radio(page, "Light").click());
  if (isMobile) await page.getByRole("button", { name: "Open menu" }).click();
  await page.getByRole("button", { name: "User menu" }).click();
  await page.getByRole("menuitem", { name: "Sign out" }).click();
  await expect(page).toHaveURL(/\/sign-in\?signed_out=true$/);
  await expect(page.locator("html")).toHaveAttribute("data-km-mode", "dark");
  expect(await page.evaluate(`localStorage.getItem(${JSON.stringify(appearanceStorageKey)})`)).toBeNull();
});

// The page asks for the User again as it opens, just when it saves what the
// browser had. The server may read that before the save and answer after it
// (#1397).
test("what this browser chose before 1.9 stays when an older answer comes after the save", async ({ page }) => {
  await page.goto("/settings/preferences");
  await expect(radio(page, "Dark")).toBeChecked();
  await keepAsBefore(page, { mode: "light", accent: "orange", timeDisplay: "absolute" });

  let read = () => {};
  const asked = new Promise<void>((resolve) => (read = resolve));
  let answer = () => {};
  const held = new Promise<void>((resolve) => (answer = resolve));
  let given = () => {};
  const answered = new Promise<void>((resolve) => (given = resolve));
  let asks = 0;
  await page.route("**/api/me", async (route) => {
    asks += 1;
    // The first is what the page opens with, and any after the second are
    // asked once the save is answered.
    if (asks !== 2) return route.continue();
    const old = await route.fetch();
    read();
    await held;
    // The page may have dropped it, which is as well.
    await route.fulfill({ response: old }).catch(() => undefined);
    given();
  });
  await page.route("**/api/me/preferences", async (route) => {
    await asked;
    await route.continue();
  });
  await saves(page, async () => {
    await page.reload();
    await waitFor("the page to ask for the User again", asked);
  });
  await expect(radio(page, "Light")).toBeChecked();
  answer();
  await waitFor("the older answer to be given", answered);
  // Time for the page to show it, if it would.
  await page.waitForTimeout(500);
  await expect(radio(page, "Light")).toBeChecked();
  await expect(radio(page, "Date and time")).toBeChecked();
  await expect(page.locator("html")).toHaveAttribute("data-km-mode", "light");
});

test("the account's own choice wins over what this browser had before 1.9", async ({ page }) => {
  await page.request.patch("/api/me/preferences", { data: { theme: "system" } });
  await page.goto("/settings/preferences");
  await keepAsBefore(page, { mode: "light", accent: "orange", timeDisplay: "relative" });
  await page.reload();
  await expect(radio(page, "Match system")).toBeChecked();
  expect(await saved(page)).toMatchObject({ theme: "system" });
});

test.describe("rows per page", () => {
  // Every Collection, for the seed's thousands of Copies.
  test.use({ scope: "all" });

  /** The `limit` a page asks a list for. */
  async function asked(page: Page, list: string, act: () => Promise<unknown>) {
    const request = page.waitForRequest((r) => {
      const url = new URL(r.url());
      return url.pathname === list && Number(url.searchParams.get("limit")) > 1;
    });
    await act();
    return new URL((await waitFor(`a request for ${list}`, request)).url()).searchParams.get("limit");
  }

  test("is every list's, until the list has its own", async ({ page }) => {
    // Covers have a number of their own until the User chooses.
    expect(await asked(page, "/api/copies", () => page.goto("/browse?view=covers"))).toBe("48");
    await page.goto("/settings/preferences");
    await saves(page, () => radio(page, "25").click());
    expect(await asked(page, "/api/releases", () => page.goto("/releases"))).toBe("25");
    await expect(page.getByRole("navigation", { name: "Pages" })).toContainText(/Releases 1–25 of /);
    expect(await asked(page, "/api/copies", () => page.goto("/browse?view=covers"))).toBe("25");
    expect(await asked(page, "/api/change-sets", () => page.goto("/recent-changes"))).toBe("25");

    // The list's own pager wins, for that list.
    await page.goto("/releases");
    await saves(page, async () => {
      await page.getByRole("button", { name: "Releases per page: 25" }).click();
      await page.getByRole("menuitemradio", { name: "100", exact: true }).click();
    });
    expect(await asked(page, "/api/releases", () => page.reload())).toBe("100");
    expect(await asked(page, "/api/artists", () => page.goto("/artists"))).toBe("25");

    // The server lists at most 100 bulk jobs at once.
    await page.goto("/settings/preferences");
    await saves(page, () => radio(page, "200").click());
    expect(await asked(page, "/api/bulk-jobs", () => page.goto("/jobs/bulk"))).toBe("100");
  });
});
