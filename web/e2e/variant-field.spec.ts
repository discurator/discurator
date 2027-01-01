
import { expect, test } from "./support";

// The Variant field's helper line: "You see: …" for the saved Text, and
// "You'll see: …" for a draft that would show another form, as the server
// resolves it (`POST /api/texts/preview`). The worker's User prefers
// romanised Japanese here, so the line has something to change.

test.beforeEach(async ({ page }) => {
  const prefs = await page.request.patch("/api/me/preferences", { data: { display_variants: ["ja-Latn"] } });
  expect(prefs.ok()).toBe(true);
});

test("the helper line follows the draft before it is saved", async ({ page, isMobile }) => {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const artist = await page.request.post("/api/artists", {
    data: { name: { original: `Variant Artist ${stamp}`, variants: [] } },
  });
  const release = await page.request.post("/api/releases", {
    data: {
      title: { original: "灯台", variants: [{ tag: "ja-Latn", value: "Tōdai" }] },
      artist_credit: { entries: [{ artist_id: (await artist.json()).id }] },
      media: [{ position: 1, tracks: [{ position: 1, title: { original: "Kaze", variants: [] } }] }],
    },
  });
  expect(release.ok(), await release.text()).toBe(true);
  await page.goto(`/releases/${(await release.json()).id}`);

  await page.getByRole("button", { name: "Edit Details" }).click();
  // On phones the fields are in a Sheet.
  const details = page.getByRole(isMobile ? "dialog" : "form", { name: "Details" });
  const line = details.getByText(/^You('ll)? see:/);
  await expect(line).toHaveText("You see: Tōdai (ja-Latn)");

  // Without the romanisation, the Original.
  await details.getByRole("button", { name: "Remove Title, Variant 1" }).click();
  await expect(line).toHaveText("You'll see: 灯台");

  // A Variant this User doesn't prefer changes nothing.
  await details.getByRole("button", { name: "Add Variant" }).click();
  await details.getByRole("combobox", { name: "Title, Variant 1" }).click();
  await page.getByPlaceholder("Type a tag…").fill("en");
  await page.getByRole("option", { name: "en", exact: true }).click();
  // Closed before the next one opens, or both have the tag search.
  await expect(page.getByPlaceholder("Type a tag…")).toBeHidden();
  await details.getByLabel("Title in Variant 1").fill("Lighthouse");
  await expect(line).toHaveText("You'll see: 灯台");

  // Another romanisation is what they'll see, and see after saving.
  await details.getByRole("button", { name: "Add Variant" }).click();
  await details.getByRole("combobox", { name: "Title, Variant 2" }).click();
  await page.getByPlaceholder("Type a tag…").fill("ja-Latn");
  await page.getByRole("option", { name: "ja-Latn", exact: true }).click();
  await details.getByLabel("Title in Variant 2").fill("Toudai");
  await expect(line).toHaveText("You'll see: Toudai (ja-Latn)");

  // Back to the saved form: "You see" again.
  await details.getByLabel("Title in Variant 2").fill("Tōdai");
  await details.getByRole("button", { name: "Remove Title, Variant 1" }).click();
  await expect(line).toHaveText("You see: Tōdai (ja-Latn)");

  await details.getByLabel("Title in Variant 1").fill("Toudai");
  await expect(line).toHaveText("You'll see: Toudai (ja-Latn)");
  await details.getByRole("button", { name: "Save" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Toudai" })).toBeVisible();
});
