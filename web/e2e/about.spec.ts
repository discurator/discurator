import type { Page } from "@playwright/test";

import { expect, test } from "./support";

// About Discurator (#728): opened from the User menu, it shows the mark, the
// server's and the API's versions (`GET /api/version`, #773), the copyright
// and licence, and the project's links.

async function sidebar(page: Page, isMobile: boolean) {
  if (isMobile) {
    await page.getByRole("button", { name: "Open menu" }).click();
    return page.getByRole("dialog");
  }
  return page.getByRole("complementary", { name: "Sidebar" });
}

test("About shows the mark, the version, the licence and the links", async ({ page, isMobile, request }) => {
  const health = (await (await request.get("/healthz")).json()) as { version: string };
  const versions = (await (await request.get("/api/version")).json()) as { version: string; api_version: string };
  expect(versions.version).toBe(health.version);
  await page.goto("/");
  const side = await sidebar(page, isMobile);
  await side.getByRole("button", { name: "User menu" }).click();
  await page.getByRole("menuitem", { name: "About Discurator" }).click();

  const about = page.getByRole("dialog", { name: "Discurator" });
  const version = (label: string) =>
    about.getByRole("term").filter({ hasText: label }).locator("xpath=following-sibling::dd[1]");
  await expect(about).toBeVisible();
  await expect(about.getByRole("heading", { name: "Discurator" })).toBeVisible();
  await expect(about.locator("img")).not.toHaveJSProperty("naturalWidth", 0);
  await expect(version("Version")).toHaveText(health.version);
  await expect(version("API")).toHaveText(versions.api_version);
  // The web app's own build shows only when it isn't the server's.
  const web = version("Web app");
  if (await web.count()) await expect(web).not.toHaveText(health.version);
  await expect(about).toContainText(/© 2026(–20\d\d)? The Discurator contributors · MIT License/);
  await expect(about).not.toContainText("GPL");

  await expect(about.getByRole("link", { name: "Website" })).toHaveAttribute("href", "https://discurator.org/");
  await expect(about.getByRole("link", { name: /^Documentation/ })).toHaveAttribute("href", "https://docs.discurator.org/");
  const project = "https://github.com/discurator/discurator";
  await expect(about.getByRole("link", { name: "Source code" })).toHaveAttribute("href", project);
  await expect(about.getByRole("link", { name: "Issues" })).toHaveAttribute("href", `${project}/issues`);
  const notes = /^\d+\.\d+\.\d+$/.test(health.version) ? `${project}/releases/tag/${health.version}` : `${project}/releases`;
  await expect(about.getByRole("link", { name: /^(Release notes for|Releases)/ })).toHaveAttribute("href", notes);
  const docs = about.getByRole("link", { name: "API documentation (OpenAPI)" });
  await expect(docs).toHaveAttribute("href", "/openapi.json");
  expect((await request.get("/openapi.json")).ok()).toBe(true);

  await page.keyboard.press("Escape");
  await expect(about).toBeHidden();
});
