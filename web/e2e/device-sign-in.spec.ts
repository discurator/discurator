// Signing in the Mac app (#588): the start route sends the browser to the
// consent page, Allow hands the app's redirect a code, the code and its
// verifier make a Device token, which Settings lists under Devices and
// revokes. Signed out, the page signs in first and comes back; Cancel
// sends the app `error=access_denied`.

import type { Page } from "@playwright/test";

import { expect, test, waitFor } from "./support";

const verifier = `a-verifier-only-the-app-knows-${"x".repeat(40)}`;
const redirect = "discurator://signed-in";

/** The S256 challenge of `verifier`, worked out in the page. */
async function challenge(page: Page): Promise<string> {
  // A string, since the specs are type-checked without the DOM's types.
  return page.evaluate(`(async () => {
    const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(${JSON.stringify(verifier)}));
    return btoa(String.fromCharCode(...new Uint8Array(digest))).replace(/\\+/g, "-").replace(/\\//g, "_").replace(/=+$/, "");
  })()`);
}

async function start(page: Page, device: string) {
  await page.goto("/sign-in");
  const query = new URLSearchParams({
    code_challenge: await challenge(page),
    redirect_uri: redirect,
    device,
    state: "the app's state",
  });
  await page.goto(`/api/auth/device/start?${query}`);
}

const unique = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

test("the Mac app signs in for a Device token, which Settings lists and revokes", async ({
  page,
  playwright,
  smoker,
}) => {
  const device = `Mac ${unique()}`;
  await start(page, device);
  await expect(page).toHaveURL(/\/device-sign-in\?/);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(
    `Sign in the Mac app on ${device} as ${smoker.name}?`,
  );

  const allowed = page.waitForResponse((response) => response.url().endsWith("/api/auth/device/allow"));
  await page.getByRole("button", { name: "Allow" }).click();
  const answer = await waitFor("the allow answered", allowed);
  expect(answer.status()).toBe(200);
  const back = new URL(((await answer.json()) as { redirect_to: string }).redirect_to);
  expect(`${back.protocol}//${back.host}`).toBe(redirect);
  expect(back.searchParams.get("state")).toBe("the app's state");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Back to the Mac app");

  // The app's part: exchange the code, without the browser's cookies.
  const app = await playwright.request.newContext({ baseURL: new URL(page.url()).origin });
  const exchanged = await app.post("/api/auth/device/token", {
    data: { code: back.searchParams.get("code"), code_verifier: verifier },
  });
  expect(exchanged.status()).toBe(201);
  const { token } = (await exchanged.json()) as { token: string };
  expect(token).toMatch(/^dsd_/);
  const asApp = { headers: { Authorization: `Bearer ${token}` } };
  const me = await app.get("/api/me", asApp);
  expect((await me.json()).name).toBe(smoker.name);

  await page.goto("/settings/tokens");
  const row = page.getByRole("list", { name: "Devices" }).getByRole("listitem").filter({ hasText: device });
  await expect(row).toContainText(`Mac app on ${device}`);
  await expect(row).toContainText("Device token");
  await row.getByRole("button", { name: "Revoke" }).click();
  const revoked = page.waitForResponse(
    (response) => response.request().method() === "DELETE" && /\/api\/me\/tokens\/\d+$/.test(response.url()),
  );
  await page.getByRole("alertdialog").getByRole("button", { name: "Revoke token" }).click();
  expect((await waitFor("the revoke answered", revoked)).ok()).toBe(true);
  await expect(row).toHaveCount(0);
  expect((await app.get("/api/me", asApp)).status()).toBe(401);
  await app.dispose();
});

test.describe("signed out", () => {
  test.use({ signedIn: false });

  test("the consent page signs in first, and Cancel issues nothing", async ({ page, smoker }) => {
    const device = `Mac ${unique()}`;
    await start(page, device);
    await expect(page).toHaveURL(/\/sign-in\?/);
    await page.getByLabel("Name", { exact: true }).fill(smoker.name);
    await page.getByRole("button", { name: `Sign in as ${smoker.name}` }).click();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(
      `Sign in the Mac app on ${device} as ${smoker.name}?`,
    );
    let allowed = false;
    page.on("request", (request) => {
      if (request.url().endsWith("/api/auth/device/allow")) allowed = true;
    });
    await page.getByRole("button", { name: "Cancel" }).click();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("Sign-in cancelled");
    expect(allowed).toBe(false);
  });

  test("a password signs in to the consent page too, which goes on to the app", async ({ page, smoker }) => {
    const username = `mac-${unique()}`;
    const admin = { subject: smoker.name.toLowerCase(), name: smoker.name, is_admin: true };
    await page.request.post("/api/auth/dev-login", { data: admin });
    const added = await page.request.post("/api/users", { data: { username, name: "Mac User" } });
    const { temporary_password } = (await added.json()) as { temporary_password: string };
    await page.request.post("/api/auth/logout");

    const device = `Mac ${unique()}`;
    await start(page, device);
    await expect(page).toHaveURL(/\/sign-in\?/);
    await page.getByLabel("Username").fill(username);
    await page.getByLabel("Password", { exact: true }).fill(temporary_password);
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
    await page.getByLabel("New password", { exact: true }).fill("a made-up password");
    await page.getByLabel("New password again").fill("a made-up password");
    await page.getByRole("button", { name: "Save and sign in" }).click();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(`Sign in the Mac app on ${device} as Mac User?`);

    const allowed = page.waitForResponse((response) => response.url().endsWith("/api/auth/device/allow"));
    await page.getByRole("button", { name: "Allow" }).click();
    const { redirect_to } = (await (await waitFor("the allow answered", allowed)).json()) as { redirect_to: string };
    const back = new URL(redirect_to);
    expect(`${back.protocol}//${back.host}`).toBe(redirect);
    expect(back.searchParams.get("code")).toMatch(/^dsc_/);
  });
});
