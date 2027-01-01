// The user guide's screenshots (docs/guide/images/), in Dark Mode, from the
// demo (crates/server/tests/fixtures/demo/): web/guide-shots/take.sh runs
// this, and docs/agents/rewrite/docs-site.md says how. The household is
// invented, and nothing here asks MusicBrainz or Discogs, so every run
// shows the same things. Each test takes the pictures of one chapter
// (docs/guide/using/<chapter>.md), whose image links name the files.

import { type Page, expect, test } from "@playwright/test";

import { DemoAgent, json } from "../demo/agent";
import { type Copy, prefer, release, signIn, startRip } from "../demo/pages";
import { shot } from "./shot";

/** The Release with a Japanese title and a romanised one. */
const japanese = { title: "星や雲", romanised: "Hosi ya Kumo" };

test.beforeEach(async ({ page }) => {
  await signIn(page.request);
  await prefer(page, "dark");
});

test("the catalogue", async ({ page }) => {
  await page.goto("/releases?sort=created_at&order=desc");
  await expect(page.getByText(/^Releases 1–24 of/)).toBeVisible();
  await shot(page, "releases-list");

  const { id } = await release(page.request, japanese.title);
  await page.goto(`/releases/${id}`);
  await expect(page.getByRole("heading", { name: japanese.title })).toBeVisible();
  await expect(page.getByText(japanese.romanised).first()).toBeVisible();
  await shot(page, "release-page");

  await page.goto("/settings/names");
  await page.getByRole("button", { name: /Add a language or script/ }).first().click();
  await page.getByRole("option", { name: /ja-Latn/ }).first().click();
  await expect(page.getByRole("list", { name: "Show names in" }).getByText("ja-Latn")).toBeVisible();
  await page.getByRole("combobox", { name: "Release to preview" }).click();
  await page.getByPlaceholder("Search Releases…").fill(japanese.title);
  await page.getByRole("option", { name: new RegExp(`${japanese.title}|${japanese.romanised}`) }).first().click();
  await expect(page.getByText(japanese.romanised).first()).toBeVisible();
  await shot(page, "names-and-variants");
});

test("linking", async ({ page }) => {
  await page.goto("/suggested-links");
  await page.getByRole("button", { name: /Find missing links/ }).first().click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByText(/Releases and Artists to search/)).toBeVisible();
  await shot(page, "find-missing-links");
});

test("your collection", async ({ page }) => {
  await page.goto("/browse?sort=created_at&order=desc");
  await expect(page.getByText(/^Copies 1–26 of/)).toBeVisible();
  await shot(page, "copies-list");

  // A 2-CD Release, so the panel has a Disc for each.
  const { id } = await release(page.request, "J.S. Bach: Goldberg Variations, BWV 988 (The Open Goldberg Variations)");
  const [copy] = await json<Copy[]>(page.request, `/api/releases/${id}/copies`);
  await page.goto(`/browse?sort=created_at&order=desc&copy=${copy.id}`);
  await expect(page.getByRole("dialog").getByText("Disc 2 Media Condition")).toBeVisible();
  await shot(page, "copy-panel");

  await page.goto("/locations");
  await page.getByText("Living room", { exact: true }).first().click();
  await expect(page.getByText("The Politics of Desire").first()).toBeVisible();
  await shot(page, "locations");

  await page.goto(`/collections/${await collection(page)}`);
  const sharing = page.getByText("Choose who can see this Collection", { exact: false });
  await sharing.scrollIntoViewIfNeeded();
  await expect(sharing).toBeVisible();
  await shot(page, "collection-sharing");
});

test("Discogs", async ({ page }) => {
  await page.goto(`/collections/${await collection(page)}?tab=discogs`);
  await page.getByRole("button", { name: /^Link/ }).first().click();
  await expect(page.getByRole("dialog").getByText(/personal access token/i).first()).toBeVisible();
  await shot(page, "discogs-link");
});

/** Aino's own Collection. */
async function collection(page: Page): Promise<number> {
  const collections = await json<{ id: number; name: string }[]>(page.request, "/api/collections");
  return collections.find((c) => c.name === "Aino's CDs")!.id;
}

test("ripping and Media libraries", async ({ page }) => {
  const agent = await DemoAgent.again(page.request);
  try {
    // One Drive rips, and the other is empty.
    await startRip(page.request, agent, 0, "Waves, Fields & Particles", { finished: 3, pass: "copy", part: 0.4 });
    await page.goto("/ripping");
    await expect(page.getByText("Insert a disc")).toBeVisible();
    await expect(page.getByText(/copy pass/).first()).toBeVisible();
    await shot(page, "ripping-page");

    const [{ id }] = await json<{ id: number }[]>(page.request, "/api/media-libraries");
    await page.goto(`/media-libraries/${id}/scan`);
    await expect(page.getByText("誰もいないのに楽しい").first()).toBeVisible();
    await shot(page, "media-library");
  } finally {
    await agent.disconnect();
  }
});

test("the history, and your account", async ({ page }) => {
  // A change of the web app's own to show: a Release's notes.
  const { id } = await release(page.request, japanese.title);
  await page.goto(`/releases/${id}`);
  await page.getByRole("button", { name: "Edit Notes" }).click();
  const notes = page.getByRole("form", { name: "Notes" });
  await notes.getByRole("textbox").fill("Lent to Mika until the summer.");
  await notes.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText(/Notes saved/).first()).toBeVisible();

  await page.goto("/recent-changes");
  const row = page.getByRole("row").filter({ hasText: japanese.title }).first();
  await expect(row).toBeVisible();
  await shot(page, "recent-changes");

  await row.click();
  await page.getByRole("dialog").getByRole("button", { name: /^Undo/ }).first().click();
  await expect(page.getByRole("dialog").last().getByText(/Puts back/)).toBeVisible();
  await shot(page, "undo-preview");
  await page.keyboard.press("Escape");

  // The MCP server is on, as a server that hands out MCP tokens has it.
  const mcp = await page.request.put("/api/settings", { data: { mcp_enabled: true, mcp_raw_api: false } });
  expect(mcp.ok(), await mcp.text()).toBe(true);
  await page.goto("/settings/tokens");
  await page.getByRole("button", { name: "New token" }).first().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("textbox").first().fill("Claude Code (read-only)");
  await dialog.getByRole("checkbox", { name: /MCP/ }).click();
  await dialog.getByRole("checkbox", { name: /Read-only/ }).click();
  await shot(page, "new-token");
});
