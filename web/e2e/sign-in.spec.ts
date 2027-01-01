// The sign-in page (ADR 0023, #1336): what each server offers, a password
// and what refuses it, a Temporary password that makes way for one's own,
// and setting up a new server. The smoke server has password sign-in and
// Users, so what another server offers is mocked; the passwords are real.

import type { Page } from "@playwright/test";

import { expect, test, waitFor } from "./support";

test.use({ signedIn: false });

const unique = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

/** Made up, as every password here. */
const ownPassword = "a made-up password";

type Offered = { password: boolean; identity_provider?: { name: string | null }; setup_needed?: boolean };

/** What the server says it offers. */
async function offer(page: Page, offered: Offered) {
  await page.route("**/api/auth/options", (route) =>
    route.fulfill({ json: { identity_provider: null, plain_http: false, setup_needed: false, ...offered } }),
  );
}

/** Add a User as `admin`, without signing this page in, and return their Temporary password. */
async function addUser(page: Page, admin: string, username: string): Promise<string> {
  await page.request.post("/api/auth/dev-login", {
    data: { subject: admin.toLowerCase(), name: admin, is_admin: true },
  });
  const added = await page.request.post("/api/users", { data: { username, name: `Name of ${username}` } });
  expect(added.status(), await added.text()).toBe(201);
  await page.request.post("/api/auth/logout");
  return ((await added.json()) as { temporary_password: string }).temporary_password;
}

async function signInAs(page: Page, username: string, password: string) {
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Password", { exact: true }).fill(password);
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
}

const heading = (page: Page) => page.getByRole("heading", { level: 1 });

test.describe("what the server offers", () => {
  test("a password only: the form, ready to type in", async ({ page }) => {
    await page.goto("/sign-in");
    await expect(page.getByLabel("Username")).toBeFocused();
    // What password managers look for.
    await expect(page.getByLabel("Username")).toHaveAttribute("autocomplete", "username");
    await expect(page.getByLabel("Password", { exact: true })).toHaveAttribute("autocomplete", "current-password");
    await expect(page.getByRole("link", { name: /Sign in/ })).toHaveCount(0);
    await expect(page.getByText("or with a password")).toHaveCount(0);

    // Nothing is sent before both are filled in.
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
    await expect(page.getByText("Enter your username.")).toBeVisible();
    await expect(page.getByText("Enter your password.")).toBeVisible();
  });

  test("both: the provider first, then the form", async ({ page }) => {
    await offer(page, { password: true, identity_provider: { name: "Authentik" } });
    await page.goto("/sign-in?redirect=/locations");
    await expect(page.getByRole("link", { name: "Sign in with Authentik" })).toHaveAttribute(
      "href",
      "/api/auth/login?return_to=%2Flocations",
    );
    await expect(page.getByText("or with a password")).toBeVisible();
    await expect(page.getByLabel("Username")).toBeVisible();
    await expect(page.getByLabel("Username")).not.toBeFocused();
  });

  test("the provider only, without a name", async ({ page }) => {
    await offer(page, { password: false, identity_provider: { name: null } });
    await page.goto("/sign-in");
    await expect(page.getByRole("link", { name: "Sign in with single sign-on" })).toBeVisible();
    await expect(page.getByLabel("Username")).toHaveCount(0);
    await expect(page.getByText("or with a password")).toHaveCount(0);
  });
});

test("a wrong password is refused, in words that don't tell whose it is", async ({ page }) => {
  await page.goto("/sign-in");
  await signInAs(page, `nobody-${unique()}`, "not anyone's password");
  const refusal = page.getByRole("alert");
  await expect(refusal).toContainText("The username or the password is wrong.");
  await expect(refusal).toContainText("A Temporary password works for 7 days");
  // Ready for another try.
  await expect(page.getByLabel("Password", { exact: true })).toBeFocused();
  await expect(page).toHaveURL(/\/sign-in$/);
});

test("after too many wrong tries it says how long to wait", async ({ page }) => {
  await page.route("**/api/auth/password", (route) =>
    route.fulfill({
      status: 429,
      headers: { "Retry-After": "32" },
      json: { code: "too_many_tries", message: "too many wrong tries: wait 32 seconds and try again" },
    }),
  );
  await page.goto("/sign-in");
  await signInAs(page, "kim", "one more try");
  await expect(page.getByRole("alert")).toContainText("Too many wrong tries: wait 32 seconds and try again");
});

test("a Temporary password makes way for one's own, which signs in from then on", async ({ page, smoker }) => {
  const username = `temp-${unique()}`;
  const temporary = await addUser(page, smoker.name, username);
  await page.goto("/locations");
  await expect(page).toHaveURL(/\/sign-in\?redirect=%2Flocations$/);
  await signInAs(page, username, temporary);

  await expect(heading(page)).toHaveText("Choose a new password");
  const chosen = page.getByLabel("New password", { exact: true });
  const again = page.getByLabel("New password again");
  await expect(chosen).toBeFocused();
  await expect(chosen).toHaveAttribute("autocomplete", "new-password");
  // The one rule, not the Temporary one again, and twice the same.
  const save = page.getByRole("button", { name: "Save and sign in" });
  await chosen.fill("short");
  await save.click();
  await expect(page.getByText("That's too short.")).toBeVisible();
  await chosen.fill(temporary);
  await expect(page.getByText("That's the Temporary password.")).toBeVisible();
  await chosen.fill(ownPassword);
  await again.fill("another password");
  await save.click();
  await expect(page.getByText("The two aren't the same.")).toBeVisible();
  await again.fill(ownPassword);
  await save.click();

  // Back to where they were going, signed in.
  await expect(page).toHaveURL(/\/locations$/);
  await expect(heading(page)).toHaveText("Locations");
  expect(((await (await page.request.get("/api/me")).json()) as { name: string }).name).toBe(`Name of ${username}`);

  await page.request.post("/api/auth/logout");
  await page.goto("/sign-in?redirect=/locations");
  await signInAs(page, username, ownPassword);
  await expect(page).toHaveURL(/\/locations$/);
});

test("a Temporary password that stops working meanwhile leads back, saying why", async ({ page, smoker }) => {
  const username = `late-${unique()}`;
  const temporary = await addUser(page, smoker.name, username);
  await page.goto("/sign-in");
  await signInAs(page, username, temporary);
  await expect(heading(page)).toHaveText("Choose a new password");

  await page.route("**/api/auth/password", (route) =>
    route.fulfill({ status: 403, json: { code: "wrong_password", message: "wrong username or password" } }),
  );
  await page.getByLabel("New password", { exact: true }).fill(ownPassword);
  await page.getByLabel("New password again").fill(ownPassword);
  await page.getByRole("button", { name: "Save and sign in" }).click();
  await expect(heading(page)).toHaveText("Sign in to Discurator");
  await expect(page.getByRole("alert")).toContainText("The username or the password is wrong.");

  await expect(page.getByLabel("Username")).toHaveValue(username);

  // And someone else can leave that step themselves.
  await page.unroute("**/api/auth/password");
  await signInAs(page, username, temporary);
  await page.getByRole("button", { name: "Sign in as someone else" }).click();
  await expect(heading(page)).toHaveText("Sign in to Discurator");
  await expect(page.getByLabel("Username")).toHaveValue("");
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("a new server leads every page to setting it up, and then goes on", async ({ page, smoker }) => {
  await offer(page, { password: true, setup_needed: true });
  await page.goto("/locations");
  await expect(page).toHaveURL(/\/setup\?redirect=%2Flocations$/);
  await expect(heading(page)).toHaveText("Set up Discurator");
  await expect(page.getByText("docker compose logs server")).toBeVisible();
  await expect(page.getByLabel("Setup code")).toBeFocused();
  await expect(page.getByLabel("Password", { exact: true })).toHaveAttribute("autocomplete", "new-password");

  const answers = [
    { status: 403, json: { code: "wrong_setup_code", message: "wrong Setup code: the server's log has the right one" } },
    { status: 201, json: {} },
  ];
  let sent: unknown;
  await page.route("**/api/auth/setup", async (route) => {
    const answer = answers.shift()!;
    sent = route.request().postDataJSON();
    if (answer.status === 201) {
      // The session it would start.
      await page.request.post("/api/auth/dev-login", { data: { subject: smoker.name.toLowerCase(), name: smoker.name } });
    }
    await route.fulfill(answer);
  });
  await page.getByLabel("Setup code").fill("aaaa-bbbb-cccc-dddd");
  await page.getByLabel("Username").fill("kim");
  await page.getByRole("form", { name: "Set up Discurator" }).getByLabel("Name", { exact: true }).fill("Kim Example");
  await page.getByLabel("Password", { exact: true }).fill(ownPassword);
  await page.getByLabel("Password again").fill(ownPassword);
  const setUp = page.getByRole("button", { name: "Set up Discurator" });
  await setUp.click();
  await expect(page.getByRole("alert")).toContainText("The Setup code is wrong.");
  await expect(page.getByLabel("Setup code")).toBeFocused();

  await page.getByLabel("Setup code").fill("k7m2-x9pq-4rtz-8hwn");
  const answered = page.waitForResponse((response) => response.url().endsWith("/api/auth/setup"));
  await setUp.click();
  await waitFor("the setup answered", answered);
  expect(sent).toEqual({
    setup_code: "k7m2-x9pq-4rtz-8hwn",
    username: "kim",
    name: "Kim Example",
    password: ownPassword,
  });
  await expect(page).toHaveURL(/\/locations$/);
  await expect(heading(page)).toHaveText("Locations");
});

test("a server that has Users doesn't offer to set it up", async ({ page }) => {
  await page.goto("/setup");
  await expect(page).toHaveURL(/\/sign-in$/);
  await expect(page.getByLabel("Username")).toBeVisible();
});
