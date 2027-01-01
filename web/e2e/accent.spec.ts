// The accent colour (#434): a User picks one under Preferences, it applies
// before the first paint on a reload (before the User's preferences have
// loaded), in both themes, and it follows them to another browser.

import type { Page } from "@playwright/test";

import { expect, signIn, test } from "./support";

/** A token as <html> computes it. */
async function token(page: Page, name: string): Promise<string> {
  // A string, since the specs are type-checked without the DOM's types.
  return page.evaluate(`getComputedStyle(document.documentElement).getPropertyValue(${JSON.stringify(name)}).trim()`);
}

/** Pick an accent or a theme and wait until the server has it. */
async function pick(page: Page, label: string) {
  const saved = page.waitForResponse((r) => r.url().endsWith("/api/me/preferences") && r.request().method() === "PATCH");
  await page.getByRole("radio", { name: label }).click();
  expect((await saved).ok()).toBe(true);
}

test("the accent is the User's, in both themes", async ({ page, smoker }) => {
  await page.goto("/settings/preferences");
  const html = page.locator("html");
  // Orange is the default, as the Kit draws it (#1055).
  await expect(html).toHaveAttribute("data-km-accent", "orange");
  await expect.poll(() => token(page, "--km-accent")).toBe("#f37502");

  await pick(page, "Teal");
  await expect(html).toHaveAttribute("data-km-accent", "teal");
  await expect.poll(() => token(page, "--km-accent")).toBe("#00ad9f");
  // Everything that is the accent follows it.
  await expect.poll(() => token(page, "--km-accent-subtle")).toBe("#002824");

  // A reload shows it before the server says so: hold back the User's
  // preferences and look at the page as first painted.
  let answer = () => {};
  const held = new Promise<void>((resolve) => (answer = resolve));
  await page.route("**/api/me", async (route) => {
    await held;
    await route.continue();
  });
  await page.reload({ waitUntil: "domcontentloaded" });
  expect(await page.evaluate("document.documentElement.dataset.kmAccent")).toBe("teal");
  // Let it answer, and every later ask too.
  answer();
  await expect(page.getByRole("radio", { name: "Teal" })).toBeChecked();

  // The light theme has its own teal.
  await pick(page, "Light");
  await expect(html).not.toHaveClass(/\bdark\b/);
  await expect.poll(() => token(page, "--km-accent")).toBe("#007e73");
  await page.reload();
  await expect(html).toHaveAttribute("data-km-accent", "teal");
  await expect.poll(() => token(page, "--km-accent")).toBe("#007e73");

  await pick(page, "Violet");
  await expect.poll(() => token(page, "--km-accent")).toBe("#8658c7");

  // Another browser: nothing remembered, signed in afresh. It starts
  // orange and dark, and takes the User's accent and theme from the server. (In this context,
  // since closing a second one can hang in CI.)
  await page.evaluate("localStorage.clear()");
  await page.context().clearCookies();
  await signIn(page, smoker.name);
  await page.goto("/settings/preferences");
  await expect(html).toHaveAttribute("data-km-accent", "violet");
  await expect(html).not.toHaveClass(/\bdark\b/);
  await expect.poll(() => token(page, "--km-accent")).toBe("#8658c7");
  await pick(page, "Dark");
  await expect.poll(() => token(page, "--km-accent")).toBe("#b280ff");
  await expect(page.getByRole("radio", { name: "Violet" })).toBeChecked();
});
