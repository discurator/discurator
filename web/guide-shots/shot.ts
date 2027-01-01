// Saving the user guide's screenshots, for the specs beside this file.

import type { Page } from "@playwright/test";

const images = new URL("../../docs/guide/images/", import.meta.url).pathname;

/** Save what `page` shows as `docs/guide/images/<name>.png`. */
export async function shot(page: Page, name: string) {
  // Let popovers, images and skeletons settle before the picture. (Never
  // "networkidle": the live event stream keeps a request open.)
  await page.waitForTimeout(800);
  await page.screenshot({ path: `${images}${name}.png`, animations: "disabled" });
}
