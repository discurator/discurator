import type { Page } from "@playwright/test";

import { expect, listRows, test } from "./support";

// Deleting several Copies, Releases or Artists from their lists (#1304): the
// question says which of the picked can't be deleted before its button is
// pressed, and one Undo in the History brings the others back.

// A Release without Copies is in no Collection.
test.use({ scope: "all" });

async function post<T = { id: number }>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

const stamped = () => `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;

async function makeRelease(page: Page, title: string): Promise<number> {
  const artist = await post(page, "/api/artists", { name: { original: `${title} Artist`, variants: [] } });
  const release = await post(page, "/api/releases", {
    title: { original: title, variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
  });
  return release.id;
}

/** Pick the rows of `names`, each once it can be, and answer the picks bar. */
async function pick(page: Page, names: string[]) {
  for (const name of names) await page.getByRole("checkbox", { name: `Pick ${name}`, exact: true }).click();
  const picks = page.getByRole("region", { name: "Picks" });
  await expect(picks).toContainText(`${names.length} picked`);
  return picks;
}

/** Undo this User's newest Change set, as its Undo in the History does. */
async function undoNewest(page: Page) {
  const me = (await (await page.request.get("/api/me")).json()) as { id: number };
  const { change_sets: sets } = (await (await page.request.get(`/api/change-sets?user_id=${me.id}&limit=1`)).json()) as {
    change_sets: { id: number }[];
  };
  await post(page, `/api/change-sets/${sets[0].id}/undo`, undefined);
}

test("picked Copies are deleted together, and one Undo brings them back", async ({ page, isMobile, smoker }) => {
  const stamp = stamped();
  const titles = ["Alpha", "Bravo", "Charlie"].map((name) => `${name} ${stamp}`);
  for (const title of titles) {
    await post(page, "/api/copies", { release_id: await makeRelease(page, title), collection_id: smoker.collection.id });
  }
  await page.goto(`/browse?view=table&q=${stamp}`);
  const rows = listRows(page, isMobile, "Copies");
  await expect(rows).toHaveCount(3);
  const picks = await pick(page, titles.slice(0, 2));
  await picks.getByRole("button", { name: "Delete 2 Copies" }).click();
  const question = page.getByRole("alertdialog", { name: "Delete 2 Copies?" });
  await expect(question).toContainText("Their Discs and Conditions go with them. The Releases stay.");
  // None is on Discogs, so it doesn't ask about that.
  await expect(question.getByRole("checkbox")).toHaveCount(0);

  // Cancel changes nothing, and leaves them picked.
  await question.getByRole("button", { name: "Cancel" }).click();
  await expect(question).toHaveCount(0);
  await expect(picks).toContainText("2 picked");

  await picks.getByRole("button", { name: "Delete 2 Copies" }).click();
  await question.getByRole("button", { name: "Delete 2 Copies" }).click();
  await expect(page.getByText("Deleted 2 Copies", { exact: true })).toBeVisible();
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText(titles[2]);
  await expect(picks).toHaveCount(0);

  await undoNewest(page);
  await expect(rows).toHaveCount(3);
});

test("Copies that can't be deleted are named with why, and asked again for Discogs", async ({ page, isMobile, smoker }) => {
  const stamp = stamped();
  const titles = ["Ripped", "Free", "Item"].map((name) => `${name} ${stamp}`);
  for (const title of titles) {
    await post(page, "/api/copies", { release_id: await makeRelease(page, title), collection_id: smoker.collection.id });
  }
  // A Rip takes an Agent and Discogs an account, so what the server says of them is mocked.
  type Listed = { id: number; collection_id: number; release: { title: { original: string } } };
  const listed = new Map<string, Listed>();
  await page.route("**/api/copies?**", async (route) => {
    const response = await route.fetch();
    const json = (await response.json()) as { copies: Listed[] };
    for (const copy of json.copies) listed.set(copy.release.title.original, copy);
    json.copies = json.copies.map((copy) =>
      copy.release.title.original === titles[2] ? { ...copy, discogs_instance_id: 4242 } : copy,
    );
    await route.fulfill({ response, json });
  });
  await page.route("**/api/collections", async (route) => {
    const response = await route.fetch();
    const json = (await response.json()) as { id: number }[];
    await route.fulfill({ response, json: json.map((c) => ({ ...c, discogs_username: "smoke-user" })) });
  });
  const asked: { copy_ids: number[]; dry_run?: boolean; remove_from_discogs?: boolean }[] = [];
  await page.route("**/api/copies/delete", (route) => {
    const body = route.request().postDataJSON() as (typeof asked)[number];
    asked.push(body);
    const kept = [
      { title: titles[0], reason: "has_rips" },
      ...(body.remove_from_discogs ? [{ title: titles[2], reason: "being_pushed" }] : []),
    ]
      .map(({ title, reason }) => ({ ...listed.get(title)!, reason, message: "" }))
      .filter(({ id }) => body.copy_ids.includes(id));
    return route.fulfill({
      json: { deleted: body.copy_ids.filter((id) => !kept.some((copy) => copy.id === id)), kept },
    });
  });

  await page.goto(`/browse?view=table&q=${stamp}`);
  await expect(listRows(page, isMobile, "Copies")).toHaveCount(3);
  const picks = await pick(page, titles);
  await picks.getByRole("button", { name: "Delete 3 Copies" }).click();
  const question = page.getByRole("alertdialog");
  await expect(question.getByRole("heading", { name: "Delete 2 Copies?" })).toBeVisible();
  await expect(question).toContainText("1 of the 3 Copies can't be deleted and stays as it is");
  await expect(question).toContainText(`With Rips, which are kept as history: ${titles[0]}`);

  // On Discogs too: off to begin with, and another question for the server.
  const discogs = question.getByRole("checkbox", { name: /^Also remove (it|them) from the Discogs collection$/ });
  await expect(discogs).not.toBeChecked();
  await expect(question).toContainText("1 Copy is an item there. Otherwise it stays.");
  await discogs.click();
  await expect(question.getByRole("heading", { name: "Delete 1 Copy?" })).toBeVisible();
  await expect(question).toContainText("2 of the 3 Copies can't be deleted and stay as they are");
  await expect(question).toContainText(`try again in a moment: ${titles[2]}`);
  expect(asked.at(-1)).toMatchObject({ dry_run: true, remove_from_discogs: true });

  await question.getByRole("button", { name: "Delete 1 Copy" }).click();
  await expect(page.getByText("Deleted 1 Copy", { exact: true })).toBeVisible();
  expect(asked.at(-1)).toEqual({
    copy_ids: [listed.get(titles[1])!.id],
    dry_run: false,
    remove_from_discogs: true,
  });
});

test("picked Releases are deleted, but not those with Copies", async ({ page, isMobile, smoker }) => {
  const stamp = stamped();
  const titles = ["Kept", "Spare", "Stray"].map((name) => `${name} ${stamp}`);
  const ids: number[] = [];
  for (const title of titles) ids.push(await makeRelease(page, title));
  await post(page, "/api/copies", { release_id: ids[0], collection_id: smoker.collection.id });

  await page.goto(`/releases?view=table&q=${stamp}`);
  const rows = listRows(page, isMobile, "Releases");
  await expect(rows).toHaveCount(3);

  // One that can't be deleted, alone: it says why, and there is nothing to press.
  let picks = await pick(page, titles.slice(0, 1));
  await picks.getByRole("button", { name: "Delete 1 Release" }).click();
  const refused = page.getByRole("dialog", { name: "This Release can't be deleted" });
  await expect(refused).toContainText(`With Copies, which have to be deleted first: ${titles[0]}`);
  await expect(refused.getByRole("button", { name: /Delete/ })).toHaveCount(0);
  await refused.getByRole("button", { name: "Close" }).last().click();
  await picks.getByRole("button", { name: "Clear" }).click();

  picks = await pick(page, titles);
  await picks.getByRole("button", { name: "Delete 3 Releases" }).click();
  const question = page.getByRole("alertdialog", { name: "Delete 2 Releases?" });
  await expect(question).toContainText("1 of the 3 Releases can't be deleted and stays as it is");
  await question.getByRole("button", { name: "Delete 2 Releases" }).click();
  await expect(page.getByText("Deleted 2 Releases", { exact: true })).toBeVisible();
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText(titles[0]);

  await undoNewest(page);
  await expect(rows).toHaveCount(3);
});

test("all that match can't be deleted, only what is picked by hand", async ({ page, isMobile }) => {
  await page.goto("/releases?view=table&size=25");
  await expect(listRows(page, isMobile, "Releases")).toHaveCount(25);
  if (isMobile) for (const box of await page.getByRole("checkbox", { name: /^Pick / }).all()) await box.click();
  else await page.getByRole("checkbox", { name: "Pick every row on this page" }).click();
  const picks = page.getByRole("region", { name: "Picks" });
  await expect(picks.getByRole("button", { name: "Delete 25 Releases" })).toBeEnabled();
  await picks.getByRole("button", { name: /^Select all/ }).click();
  await expect(picks.getByRole("button", { name: "Delete Releases" })).toBeDisabled();
});

test("picked Artists are deleted from the usual list, but not those something credits", async ({ page, isMobile }) => {
  const stamp = stamped();
  const title = `Credits ${stamp}`;
  await makeRelease(page, title);
  await page.goto(`/artists?q=${stamp}`);
  await expect(listRows(page, isMobile, "Artists")).toHaveCount(1);
  const picks = await pick(page, [`${title} Artist`]);
  await picks.getByRole("button", { name: "Delete 1 Artist" }).click();
  const refused = page.getByRole("dialog", { name: "This Artist can't be deleted" });
  await expect(refused).toContainText(`Credited on a Release or a Track: ${title} Artist`);
});
