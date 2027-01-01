// How Users are named (#1427): by full name, username or both, as the User
// chose in Settings › Preferences, wherever the app names one, and in every
// browser they sign in with.

import type { Browser, Locator, Page } from "@playwright/test";

import { expect, signIn, test } from "./support";

const unique = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

type Named = { id: number; name: string; username: string };

/** Kim, whom the page's User, an Administrator, adds, and a Collection that Kim makes for everyone to see. */
async function kimWithCollection(page: Page, browser: Browser): Promise<Named & { collection: number; cds: string }> {
  const stamp = unique();
  const [name, username, password] = [`Kim Sato ${stamp}`, `kim-${stamp}`, "a rather long one"];
  const made = await page.request.post("/api/users", { data: { username, name } });
  expect(made.status(), await made.text()).toBe(201);
  const { user, temporary_password } = (await made.json()) as { user: Named; temporary_password: string };
  const theirs = await browser.newContext({ baseURL: test.info().project.use.baseURL });
  const signedIn = await theirs.request.post("/api/auth/password", {
    data: { username, password: temporary_password, new_password: password },
  });
  expect(signedIn.ok(), await signedIn.text()).toBe(true);
  const cds = `CDs ${stamp}`;
  const collection = await theirs.request.post("/api/collections", { data: { name: cds } });
  expect(collection.ok(), await collection.text()).toBe(true);
  const { id } = (await collection.json()) as { id: number };
  const shared = await theirs.request.put(`/api/collections/${id}/sharing`, {
    data: { household_access: "view", grants: [] },
  });
  expect(shared.ok(), await shared.text()).toBe(true);
  await theirs.close();
  return { id: user.id, name, username, collection: id, cds };
}

/** Pick how Users are named, and wait until the server has it. */
async function choose(page: Page, choice: "Full name" | "Username" | "Both") {
  await page.goto("/settings/preferences");
  const answer = page.waitForResponse((r) => r.url().endsWith("/api/me/preferences") && r.request().method() === "PATCH");
  await page.getByRole("radiogroup", { name: "Users' names" }).getByRole("radio", { name: choice, exact: true }).click();
  expect((await answer).ok()).toBe(true);
}

const row = (page: Page, isMobile: boolean, list: string, text: string): Locator =>
  page
    .getByRole(isMobile ? "list" : "table", { name: list })
    .getByRole(isMobile ? "listitem" : "row")
    .filter({ hasText: text });

test("Users are named as chosen in lists, on pages and in text, and in another browser", async ({
  page,
  isMobile,
  browser,
  smoker,
}) => {
  // It opens five pages for each choice.
  test.slow();
  const kim = await kimWithCollection(page, browser);
  const group = await page.request.post("/api/user-groups", { data: { name: `Family ${kim.username}` } });
  const { id: family } = (await group.json()) as { id: number };
  expect((await page.request.put(`/api/user-groups/${family}/members/${kim.id}`)).ok()).toBe(true);
  const both = `${kim.name} (${kim.username})`;

  /** `shown` is Kim's name everywhere, with `under` in the line under it. */
  const named = async (shown: string, under: string | undefined) => {
    await page.goto(`/settings/users?q=${kim.username}`);
    const listed = row(page, isMobile, "Users", kim.username);
    await expect(listed.getByRole("link", { name: shown, exact: true })).toBeVisible();
    if (under) await expect(listed.getByText(under, { exact: true })).toBeVisible();
    else await expect(listed.getByText(kim.username, { exact: true })).toHaveCount(0);

    await page.goto(`/settings/users/${kim.id}`);
    await expect(page.getByRole("heading", { level: 1, name: shown, exact: true })).toBeVisible();

    await page.goto(`/settings/user-groups/${family}`);
    const member = page.getByRole("list", { name: "Members" }).getByRole("listitem");
    await expect(member.getByText(shown, { exact: true })).toBeVisible();
    if (under) await expect(member.getByText(under, { exact: true })).toBeVisible();

    await page.goto(`/collections/${kim.collection}`);
    await expect(page.getByText(`owner ${shown}`, { exact: true })).toBeVisible();

    await page.goto(`/recent-changes?user=${kim.id}`);
    await expect(row(page, isMobile, "Recent Changes", kim.cds).first()).toContainText(shown);
  };

  await named(kim.name, kim.username);
  await choose(page, "Username");
  await named(kim.username, kim.name);
  await choose(page, "Both");
  await named(both, undefined);

  // As another browser: nothing kept in this one, and signed in afresh.
  await page.evaluate("localStorage.clear()");
  await page.context().clearCookies();
  await signIn(page, smoker.name);
  await page.goto(`/collections/${kim.collection}`);
  await expect(page.getByText(`owner ${both}`, { exact: true })).toBeVisible();

  await choose(page, "Full name");
  await named(kim.name, kim.username);
});

test("a picker finds a User by either name, and one without a username keeps their full name", async ({
  page,
  browser,
  smoker,
}) => {
  const kim = await kimWithCollection(page, browser);
  await choose(page, "Username");
  // The dev sign-in's User has no password, and so no username.
  await page.goto(`/collections/${smoker.collection.id}`);
  await expect(page.getByText(`owner ${smoker.name}`, { exact: true })).toBeVisible();

  await page.getByRole("combobox", { name: "Owner" }).click();
  for (const name of [kim.name, kim.username]) {
    await page.getByPlaceholder("Find a User").fill(name);
    await expect(page.getByRole("option", { name: kim.username, exact: true })).toBeVisible();
  }
  await page.getByRole("option", { name: kim.username, exact: true }).click();
  await expect(page.getByRole("combobox", { name: "Owner" })).toHaveText(kim.username);
});

test("the sidebar names the signed-in User as chosen, with the other name and the badge under it", async ({
  page,
  isMobile,
  smoker,
}) => {
  const stamp = unique();
  /** Add a User as the worker's, an Administrator, and sign the page in as them. */
  const signInAs = async (name: string, username: string, is_admin: boolean) => {
    await page.context().clearCookies();
    await signIn(page, smoker.name);
    const made = await page.request.post("/api/users", { data: { username, name } });
    expect(made.status(), await made.text()).toBe(201);
    const { user, temporary_password } = (await made.json()) as { user: Named; temporary_password: string };
    if (is_admin) expect((await page.request.patch(`/api/users/${user.id}`, { data: { is_admin } })).ok()).toBe(true);
    await page.context().clearCookies();
    const signedIn = await page.request.post("/api/auth/password", {
      data: { username, password: temporary_password, new_password: "a rather long one" },
    });
    expect(signedIn.ok(), await signedIn.text()).toBe(true);
  };
  const menu = page.getByRole("button", { name: /user menu$/ });
  /** What the User menu's button has for each choice, its initials first. */
  const shows = async (choice: "full_name" | "username" | "both", text: string) => {
    expect((await page.request.patch("/api/me/preferences", { data: { user_names: choice } })).ok()).toBe(true);
    await page.goto("/collections");
    if (isMobile) await page.getByRole("button", { name: "Open menu" }).click();
    await expect(menu).toHaveText(`${text}, user menu`);
  };

  // An Administrator, whose names are too long for the sidebar.
  const [name, username] = [`Maximiliana Featherstonehaugh ${stamp}`, `maximiliana-featherstone-${stamp}`];
  await signInAs(name, username, true);
  for (const [choice, text] of [
    ["full_name", `MF${name}${username}Administrator`],
    ["username", `M${username}${name}Administrator`],
    ["both", `MF${name} (${username})Administrator`],
  ] as const) {
    await shows(choice, text);
    // The name is cut and the badge isn't: it ends inside the button.
    const badge = menu.getByText("Administrator", { exact: true });
    const [inner, outer] = [await badge.boundingBox(), await menu.boundingBox()];
    expect(inner!.x + inner!.width).toBeLessThanOrEqual(outer!.x + outer!.width);
    expect(await badge.evaluate((one) => one.scrollWidth <= one.clientWidth)).toBe(true);
  }

  // Anyone else has no badge, and so nothing under both names.
  await signInAs(`Kim ${stamp}`, `kim-${stamp}`, false);
  const letters = `K${stamp.charAt(0).toUpperCase()}`;
  await shows("full_name", `${letters}Kim ${stamp}kim-${stamp}`);
  await shows("username", `Kkim-${stamp}Kim ${stamp}`);
  await shows("both", `${letters}Kim ${stamp} (kim-${stamp})`);
});
