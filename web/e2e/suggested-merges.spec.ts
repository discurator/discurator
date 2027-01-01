import type { Page } from "@playwright/test";

import { expect, pickFilter, test } from "./support";

// Browse › Artists › Suggested merges (#400). The search asks MusicBrainz,
// which CI can't, so the list is mocked in the browser (`page.route`) with
// two real Artists this test makes; merging them is the real server's
// merge, and dismissing and bringing back are mocked with the list.

test.use({ scope: "all" });

const uuid = () =>
  "xxxxxxxx-xxxx-4xxx-8xxx-xxxxxxxxxxxx".replace(/x/g, () => Math.floor(Math.random() * 16).toString(16));

async function post(page: Page, path: string, data: unknown) {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return response.json();
}

test("a suggested pair merges into the Artist kept, and another is dismissed", async ({ page }) => {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const name = `Lantern Choir ${stamp}`;
  const kept = await post(page, "/api/artists", { name: { original: name, variants: [] }, musicbrainz_id: uuid() });
  const spare = await post(page, "/api/artists", {
    name: { original: name, variants: [] },
    discogs_id: Math.floor(Math.random() * 1e9) + 1,
  });
  await post(page, "/api/releases", {
    title: { original: `Hollow Bells ${stamp}`, variants: [] },
    artist_credit: { entries: [{ artist_id: spare.id }] },
  });
  const other = await post(page, "/api/artists", { name: { original: `Copper Tide ${stamp}`, variants: [] } });
  const otherToo = await post(page, "/api/artists", { name: { original: `The Copper Tide ${stamp}`, variants: [] } });

  const pair = (id: number, kind: "confirmed" | "possible", a: typeof kept, b: typeof kept, releases = [0, 0]) => ({
    id,
    kind,
    artists: [
      { artist: a, releases: releases[0], tracks: 0 },
      { artist: b, releases: releases[1], tracks: 0 },
    ],
    keep_id: a.id,
    found_at: new Date().toISOString(),
  });
  let merges = [pair(1, "confirmed", kept, spare, [0, 1]), pair(2, "possible", other, otherToo)];
  let dismissed: (ReturnType<typeof pair> & { dismissed_at: string })[] = [];
  const search = { state: "finished", started_at: new Date().toISOString(), finished_at: new Date().toISOString(), to_ask: 2, asked: 2, failed: 0, confirmed: 1, possible: 1, error: null };
  await page.route(/\/api\/suggested-merges(\?|$)/, (route) => {
    const those = new URL(route.request().url()).searchParams.get("dismissed") === "true";
    return route.fulfill({ json: { merges: those ? dismissed : merges, dismissed: dismissed.length, search } });
  });
  await page.route("**/api/suggested-merges/2/dismiss", (route) => {
    dismissed = merges.filter((m) => m.id === 2).map((m) => ({ ...m, dismissed_at: new Date().toISOString() }));
    merges = merges.filter((m) => m.id !== 2);
    return route.fulfill({ status: 204 });
  });
  let refusal: string | undefined;
  await page.route("**/api/suggested-merges/2/undismiss", (route) => {
    if (refusal) return route.fulfill({ status: 409, json: { code: "conflict", message: refusal } });
    merges = [...merges, pair(2, "possible", other, otherToo)];
    dismissed = [];
    return route.fulfill({ status: 204 });
  });

  // The header's button, while there are suggestions (#406), and the summary's link.
  await page.goto("/artists");
  await page.getByRole("link", { name: "Review 2 Suggested merges", exact: true }).click();
  await expect(page).toHaveURL(/\/artists\/suggested-merges$/);
  await page.goto("/artists");
  await page.getByRole("link", { name: "2 Suggested merges", exact: true }).click();
  await expect(page).toHaveURL(/\/artists\/suggested-merges$/);
  await expect(page.getByRole("heading", { name: "Suggested merges", level: 1 })).toBeVisible();
  await expect(page.getByText("2 pairs")).toBeVisible();
  await expect(page.getByText("1 confirmed", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Find duplicates" })).toBeVisible();

  // The filter, and the bulk merge's count (cancelled).
  const pairs = page.getByRole("radiogroup", { name: "Artist to keep" });
  const possible = pairs.filter({ hasText: `Copper Tide ${stamp}` });
  const confirmed = pairs.filter({ hasText: name });
  await expect(pairs).toHaveCount(2);
  await pickFilter(page, /^Possible/);
  await expect(possible).toBeVisible();
  await expect(pairs).toHaveCount(1);

  // Dismiss the possible pair, the only one shown.
  await page.getByRole("button", { name: "Dismiss" }).click();
  await expect(possible).toHaveCount(0);
  await expect(page.getByText("1 dismissed")).toBeVisible();
  await page.getByRole("button", { name: "Reset filters" }).first().click();
  await expect(confirmed).toBeVisible();

  // It's under Dismissed, with nothing to merge there, and Bring back suggests it again (#1237).
  await page.getByRole("radio", { name: "Dismissed 1" }).click();
  await expect(page).toHaveURL(/[?&]view=dismissed\b/);
  const twoArtists = page.getByRole("list", { name: "The two Artists" });
  await expect(twoArtists).toContainText(`The Copper Tide ${stamp}`);
  await expect(page.getByText(/^Dismissed .*(now|ago)/)).toBeVisible();
  await expect(page.getByRole("button", { name: /^Merge/ })).toHaveCount(0);
  // The server's reason shows when it can't.
  refusal = "One of its Artists is deleted";
  await page.getByRole("button", { name: "Bring back" }).click();
  await expect(page.getByText(refusal)).toBeVisible();
  refusal = undefined;
  await page.getByRole("button", { name: "Bring back" }).click();
  await expect(page.getByText("Brought back")).toBeVisible();
  await expect(page.getByText("Nothing dismissed")).toBeVisible();
  await page.getByRole("radio", { name: "To review 2" }).click();
  await expect(possible).toBeVisible();
  await page.getByRole("button", { name: "Merge 1 confirmed pair" }).click();
  const confirm = page.getByRole("alertdialog", { name: "Merge 1 confirmed pair?" });
  await expect(confirm).toContainText("The merged Artists are deleted.");
  // The History can undo it (#1219).
  await expect(confirm).not.toContainText("can't be undone");
  await confirm.getByRole("button", { name: "Cancel" }).click();
  await expect(confirm).toHaveCount(0);

  // Merge the confirmed one into the Artist kept, as preselected.
  await expect(confirmed.getByRole("radio", { name }).first()).toBeChecked();
  // Gone from the list once the merge is sent, as the server drops it.
  let sent = 0;
  await page.route(`**/api/artists/${spare.id}/merge`, async (route) => {
    sent += 1;
    merges = merges.filter((m) => m.id !== 1);
    await route.continue();
  });
  // It asks first (#1219), and Cancel changes nothing.
  const ask = page.getByRole("alertdialog", { name: `Merge ${name} into ${name}?` });
  await page.getByRole("button", { name: `Merge into ${name}` }).click();
  await expect(ask).toContainText(`${name} is deleted.`);
  await expect(ask).not.toContainText("can't be undone");
  await ask.getByRole("button", { name: "Cancel" }).click();
  await expect(ask).toHaveCount(0);
  await expect(confirmed).toBeVisible();
  expect(sent).toBe(0);
  await page.getByRole("button", { name: `Merge into ${name}` }).click();
  await ask.getByRole("button", { name: "Merge Artists" }).click();
  await expect(page.getByText(`Merged ${name} into ${name}`)).toBeVisible();
  await expect(confirmed).toHaveCount(0);
  const after = await (await page.request.get(`/api/artists/${kept.id}`)).json();
  expect(after.discogs_id).toBe(spare.discogs_id);
  expect((await page.request.get(`/api/artists/${spare.id}`)).status()).toBe(404);
});
