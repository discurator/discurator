import type { Page } from "@playwright/test";

import { expect, showEveryColumn, type Smoker, test } from "./support";

// A Copy's own photos (#85): uploaded from the Copy's Sheet (full screen on
// phones), captioned in the viewer, counted in Browse, and deleted. The
// server keeps them in its data directory, which CI's smoke server has.

/** A small PNG, made for this test. */
const png = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAABAAAAAMCAIAAADkharWAAAAFUlEQVR4nGM4ESVHEmIY1TCqATsCADH48AFfyXZKAAAAAElFTkSuQmCC",
  "base64",
);

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

/** A Release and a Copy of it in the worker's Collection. */
async function makeCopy(page: Page, smoker: Smoker): Promise<{ stamp: string; copyId: number }> {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const artist = await post<{ id: number }>(page, "/api/artists", {
    name: { original: `Photo Artist ${stamp}`, variants: [] },
  });
  const release = await post<{ id: number }>(page, "/api/releases", {
    title: { original: `Photographed ${stamp}`, variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
    media: [{ position: 1, tracks: [] }],
  });
  const copy = await post<{ id: number }>(page, "/api/copies", {
    release_id: release.id,
    collection_id: smoker.collection.id,
  });
  return { stamp, copyId: copy.id };
}

test("a photo of a Copy is uploaded, captioned, counted and deleted", async ({ page, isMobile, smoker }) => {
  const { stamp, copyId } = await makeCopy(page, smoker);
  await page.goto(`/browse?copy=${copyId}`);
  const photos = page.getByRole("dialog", { name: /^Photographed/ });
  await expect(photos.getByText(/Photos of this Copy alone/)).toBeVisible();

  // "Add photos" opens the file picker; a phone offers its camera there.
  const chooser = page.waitForEvent("filechooser");
  await photos.getByRole("button", { name: /^Add Photos/ }).click();
  await (await chooser).setFiles({ name: "hinge.png", mimeType: "image/png", buffer: png });
  await expect(page.getByText("Photo added")).toBeVisible();
  const thumbnail = photos.getByRole("button", { name: /^Photo 1/ });
  await expect(thumbnail).toBeVisible();
  // Its thumbnail came from the server, not only its placeholder.
  await expect
    .poll(() => thumbnail.locator("img").evaluate((img) => (img as unknown as { naturalWidth: number }).naturalWidth))
    .toBeGreaterThan(0);

  // The viewer captions it.
  await thumbnail.click();
  const viewer = page.getByRole("dialog", { name: /^Photos of/ });
  await viewer.getByRole("textbox", { name: "Caption" }).fill("Crack in the hinge");
  await viewer.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByText("Caption saved")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(photos.getByText("Crack in the hinge")).toBeVisible();

  // Browse counts it, on desktops in the table.
  if (!isMobile) {
    await showEveryColumn(page, "copies");
    await page.goto(`/browse?q=${encodeURIComponent(stamp)}&view=table`);
    const row = page.getByRole("table", { name: "Copies" }).locator("tbody tr").first();
    await expect(row).toContainText("1 Photo");
    await page.goto(`/browse?copy=${copyId}`);
  }

  // And deletes it, once asked twice.
  await thumbnail.click();
  await viewer.getByRole("button", { name: "Delete Photo" }).click();
  await page.getByRole("alertdialog", { name: "Delete this Photo?" }).getByRole("button", { name: "Delete Photo" }).click();
  await expect(page.getByText("Photo deleted")).toBeVisible();
  await expect(thumbnail).toHaveCount(0);
});
