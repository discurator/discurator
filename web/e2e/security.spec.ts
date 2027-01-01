// Settings › Security (#1337): changing one's own password, for real, and
// connecting and disconnecting the identity provider. The smoke server has no
// provider, so that part is mocked: the provider is stood in for by sending
// the browser straight back, as the server does once it has heard from it.

import type { Page } from "@playwright/test";

import { expect, test } from "./support";

const unique = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

/** Made up, as every password here. */
const ownPassword = "a made-up password";
const nextPassword = "another made-up password";

/** Sign the page in as a new User with a password, whom the worker's User adds. */
async function signInWithPassword(page: Page): Promise<string> {
  const username = `sec-${unique()}`;
  const added = await page.request.post("/api/users", { data: { username, name: `Name of ${username}` } });
  expect(added.status(), await added.text()).toBe(201);
  const { temporary_password } = (await added.json()) as { temporary_password: string };
  await page.request.post("/api/auth/logout");
  const signedIn = await page.request.post("/api/auth/password", {
    data: { username, password: temporary_password, new_password: ownPassword },
  });
  expect(signedIn.ok(), await signedIn.text()).toBe(true);
  return username;
}

/** Whether `password` signs `username` in, in a browser of its own. */
async function signsIn(page: Page, username: string, password: string): Promise<boolean> {
  const other = await page.context().browser()!.newContext({ baseURL: new URL(page.url()).origin });
  const response = await other.request.post("/api/auth/password", { data: { username, password } });
  await other.close();
  return response.ok();
}

type Ways = { provider?: string | null; username: string | null; connected: boolean };

/** A server with an identity provider, and how the User signs in. `ways` can change as the test goes. */
async function mockWays(page: Page, ways: Ways) {
  await page.route("**/api/auth/options", (route) =>
    route.fulfill({
      json: { password: true, identity_provider: { name: ways.provider ?? null }, plain_http: false, setup_needed: false },
    }),
  );
  await page.route("**/api/me", async (route) => {
    const response = await route.fetch();
    const me = (await response.json()) as object;
    await route.fulfill({ json: { ...me, username: ways.username, identity_provider: ways.connected } });
  });
}

const card = (page: Page, title: string) =>
  page.locator("section").filter({ has: page.getByRole("heading", { level: 3, name: title }) });

test("a User changes their password, which signs their other browsers out", async ({ page }) => {
  const username = await signInWithPassword(page);
  const other = await page.context().browser()!.newContext({ baseURL: test.info().project.use.baseURL });
  await other.request.post("/api/auth/password", { data: { username, password: ownPassword } });
  expect((await other.request.get("/api/me")).status()).toBe(200);

  await page.goto("/settings/security");
  await expect(card(page, "Password")).toContainText(username);
  // No provider on this server, and nothing about one.
  await expect(page.getByRole("heading", { level: 3 })).toHaveText(["Password", "Two-factor"]);
  await card(page, "Password").getByRole("button", { name: "Change password" }).click();
  const dialog = page.getByRole("dialog", { name: "Change password" });
  await expect(dialog).toContainText("It signs you out in your other browsers. Your API tokens and the Mac app keep working");
  const current = dialog.getByLabel("Current password");
  await expect(current).toHaveAttribute("autocomplete", "current-password");
  const save = dialog.getByRole("button", { name: "Change password" });

  await current.fill("not the one");
  await dialog.getByLabel("New password", { exact: true }).fill(nextPassword);
  await dialog.getByLabel("New password again").fill(nextPassword);
  await save.click();
  await expect(dialog.getByText("That isn't your current password.")).toBeVisible();
  // Nor can it be the one they have.
  await current.fill(nextPassword);
  await expect(dialog.getByText("That's the one you have. Choose another.")).toBeVisible();
  await current.fill(ownPassword);
  await save.click();
  await expect(page.getByText("Your password is changed, and your other browsers are signed out")).toBeVisible();
  await expect(dialog).toHaveCount(0);

  expect((await page.request.get("/api/me")).status()).toBe(200);
  expect((await other.request.get("/api/me")).status()).toBe(401);
  await other.close();
  expect(await signsIn(page, username, ownPassword)).toBe(false);
  expect(await signsIn(page, username, nextPassword)).toBe(true);
});

test("connecting the identity provider goes there and comes back, and disconnecting asks", async ({ page }) => {
  const ways: Ways = { provider: "Authentik", username: "kim", connected: false };
  await mockWays(page, ways);
  await page.route("**/api/me/identity-provider", (route) => {
    if (route.request().method() === "DELETE") {
      ways.connected = false;
      return route.fulfill({ status: 204 });
    }
    const { return_to } = route.request().postDataJSON() as { return_to: string };
    ways.connected = true;
    return route.fulfill({ json: { redirect_to: `${return_to}?identity_provider=connected` } });
  });

  await page.goto("/settings/security");
  const provider = card(page, "Authentik");
  await provider.getByRole("button", { name: "Connect Authentik" }).click();
  await expect(page.getByText("Connected: you can sign in with Authentik now")).toBeVisible();
  // Said once, then dropped from the URL.
  await expect(page).toHaveURL(/\/settings\/security$/);
  await expect(provider.getByText("Connected", { exact: true })).toBeVisible();

  await provider.getByRole("button", { name: "Disconnect" }).click();
  const confirm = page.getByRole("alertdialog", { name: "Disconnect Authentik?" });
  await expect(confirm).toContainText("You then sign in with only your password.");
  await expect(confirm.getByRole("button", { name: "Cancel" })).toBeVisible();
  await confirm.getByRole("button", { name: "Disconnect" }).click();
  await expect(page.getByText("Disconnected: you sign in with your password from now on")).toBeVisible();
  await expect(provider.getByRole("button", { name: "Connect Authentik" })).toBeVisible();
});

test("a refused connection says why, in the page's own words", async ({ page }) => {
  await mockWays(page, { provider: "Authentik", username: "kim", connected: false });
  const why = {
    another_user: "Another User on this server already signs in with that identity at Authentik.",
    not_allowed: "You aren't in the group at Authentik that may use Discurator.",
    denied: "You said no at Authentik, so nothing was connected.",
    session_ended: "You were signed out, or signed in as someone else, before it was finished.",
    // Any other word, so that a link can't put its own text here.
    "Send your password to Mallory": "Something went wrong at Authentik or on the way back",
  };
  for (const [outcome, says] of Object.entries(why)) {
    await page.goto(`/settings/security?identity_provider=${encodeURIComponent(outcome)}`);
    await expect(page.getByRole("alert").filter({ hasText: "Couldn't connect Authentik" })).toContainText(says);
    await expect(page).toHaveURL(/\/settings\/security$/);
  }
  await expect(page.getByText("Mallory")).toHaveCount(0);
  await expect(card(page, "Authentik").getByRole("button", { name: "Connect Authentik" })).toBeVisible();
});

test("someone with only the provider has no password to change, and can't leave it", async ({ page }) => {
  await mockWays(page, { username: null, connected: true });
  await page.goto("/settings/security");
  await expect(page.getByText("An Administrator can give you one")).toBeVisible();
  // Nor two-factor, which comes after a password.
  await expect(page.getByRole("heading", { level: 3 })).toHaveText(["Single sign-on"]);
  // The provider has no name on this server.
  const provider = card(page, "Single sign-on");
  await expect(provider).toContainText("Your name and email address come from the identity provider.");
  await expect(provider.getByRole("button")).toHaveCount(0);
});
