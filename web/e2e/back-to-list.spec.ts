// From an Artist or a Release, back to its list as the User left it (#407):
// the sidebar keeps the list's item active, and the breadcrumb
// (the back button on phones) and the sidebar's list go back to it with its
// filter and page. Arrived some other way, the list opens with the User's
// saved view. Reads the seed, so in every Collection.

import type { Page } from "@playwright/test";

import { expect, listRows, pickFilter, test } from "./support";

test.use({ scope: "all" });

const lists = [
  { name: "Artists", path: "/artists" },
  { name: "Releases", path: "/releases" },
] as const;

/** On phones the sidebar is an off-canvas sheet: open it first. */
async function sidebar(page: Page, isMobile: boolean) {
  if (isMobile) {
    await page.getByRole("button", { name: "Open menu" }).click();
    return page.getByRole("dialog");
  }
  return page.getByRole("complementary", { name: "Sidebar" });
}

for (const list of lists) {
  test(`an item of ${list.name} leads back to the list as it was left`, async ({ page, isMobile }) => {
    const left = new RegExp(`${list.path}\\?(?=.*\\bmusicbrainz=false\\b)(?=.*\\bpage=2\\b)`);
    const item = new RegExp(`${list.path}/\\d+$`);
    const open = async () => {
      await listRows(page, isMobile, list.name).nth(3).getByRole("link").first().click();
      await expect(page).toHaveURL(item);
    };

    await page.goto(list.path);
    await pickFilter(page, "Not linked", "MusicBrainz");
    await expect(page).toHaveURL(/[?&]musicbrainz=false\b/);
    await page.getByRole("button", { name: "Next page" }).click();
    await expect(page).toHaveURL(left);
    await open();

    // The sidebar keeps the list's item active, and goes back to it. Phones
    // have a back button in place of the menu on an item's page.
    if (!isMobile) {
      const side = await sidebar(page, isMobile);
      await expect(side.getByRole("link", { name: list.name, exact: true })).toHaveAttribute("aria-current", "page");
      await side.getByRole("link", { name: list.name, exact: true }).click();
      await expect(page).toHaveURL(left);
      await expect(listRows(page, isMobile, list.name).first()).toBeVisible();
      await open();
    }

    // Back through the breadcrumb, or the back button on phones.
    if (isMobile) {
      await page.getByRole("link", { name: `Back to ${list.name}` }).click();
    } else {
      const crumbs = page.getByRole("navigation", { name: "breadcrumb" });
      await expect(crumbs.getByRole("link", { name: "Browse" })).toHaveCount(0);
      await crumbs.getByRole("link", { name: list.name }).click();
    }
    await expect(page).toHaveURL(left);

    // Arrived some other way (here a reload), the list opens with the saved
    // filter, but not the page, which isn't kept (#384).
    await open();
    await page.reload();
    if (isMobile) await page.getByRole("link", { name: `Back to ${list.name}` }).click();
    else await page.getByRole("navigation", { name: "breadcrumb" }).getByRole("link", { name: list.name }).click();
    await expect(page).toHaveURL(/[?&]musicbrainz=false\b/);
    await expect(page).not.toHaveURL(/[?&]page=/);

    const side = await sidebar(page, isMobile);
    await expect(side.getByRole("link", { name: list.name })).toHaveAttribute("aria-current", "page");
  });
}
