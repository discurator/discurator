// The user guide's screenshots of a new server: making its first User with
// the Setup code, Settings › Users, and setting up two-factor. take.sh runs
// this on an empty server of its own, and throws the server away afterwards, so
// the code and the key in the pictures open nothing.

import { readFileSync } from "node:fs";

import { expect, test } from "@playwright/test";

import { json, post } from "../demo/agent";
import { shot } from "./shot";

type Added = { user: { id: number }; temporary_password: string };

const password = "a-throwaway-password";

test("a new server", async ({ page, playwright, baseURL }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  // As a release answers, which has no dev sign-in to offer.
  await page.route("**/api/auth/dev-login", (route) => route.fulfill({ status: 404 }));
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Set up Discurator" })).toBeVisible();
  const code = /with this Setup code: (\S+)/.exec(readFileSync(process.env.DEMO_SERVER_LOG!, "utf8"))![1];
  await page.getByLabel("Setup code").fill(code);
  await page.getByLabel("Username").fill("aino");
  await page.getByLabel("Name", { exact: true }).fill("Aino");
  await page.getByLabel("Password", { exact: true }).fill(password);
  await page.getByLabel("Password again").fill(password);
  await shot(page, "first-start");
  await page.getByRole("button", { name: "Set up Discurator" }).click();
  await expect(page.getByRole("button", { name: /Aino/ })).toBeVisible();

  // Mika has signed in, Juno hasn't yet, and Noor had a User for a while.
  for (const name of ["Mika", "Juno", "Noor"]) {
    const username = name.toLowerCase();
    const { user, temporary_password } = await post<Added>(page.request, "/api/users", { username, name });
    if (name === "Juno") continue;
    const theirs = await playwright.request.newContext({ baseURL });
    await post(theirs, "/api/auth/password", { username, password: temporary_password, new_password: password });
    await theirs.dispose();
    if (name === "Noor") {
      const disabled = await page.request.patch(`/api/users/${user.id}`, { data: { disabled: true } });
      expect(disabled.ok(), await disabled.text()).toBe(true);
    }
  }
  expect(await json<unknown[]>(page.request, "/api/users/managed")).toHaveLength(4);
  await page.goto("/settings/users");
  await expect(page.getByText("Noor").first()).toBeVisible();
  await shot(page, "users");

  await page.goto("/settings/security");
  await page.getByRole("button", { name: "Set up two-factor" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Password", { exact: true }).fill(password);
  await dialog.getByRole("button", { name: "Next" }).click();
  await expect(dialog.getByRole("img", { name: /QR code/ })).toBeVisible();
  await shot(page, "two-factor");
});
