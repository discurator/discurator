// Two-factor (#1339): setting it up in Settings › Security, its step at
// sign-in, turning it off, and an Administrator's reset, with codes the test
// computes. The server needs its secret key for it (docs/agents/web/checks.md).

import type { APIRequestContext, Page } from "@playwright/test";

import { codeFor, wrongCodeFor } from "./authenticator";
import { expect, test } from "./support";

const unique = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

/** Made up, as every password here. */
const ownPassword = "a made-up password";
const nextPassword = "another made-up password";

type Someone = { id: number; username: string; name: string };

/** Someone with a password, whom the page's User, an Administrator, adds, and `api` signed in as them. */
async function someone(page: Page, api: APIRequestContext): Promise<Someone> {
  const username = `two-${unique()}`;
  const name = `Name of ${username}`;
  const added = await page.request.post("/api/users", { data: { username, name } });
  expect(added.status(), await added.text()).toBe(201);
  const { user, temporary_password } = (await added.json()) as { user: { id: number }; temporary_password: string };
  const signedIn = await api.post("/api/auth/password", {
    data: { username, password: temporary_password, new_password: ownPassword },
  });
  expect(signedIn.ok(), await signedIn.text()).toBe(true);
  return { id: user.id, username, name };
}

/** Turn it on for whom `api` is signed in as, and return the secret. This uses the present code. */
async function turnOn(api: APIRequestContext): Promise<string> {
  const offered = await api.post("/api/me/two-factor", { data: { password: ownPassword } });
  expect(offered.ok(), `the smoke server needs DISCURATOR_SECRET_KEY: ${await offered.text()}`).toBe(true);
  const { secret } = (await offered.json()) as { secret: string };
  const confirmed = await api.post("/api/me/two-factor/confirm", { data: { code: codeFor(secret) } });
  expect(confirmed.status(), await confirmed.text()).toBe(204);
  return secret;
}

async function giveCredentials(page: Page, username: string, password: string) {
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Password", { exact: true }).fill(password);
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
}

const card = (page: Page) =>
  page.locator("section").filter({ has: page.getByRole("heading", { level: 3, name: "Two-factor" }) });
const heading = (page: Page) => page.getByRole("heading", { level: 1 });

test("it is set up with the first code, and signing in then takes one", async ({ page, isMobile, playwright, baseURL }) => {
  const other = await playwright.request.newContext({ baseURL });
  const { username } = await someone(page, other);
  await page.request.post("/api/auth/logout");
  await page.request.post("/api/auth/password", { data: { username, password: ownPassword } });

  await page.goto("/settings/security");
  await expect(card(page).getByText("Off", { exact: true })).toBeVisible();
  await card(page).getByRole("button", { name: "Set up two-factor" }).click();
  const dialog = page.getByRole("dialog", { name: "Set up two-factor" });
  const password = dialog.getByLabel("Password");
  await password.fill("not the one");
  await dialog.getByRole("button", { name: "Next" }).click();
  await expect(dialog.getByText("That isn't your password.")).toBeVisible();
  await password.fill(ownPassword);
  await dialog.getByRole("button", { name: "Next" }).click();

  // The secret: a QR code, the key in groups of four, and a link for this device.
  await expect(dialog.getByText("Step 1 of 2")).toBeVisible();
  const key = await dialog.getByText(/^([A-Z2-7]{4} )+[A-Z2-7]{1,4}$/).innerText();
  const link = dialog.getByRole("link", { name: "Open in an authenticator app" });
  await expect(link).toHaveAttribute("href", new RegExp(`^otpauth://totp/.*secret=${key.replaceAll(" ", "")}&`));
  const qr = dialog.getByRole("img", { name: "QR code for an authenticator app" });
  if (isMobile) {
    // A phone can't scan itself.
    await expect(qr).toHaveCount(0);
    await dialog.getByRole("button", { name: "QR code, for another device" }).click();
  }
  await expect(qr).toBeVisible();
  // Only Cancel leaves it.
  await page.keyboard.press("Escape");
  await expect(dialog).toBeVisible();

  await dialog.getByRole("button", { name: "Next" }).click();
  const code = dialog.getByRole("textbox", { name: "Code" });
  await expect(code).toBeFocused();
  await code.fill(wrongCodeFor(key));
  await dialog.getByRole("button", { name: "Turn on" }).click();
  await expect(dialog.getByText("That code is wrong. Enter the one your app shows now.")).toBeVisible();
  await code.fill(codeFor(key));
  await dialog.getByRole("button", { name: "Turn on" }).click();
  await expect(page.getByText("Two-factor is on, and your other browsers are signed out")).toBeVisible();
  await expect(dialog).toHaveCount(0);
  await expect(card(page).getByText("On", { exact: true })).toBeVisible();
  await expect(card(page)).toContainText("an Administrator can reset two-factor for you");
  expect((await page.request.get("/api/me")).status()).toBe(200);
  expect((await other.get("/api/me")).status()).toBe(401);
  await other.dispose();

  // Signing in: the password, then a code, which can have a space in it.
  await page.request.post("/api/auth/logout");
  await page.goto("/sign-in?redirect=/locations");
  await giveCredentials(page, username, ownPassword);
  await expect(heading(page)).toHaveText("Enter your code");
  const field = page.getByRole("textbox", { name: "Code" });
  await expect(field).toBeFocused();
  await expect(field).toHaveAttribute("autocomplete", "one-time-code");
  const verify = page.getByRole("button", { name: "Verify" });
  await field.fill("123");
  await verify.click();
  await expect(page.getByText("Enter all six digits.")).toBeVisible();
  await field.fill(wrongCodeFor(key));
  await verify.click();
  await expect(page.getByText("That code is wrong, or was used already.")).toBeVisible();
  const next = codeFor(key, "next");
  await field.fill(`${next.slice(0, 3)} ${next.slice(3)}`);
  await expect(field).toHaveValue(next);
  await verify.click();
  await expect(heading(page)).toHaveText("Locations");
});

test("leaving the setup forgets the secret, and turning it off takes the password", async ({ page, playwright, baseURL }) => {
  const api = await playwright.request.newContext({ baseURL });
  const { username } = await someone(page, api);
  await api.dispose();
  await page.request.post("/api/auth/logout");
  await page.request.post("/api/auth/password", { data: { username, password: ownPassword } });

  await page.goto("/settings/security");
  await card(page).getByRole("button", { name: "Set up two-factor" }).click();
  const setup = page.getByRole("dialog", { name: "Set up two-factor" });
  await setup.getByLabel("Password").fill(ownPassword);
  await setup.getByRole("button", { name: "Next" }).click();
  await expect(setup.getByText("Step 1 of 2")).toBeVisible();
  await setup.getByRole("button", { name: "Cancel" }).click();
  await expect(setup).toHaveCount(0);
  await expect(card(page).getByText("Off", { exact: true })).toBeVisible();
  await card(page).getByRole("button", { name: "Set up two-factor" }).click();
  await expect(setup.getByLabel("Password")).toHaveValue("");
  await setup.getByRole("button", { name: "Cancel" }).click();

  await turnOn(page.request);
  await page.reload();
  await card(page).getByRole("button", { name: "Turn off" }).click();
  const dialog = page.getByRole("dialog", { name: "Turn off two-factor?" });
  await dialog.getByLabel("Password").fill("not the one");
  await dialog.getByRole("button", { name: "Turn off" }).click();
  await expect(dialog.getByText("That isn't your password.")).toBeVisible();
  await dialog.getByLabel("Password").fill(ownPassword);
  await dialog.getByRole("button", { name: "Turn off" }).click();
  await expect(page.getByText("Two-factor is off", { exact: true })).toBeVisible();
  await expect(card(page).getByText("Off", { exact: true })).toBeVisible();

  await page.request.post("/api/auth/logout");
  expect((await page.request.post("/api/auth/password", { data: { username, password: ownPassword } })).ok()).toBe(true);
});

test("an Administrator resets it for a User who lost their phone", async ({ page, isMobile, playwright, baseURL }) => {
  const api = await playwright.request.newContext({ baseURL });
  const { id, username, name } = await someone(page, api);
  await page.goto(`/settings/users/${id}`);
  await expect(heading(page)).toHaveText(name);
  const fact = page.getByRole("definition").filter({ hasText: /^(On|Off)$/ });
  await expect(fact).toHaveText("Off");
  await expect(page.getByRole("button", { name: "Reset two-factor" })).toHaveCount(0);

  await turnOn(api);
  await page.reload();
  await expect(fact).toHaveText("On");
  if (isMobile) {
    await page.getByRole("button", { name: "More actions" }).click();
    await page.getByRole("menuitem", { name: "Reset two-factor" }).click();
  } else {
    await page.getByRole("button", { name: "Reset two-factor" }).click();
  }
  const asked = page.getByRole("alertdialog", { name: `Reset ${name}'s two-factor?` });
  await expect(asked).toContainText("Their password alone then signs them in");
  await asked.getByRole("button", { name: "Reset two-factor" }).click();
  await expect(asked).toHaveCount(0);
  await expect(fact).toHaveText("Off");
  expect((await api.post("/api/auth/password", { data: { username, password: ownPassword } })).ok()).toBe(true);
  await api.dispose();
});

test("a code that runs out while a new password is chosen is asked for again", async ({ page, playwright, baseURL }) => {
  const api = await playwright.request.newContext({ baseURL });
  const { id, username, name } = await someone(page, api);
  const secret = await turnOn(api);
  await api.dispose();
  // Resetting the password leaves two-factor on.
  const reset = await page.request.post(`/api/users/${id}/password`, { data: {} });
  expect(reset.ok(), await reset.text()).toBe(true);
  const { temporary_password } = (await reset.json()) as { temporary_password: string };
  await page.request.post("/api/auth/logout");

  await page.goto("/sign-in?redirect=/locations");
  await giveCredentials(page, username, temporary_password);
  await expect(heading(page)).toHaveText("Enter your code");
  await page.getByRole("textbox", { name: "Code" }).fill(codeFor(secret, "next"));
  await page.getByRole("button", { name: "Verify" }).click();
  await expect(heading(page)).toHaveText("Choose a new password");

  // As the server answers once the code is too old.
  await page.route(
    "**/api/auth/password",
    (route) => route.fulfill({ status: 403, json: { code: "wrong_password", message: "wrong username or password" } }),
    { times: 1 },
  );
  await page.getByLabel("New password", { exact: true }).fill(nextPassword);
  await page.getByLabel("New password again").fill(nextPassword);
  await page.getByRole("button", { name: "Save and sign in" }).click();
  await expect(heading(page)).toHaveText("Enter your code");
  await expect(page.getByRole("note")).toContainText("Your code ran out");
  await expect(page.getByRole("textbox", { name: "Code" })).toHaveValue("");
  // It was never used, so it still works, with the password chosen before.
  await page.getByRole("textbox", { name: "Code" }).fill(codeFor(secret, "next"));
  await page.getByRole("button", { name: "Verify" }).click();
  await expect(heading(page)).toHaveText("Locations");
  expect(((await (await page.request.get("/api/me")).json()) as { name: string }).name).toBe(name);

  // Someone else can leave the step.
  await page.request.post("/api/auth/logout");
  await page.goto("/sign-in");
  await giveCredentials(page, username, nextPassword);
  await expect(heading(page)).toHaveText("Enter your code");
  await page.getByRole("button", { name: "Sign in as someone else" }).click();
  await expect(page.getByLabel("Username")).toHaveValue("");
});

test("without the server's secret key it says who must set one", async ({ page }) => {
  let on = false;
  await page.route("**/api/me", async (route) => {
    const me = (await (await route.fetch()).json()) as object;
    await route.fulfill({ json: { ...me, username: "kim", two_factor: on, two_factor_available: false } });
  });
  await page.goto("/settings/security");
  await expect(card(page).getByRole("note")).toContainText("Whoever runs the server must set one first.");
  await expect(card(page).getByRole("button")).toHaveCount(0);

  // On, and the key gone since: they can still turn it off.
  on = true;
  await page.reload();
  await expect(card(page).getByRole("note")).toContainText("you can't sign in with your password");
  await expect(card(page).getByRole("button", { name: "Turn off" })).toBeVisible();
});
