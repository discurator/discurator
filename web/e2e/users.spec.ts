// Settings › Users (#1338): an Administrator adds someone, who signs in with
// the Temporary password and chooses their own, then resets it, disables and
// enables them, makes them an Administrator and deletes them, and is told what
// isn't possible.

import type { APIRequestContext, Locator, Page } from "@playwright/test";

import { expect, signIn, test } from "./support";

const unique = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

type Person = { username: string; name: string };

const person = (): Person => {
  const stamp = unique();
  return { username: `kim-${stamp}`, name: `Kim ${stamp}` };
};

/** Add someone as the page's User, an Administrator, and open their page. */
async function added(page: Page, { username, name }: Person): Promise<{ id: number; password: string }> {
  const response = await page.request.post("/api/users", { data: { username, name } });
  expect(response.status(), await response.text()).toBe(201);
  const { user, temporary_password } = (await response.json()) as { user: { id: number }; temporary_password: string };
  await page.goto(`/settings/users/${user.id}`);
  await expect(page.getByRole("heading", { level: 1, name })).toBeVisible();
  return { id: user.id, password: temporary_password };
}

/** Sign in with a password, in a browser of its own, and say how it went. */
async function tryPassword(api: APIRequestContext, username: string, password: string, new_password?: string) {
  const response = await api.post("/api/auth/password", { data: { username, password, new_password } });
  return { status: response.status(), body: (await response.json()) as { code?: string; id?: number } };
}

/** Press one of the header's actions: on phones all but the first are in its menu. */
async function press(page: Page, isMobile: boolean, action: string, inMenu = action) {
  if (isMobile) {
    await page.getByRole("button", { name: "More actions" }).click();
    await page.getByRole("menuitem", { name: inMenu }).click();
  } else {
    await page.getByRole("button", { name: action, exact: true }).click();
  }
}

/** Someone's row in the Users list: a table, or on phones a list. */
const rowOf = (page: Page, isMobile: boolean, name: string | RegExp): Locator =>
  page
    .getByRole(isMobile ? "list" : "table", { name: "Users" })
    .getByRole(isMobile ? "listitem" : "row")
    .filter({ hasText: name });

const badge = (page: Page, text: string): Locator => page.getByRole("main").getByText(text, { exact: true }).first();

test("someone is added, signs in and chooses a password", async ({ page, isMobile, browser }) => {
  const kim = person();
  await page.goto("/settings/users");
  await page.getByRole("button", { name: "New User" }).click();
  const dialog = page.getByRole("dialog");
  // What can't be a username is said under the field, and nothing is sent.
  await dialog.getByLabel("Username").fill("kim@example.org");
  await dialog.getByLabel("Display name").fill(kim.name);
  await dialog.getByRole("button", { name: "Create User" }).click();
  await expect(dialog.getByText(/starting with a letter or a digit/)).toBeVisible();
  await dialog.getByLabel("Username").fill(kim.username);
  await dialog.getByRole("button", { name: "Create User" }).click();

  // The Temporary password shows once, and only Done closes it.
  await expect(dialog.getByRole("heading", { name: `${kim.name} is added` })).toBeVisible();
  await expect(dialog).toContainText("It works for 7 days");
  await expect(dialog.getByRole("button", { name: "Copy Temporary password" })).toBeVisible();
  const password = (await dialog.getByText(/^[a-z0-9]{4}(-[a-z0-9]{4})+$/).textContent()) ?? "";
  await page.keyboard.press("Escape");
  await expect(dialog).toBeVisible();
  await dialog.getByRole("button", { name: "Done" }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByRole("heading", { level: 1, name: kim.name })).toBeVisible();
  await expect(page.getByText("Never signed in")).toBeVisible();

  // As Kim, in a browser of their own.
  const theirs = await browser.newContext({ baseURL: new URL(page.url()).origin });
  const kims = await theirs.newPage();
  await kims.goto("/sign-in");
  await kims.getByLabel("Username").fill(kim.username);
  await kims.getByLabel("Password", { exact: true }).fill(password);
  await kims.getByRole("button", { name: "Sign in", exact: true }).click();
  await kims.getByLabel("New password", { exact: true }).fill("a rather long one");
  await kims.getByLabel("New password again").fill("a rather long one");
  await kims.getByRole("button", { name: "Save and sign in" }).click();
  await expect(kims).not.toHaveURL(/\/sign-in/);
  expect(((await (await theirs.request.get("/api/me")).json()) as { name: string }).name).toBe(kim.name);
  await theirs.close();

  // Their page follows.
  await page.reload();
  await expect(page.getByText(/^Signed in/).first()).toBeVisible();
  await expect(page.getByRole("main")).not.toContainText("Temporary password");
  await page.goto("/settings/users");
  await expect(rowOf(page, isMobile, kim.name)).toContainText(kim.username);
  await expect(rowOf(page, isMobile, kim.name)).toContainText("Password");
});

test("a username someone has is said under the field", async ({ page }) => {
  const kim = person();
  await added(page, kim);
  await page.goto("/settings/users");
  await page.getByRole("button", { name: "New User" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Username").fill(kim.username.toUpperCase());
  await dialog.getByLabel("Display name").fill("Someone else");
  await dialog.getByRole("button", { name: "Create User" }).click();
  await expect(dialog.getByText(/Another User already has the username/)).toBeVisible();
  await expect(dialog.getByLabel("Display name")).toHaveValue("Someone else");
});

test("a reset password stops the old one", async ({ page, playwright }) => {
  const kim = person();
  const { password } = await added(page, kim);
  const api = await playwright.request.newContext({ baseURL: new URL(page.url()).origin });
  expect((await tryPassword(api, kim.username, password, "a rather long one")).status).toBe(200);
  await page.reload();

  await page.getByRole("button", { name: "Reset password" }).click();
  const asked = page.getByRole("alertdialog");
  await expect(asked).toContainText("signed out everywhere, but their API tokens go on working");
  await asked.getByRole("button", { name: "Reset password" }).click();
  const dialog = page.getByRole("dialog", { name: `${kim.name} has a new password` });
  const next = (await dialog.getByText(/^[a-z0-9]{4}(-[a-z0-9]{4})+$/).textContent()) ?? "";
  await dialog.getByRole("button", { name: "Done" }).click();
  await expect(page.getByText(/^Works until/)).toBeVisible();

  expect((await api.get("/api/me")).status()).toBe(401);
  expect((await tryPassword(api, kim.username, "a rather long one")).body.code).toBe("wrong_password");
  expect((await tryPassword(api, kim.username, next, "another long one")).status).toBe(200);
  await api.dispose();
});

test("someone from the provider is given a password, and their name stays the provider's", async ({ page, playwright }) => {
  // The dev sign-in makes them as the provider would.
  const kim = person();
  const theirs = await playwright.request.newContext({ baseURL: process.env.DISCURATOR_API ?? "http://127.0.0.1:8080" });
  const login = await theirs.post("/api/auth/dev-login", {
    data: { subject: kim.username, name: kim.name, is_admin: false },
  });
  expect(login.ok()).toBe(true);
  const { id } = (await (await theirs.get("/api/me")).json()) as { id: number };
  await theirs.dispose();

  await page.goto(`/settings/users/${id}`);
  // Said above the cards, with what is left to do here.
  await expect(page.getByRole("note")).toContainText("decides their name and email address");
  await expect(page.getByRole("note")).toContainText("make them an Administrator");
  await expect(page.getByRole("button", { name: "Edit" })).toHaveCount(0);
  await page.getByRole("button", { name: "Set a password" }).click();
  await page.getByRole("dialog").getByLabel("Username").fill(kim.username);
  await page.getByRole("dialog").getByRole("button", { name: "Set password" }).click();
  await page
    .getByRole("dialog", { name: `${kim.name} has a password` })
    .getByRole("button", { name: "Done" })
    .click();
  await expect(page.getByRole("button", { name: "Reset password" })).toBeVisible();
  await expect(page.getByRole("note")).toContainText("Their password is Discurator's own");
});

test("someone is disabled, and enabled again", async ({ page, isMobile, playwright }) => {
  const kim = person();
  const { password } = await added(page, kim);
  const api = await playwright.request.newContext({ baseURL: new URL(page.url()).origin });
  expect((await tryPassword(api, kim.username, password, "a rather long one")).status).toBe(200);

  await press(page, isMobile, "Disable");
  const asked = page.getByRole("alertdialog");
  await expect(asked).toContainText("Everything they own stays");
  await asked.getByRole("button", { name: "Disable User" }).click();
  await expect(asked).toHaveCount(0);
  await expect(badge(page, "Disabled")).toBeVisible();
  expect((await api.get("/api/me")).status()).toBe(401);
  expect((await tryPassword(api, kim.username, "a rather long one")).status).not.toBe(200);

  await page.getByRole("button", { name: "Enable" }).click();
  await expect(page.getByText(`${kim.name} can sign in again`)).toBeVisible();
  await expect(page.getByRole("button", { name: "Enable" })).toHaveCount(0);
  expect((await tryPassword(api, kim.username, "a rather long one")).status).toBe(200);
  await api.dispose();
});

test("someone is made an Administrator, and no longer one", async ({ page, isMobile }) => {
  // Another Administrator who can sign in: the dev sign-in's have no way in
  // that counts, and the last one who has can't be taken away.
  const { username, name } = person();
  const other = await page.request.post("/api/users", { data: { username, name } });
  const { user } = (await other.json()) as { user: { id: number } };
  expect((await page.request.patch(`/api/users/${user.id}`, { data: { is_admin: true } })).ok()).toBe(true);

  await added(page, person());
  await press(page, isMobile, "Make Administrator");
  const asked = page.getByRole("alertdialog");
  await expect(asked).toContainText("sees, changes and shares every Collection");
  await asked.getByRole("button", { name: "Make Administrator" }).click();
  await expect(asked).toHaveCount(0);
  await expect(badge(page, "Administrator")).toBeVisible();

  await press(page, isMobile, "Remove as Administrator");
  await asked.getByRole("button", { name: "Remove as Administrator" }).click();
  await expect(asked).toHaveCount(0);
  await expect(page.getByText("No", { exact: true })).toBeVisible();
});

test("someone who owns a Collection can't be deleted until it's given away", async ({ page, isMobile, playwright }) => {
  const kim = person();
  const { id, password } = await added(page, kim);
  const api = await playwright.request.newContext({ baseURL: new URL(page.url()).origin });
  expect((await tryPassword(api, kim.username, password, "a rather long one")).status).toBe(200);
  const collection = `${kim.name}'s CDs`;
  const made = await api.post("/api/collections", { data: { name: collection } });
  expect(made.status()).toBe(201);
  const { id: collectionId } = (await made.json()) as { id: number };
  await api.dispose();
  await page.reload();
  await expect(page.getByRole("list", { name: `${kim.name}'s Collections` })).toContainText(collection);

  await press(page, isMobile, "Delete", "Delete User");
  const refused = page.getByRole("dialog", { name: `${kim.name} can't be deleted yet` });
  await expect(refused.getByRole("button", { name: /^Delete/ })).toHaveCount(0);
  await refused.getByRole("link", { name: "Change owner" }).click();
  await expect(page).toHaveURL(new RegExp(`/collections/${collectionId}`));
  await expect(page.getByLabel("Owner")).toBeVisible();

  // Given away, or here gone, nothing is in the way.
  expect((await page.request.delete(`/api/collections/${collectionId}`)).ok()).toBe(true);
  await page.goto(`/settings/users/${id}`);
  await expect(page.getByText("They own none.")).toBeVisible();
  await press(page, isMobile, "Delete", "Delete User");
  await expect(page.getByRole("alertdialog")).toContainText("This can't be undone");
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete User" }).click();
  await expect(page).toHaveURL(/\/settings\/users$/);
  await page.getByLabel("Filter Users").fill(kim.name);
  await expect(page.getByText("No Users match")).toBeVisible();
});

test("the list is filtered and sorted, and a row's menu asks what the page does", async ({ page, isMobile }) => {
  const stamp = unique();
  const ada = { username: `ada-${stamp}`, name: `Ada ${stamp}` };
  const pat = { username: `pat-${stamp}`, name: `Pat ${stamp}` };
  const { id } = await added(page, ada);
  await added(page, pat);
  await page.goto("/settings/users");
  await page.getByLabel("Filter Users").fill(stamp);
  const names = page.getByRole("main").getByRole("link", { name: stamp });
  await expect(names).toHaveText([ada.name, pat.name]);

  if (isMobile) await page.getByRole("button", { name: /^Sort/ }).click();
  else await page.getByRole("columnheader", { name: /^User/ }).getByRole("button").click();
  await page.getByRole("menuitemradio", { name: "Name, Z–A", exact: true }).click();
  await expect(names).toHaveText([pat.name, ada.name]);
  await expect(page).toHaveURL(/sort=name&order=desc/);

  await rowOf(page, isMobile, ada.name).getByRole("button", { name: /^More actions/ }).click();
  await page.getByRole("menuitem", { name: "Disable" }).click();
  const asked = page.getByRole("alertdialog");
  await expect(asked).toContainText(`Disable ${ada.name}?`);
  await asked.getByRole("button", { name: "Cancel" }).click();
  await expect(asked).toHaveCount(0);
  expect((await page.request.patch(`/api/users/${id}`, { data: { disabled: true } })).ok()).toBe(true);
  await page.reload();

  await page.getByRole("button", { name: /^Filters/ }).click();
  await page.getByRole("checkbox", { name: /^Disabled/ }).click();
  await page.keyboard.press("Escape");
  await expect(names).toHaveText([ada.name]);
  await expect(page).toHaveURL(/state=/);
});

test("a User's name and email address are changed", async ({ page }) => {
  const kim = person();
  await added(page, kim);
  await page.getByRole("button", { name: "Edit" }).click();
  await page.getByLabel("Display name").fill(`${kim.name} Sato`);
  await page.getByLabel(/^Email address/).fill("kim@example.org");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByRole("heading", { level: 1, name: `${kim.name} Sato` })).toBeVisible();
  await expect(page.getByText("kim@example.org")).toBeVisible();
});

// The other workers' Users are Administrators too, so who else there is, is
// made up.
test("what can't be done to the last Administrator, or to one from the provider's group, says why", async ({ page, isMobile }) => {
  const { id } = await added(page, person());
  const user = (await (await page.request.get(`/api/users/${id}`)).json()) as Record<string, unknown>;
  let shown: Record<string, unknown> = { ...user, is_admin: true, promoted: true };
  await page.route(`**/api/users/${id}`, (route) => route.fulfill({ json: shown }));
  await page.route("**/api/users/managed", (route) => route.fulfill({ json: [shown] }));
  const refused = async (action: string, inMenu: string, why: RegExp) => {
    if (isMobile) {
      await page.getByRole("button", { name: "More actions" }).click();
      const item = page.getByRole("menuitem", { name: inMenu });
      await expect(item).toBeDisabled();
      await expect(item).toContainText(why);
      await page.keyboard.press("Escape");
    } else {
      const button = page.getByRole("button", { name: action, exact: true });
      await expect(button).toBeDisabled();
      // Not by hovering: a pointer that jumps from one tooltip to the next opens none.
      await button.focus();
      await expect(page.getByRole("tooltip").filter({ hasText: why })).toBeVisible();
    }
  };
  await page.reload();
  await refused("Remove as Administrator", "Remove as Administrator", /The last Administrator who can sign in/);
  await refused("Disable", "Disable", /The last Administrator who can sign in/);
  await refused("Delete", "Delete User", /The last Administrator who can sign in/);

  shown = { ...shown, promoted: false, admin_from_group: true };
  await page.reload();
  await refused("Remove as Administrator", "Remove as Administrator", /admin group/);
});

test("someone who isn't an Administrator has no Users to see", async ({ page, isMobile, smoker }) => {
  await signIn(page, `${smoker.name} member`, { admin: false });
  await page.goto(isMobile ? "/settings" : "/settings/preferences");
  await expect(page.getByRole("link", { name: /^MCP server/ })).toBeVisible();
  await expect(page.getByRole("link", { name: /^Users/ })).toHaveCount(0);
  await page.goto("/settings/users");
  await expect(page.getByTestId("admin-notice")).toContainText("Only an Administrator can see and manage Users.");
  await expect(page.getByLabel("Filter Users")).toHaveCount(0);
});
