import type { Browser, Page, Route } from "@playwright/test";

import { cardFooter, choose, expect, signIn, test } from "./support";

// Sharing a Collection (#83): its owner hides it from everyone else and
// lets one person see it, who then sees it and its Copy without anything
// to change, while a third person can't find it. The worker's User owns
// it; the others sign in in browsers of their own, named after the worker
// and the test so no other worker meets them.

function stamp(): string {
  return `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
}

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

/** A page in a browser of its own, signed in as `name` (who isn't an Administrator), as wide as this test's. */
async function someoneElse(browser: Browser, name: string): Promise<Page> {
  const project = test.info().project.use;
  const context = await browser.newContext({
    baseURL: project.baseURL,
    viewport: project.viewport,
    isMobile: project.isMobile,
    hasTouch: project.hasTouch,
  });
  const page = await context.newPage();
  await signIn(page, name, { admin: false });
  return page;
}

/**
 * The Collection `id` reads as linked to `smoke-user` in `page`'s browser,
 * with Discogs' side as CI can't have it: an account, a field with an
 * option of its own, a filter, a folder mapping and a finished pull.
 */
async function linkedInTheBrowser(page: Page, id: number) {
  const patch = async (route: Route) => {
    const response = await route.fetch();
    const body = await response.json();
    const linked = (c: { id: number }) => (c.id === id ? { ...c, discogs_username: "smoke-user" } : c);
    await route.fulfill({ response, json: Array.isArray(body) ? body.map(linked) : linked(body) });
  };
  await page.route("**/api/collections", patch);
  await page.route(`**/api/collections/${id}`, (route) => (route.request().method() === "GET" ? patch(route) : route.fallback()));
  const at = "2026-11-12T20:00:00Z";
  const json = (path: string, body: unknown) => page.route(`**/api/collections/${id}/discogs${path}`, (route) => route.fulfill({ json: body }));
  await json("", {
    secret_key: true,
    account: { discogs_user_id: 1000001, username: "smoke-user", linked_at: at, verified_at: at, via: "token" },
  });
  await json("/folders", { folders: [{ id: 1, name: "Uncategorized", count: 2, position: 1 }, { id: 7, name: "Shelf", count: 1, position: 2 }], refreshed_at: null });
  await json("/fields", {
    fields: [
      {
        id: 2,
        name: "Sleeve Condition",
        kind: "dropdown",
        position: 2,
        public: true,
        role: "sleeve_condition",
        options: [
          { value: "Near Mint (NM or M-)", grade: "NM", condition: { grade: "NM", mapped: false }, pushed: true },
          { value: "OK", grade: null, condition: { grade: "VG+", mapped: true }, pushed: false },
        ],
      },
    ],
    refreshed_at: null,
  });
  await json("/import-filter", { formats: ["CD"], folder_ids: [], revision: 1 });
  await json("/folder-mappings", {
    mappings: [{ location_id: 1, location_path: ["Living room"], folder_id: 7, folder_name: "Shelf" }],
    dropped: [],
    to_apply: 1,
  });
  await page.route(`**/api/collections/${id}/discogs/pushes?**`, (route) => route.fulfill({ json: { pushes: [], total: 0 } }));
  const finished = new Date(Date.now() - 10 * 60_000);
  await json("/import", {
    state: "finished",
    location_id: null,
    started_at: at,
    finished_at: finished.toISOString(),
    items_total: 2,
    items_listed: 2,
    releases_total: 0,
    releases_fetched: 0,
    error: null,
    copies_updated: 1,
    conflicts_found: 0,
    items_suggested: 0,
    items_skipped: 0,
    suggestions: { pending: 0, matched: 0, matched_copy: 0, new_release: 0, waiting: 0, failed: 0, needs_review: 0, dismissed: 0 },
    conflicts: 1,
    next_pull_at: new Date(finished.getTime() + 60 * 60_000).toISOString(),
  });
}

test("a Collection shared to see is seen without anything to change, and hidden from the rest", async ({
  page,
  browser,
  isMobile,
  smoker,
}) => {
  const id = stamp();
  const reader = `${smoker.name} reader ${id}`;
  const readerPage = await someoneElse(browser, reader);
  const otherPage = await someoneElse(browser, `${smoker.name} other ${id}`);

  // The worker's User owns a Collection with a Copy in it.
  const name = `Shared ${id}`;
  const collection = await post<{ id: number }>(page, "/api/collections", { name });
  const artist = await post<{ id: number }>(page, "/api/artists", { name: { original: `Sharing Artist ${id}`, variants: [] } });
  const release = await post<{ id: number }>(page, "/api/releases", {
    title: { original: `Sharing ${id}`, variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
    media: [{ position: 1, tracks: [] }],
  });
  const copy = await post<{ id: number }>(page, "/api/copies", { release_id: release.id, collection_id: collection.id });

  // Other tests' User groups would be offered here too: without one, the card is about Users alone.
  await page.route("**/api/user-groups", (route) => route.fulfill({ json: [] }));
  // Everyone can edit a new one, so there's nobody to add.
  await page.goto(`/collections/${collection.id}`);
  await expect(page.getByText(/^Everyone can already edit this Collection\./)).toBeVisible();
  await expect(page.getByRole("button", { name: "Add User" })).toHaveCount(0);
  // Hidden from everyone else, and seen by the reader.
  await choose(page.getByRole("combobox", { name: "Everyone who signs in" }), "No access");
  await expect(page.getByText("No User added yet.")).toBeVisible();
  await page.getByRole("button", { name: "Add User" }).click();
  await page.getByRole("combobox", { name: "User 1" }).click();
  await page.getByPlaceholder("Find a User").fill(reader);
  await page.getByRole("option", { name: reader, exact: true }).click();
  await expect(page.getByRole("combobox", { name: "Access 1" })).toHaveText("Can view");
  const save = cardFooter(page, isMobile, "Sharing").getByRole("button", { name: "Save" });
  await save.click();
  await expect(page.getByText("Sharing saved")).toBeVisible();
  // Nothing more to save: on phones its bar goes.
  if (isMobile) await expect(save).toHaveCount(0);
  else await expect(save).toBeDisabled();

  // With everyone able to edit it, the reader stays on the list, to be taken off.
  const shared = page.getByRole("list", { name: "Users it's shared with" });
  await expect(shared).toHaveCount(0);
  await choose(page.getByRole("combobox", { name: "Everyone who signs in" }), "Can edit");
  await expect(page.getByRole("button", { name: "Add User" })).toHaveCount(0);
  await expect(shared.getByRole("listitem")).toContainText([reader]);
  await expect(shared).toContainText("Everyone already has this access");
  await shared.getByRole("button", { name: "Remove" }).click();
  await expect(shared).toHaveCount(0);
  await cardFooter(page, isMobile, "Sharing").getByRole("button", { name: "Cancel" }).click();
  await expect(page.getByRole("combobox", { name: "User 1" })).toHaveText(reader);

  // Its history has the levels by the same names.
  await page.goto(`/collections/${collection.id}?tab=history`);
  await expect(page.getByText("No access").first()).toBeVisible();
  await expect(page.getByText("Everyone who signs in").first()).toBeVisible();

  // The reader sees it, with nothing to change.
  await readerPage.goto(`/collections/${collection.id}`);
  await expect(readerPage.getByTestId("collection-read-only")).toBeVisible();
  await expect(readerPage.getByTestId("collection-read-only")).toContainText(smoker.name);
  await expect(readerPage.getByText("Can view", { exact: true })).toBeVisible();
  const tabs = readerPage.getByRole("navigation", { name });
  await expect(tabs.getByRole("link", { name: "Settings" })).toBeVisible();
  await expect(tabs.getByRole("link", { name: /Conflicts/ })).toHaveCount(0);
  await expect(tabs.getByRole("link", { name: /Suggested/ })).toHaveCount(0);
  await expect(readerPage.getByRole("button", { name: /^Delete/ })).toHaveCount(0);
  await expect(readerPage.getByRole("heading", { name: "Sharing", exact: true })).toHaveCount(0);
  // Its Copy opens with nothing to save or delete.
  await readerPage.goto(`/browse?copy=${copy.id}`);
  const sheet = readerPage.getByRole("dialog", { name: new RegExp(`Sharing ${id}|^Copy$`) });
  await expect(sheet.getByTestId("copy-read-only")).toBeVisible();
  await expect(sheet.getByRole("textbox", { name: "Notes" })).not.toBeEditable();
  await expect(sheet.getByRole("button", { name: /^Save/ })).toHaveCount(0);
  await expect(sheet.getByRole("button", { name: "Delete Copy" })).toHaveCount(0);

  // Its Discogs tab, not linked, offers no link (#416).
  await readerPage.goto(`/collections/${collection.id}?tab=discogs`);
  await expect(readerPage.getByText("Not linked to Discogs")).toBeVisible();
  await expect(readerPage.getByText(`${name} isn't linked to a Discogs account.`)).toBeVisible();
  await expect(readerPage.getByRole("button", { name: "Link to Discogs" })).toHaveCount(0);
  // Linked, it shows the account, what it imports, its fields, what its
  // own options mean, its folders and how syncing stands, as facts: no
  // buttons, inputs or selects.
  await linkedInTheBrowser(readerPage, collection.id);
  await readerPage.reload();
  // The tab's cards, which is all of it.
  const tab = readerPage.locator("main section");
  await expect(tab.getByText("Discogs account")).toBeVisible();
  await expect(tab.getByText("smoke-user", { exact: true })).toBeVisible();
  await expect(tab.getByText("CD only", { exact: true })).toBeVisible();
  // The account's field, and what it fills here.
  const fields = tab.filter({ has: readerPage.getByRole("heading", { name: "Fields", exact: true }) });
  await expect(fields.getByText("Sleeve Condition", { exact: true })).toHaveCount(2);
  await expect(tab.getByText("OK", { exact: true })).toBeVisible();
  await expect(tab.getByLabel("Locations mapped to folders")).toContainText("Living room");
  await expect(tab.getByText("Last Discogs pull:")).toBeVisible();
  await expect(tab.getByText(/changed both here and on Discogs/)).toBeVisible();
  for (const role of ["button", "textbox", "checkbox", "combobox"] as const) {
    await expect(tab.getByRole(role), role).toHaveCount(0);
  }

  // Anyone else finds nothing.
  await otherPage.goto(`/collections/${collection.id}`);
  await expect(otherPage.getByRole("heading", { name: "No such Collection" })).toBeVisible();
  // The list the Collections page asked for, by its Referer: the shell asks
  // on every page, and the page before's answer can come just before the
  // navigation drops its body (#895).
  const listed = otherPage.waitForResponse(
    async (r) =>
      new URL(r.url()).pathname === "/api/collections" &&
      new URL((await r.request().headerValue("referer")) ?? "", r.url()).pathname === "/collections",
  );
  await otherPage.goto("/collections");
  const theirs = (await (await listed).json()) as { id: number }[];
  expect(theirs.map((c) => c.id)).not.toContain(collection.id);
  await expect(otherPage.getByRole("link", { name, exact: true })).toHaveCount(0);

  // A refetch can still be in `linkedInTheBrowser`'s handlers: closing the
  // context under it disposes the response they read (#895).
  await readerPage.unrouteAll({ behavior: "ignoreErrors" });
  await readerPage.context().close();
  await otherPage.context().close();
});

test("a Collection shared with a User group is seen by its members, until it's taken back", async ({
  page,
  browser,
  isMobile,
  smoker,
}) => {
  const id = stamp();
  const memberPage = await someoneElse(browser, `${smoker.name} member ${id}`);
  const member = (await (await memberPage.request.get("/api/me")).json()) as { id: number; name: string };
  const name = `Shared with a group ${id}`;
  const collection = await post<{ id: number }>(page, "/api/collections", { name });
  const group = await post<{ id: number; name: string }>(page, "/api/user-groups", { name: `Family ${id}` });
  expect((await page.request.put(`/api/user-groups/${group.id}/members/${member.id}`)).ok()).toBe(true);
  const status = async () => (await memberPage.request.get(`/api/collections/${collection.id}`)).status();
  const sharing = cardFooter(page, isMobile, "Sharing");
  const saved = page.getByText("Sharing saved");

  await page.goto(`/collections/${collection.id}`);
  await expect(page.getByRole("heading", { name: "Specific Users and User groups" })).toBeVisible();
  await choose(page.getByRole("combobox", { name: "Everyone who signs in" }), "No access");
  await page.getByRole("button", { name: "Add User or User group" }).click();
  const who = page.getByRole("combobox", { name: "User or User group 1" });
  await who.click();
  await page.getByPlaceholder("Find a User or User group").fill(id);
  // The member and the group both have the stamp, each under its own heading.
  await expect(page.getByRole("option", { name: member.name })).toBeVisible();
  await expect(page.getByText("User groups", { exact: true }).last()).toBeVisible();
  await page.getByRole("option", { name: new RegExp(group.name) }).click();
  await expect(who).toHaveText(group.name);
  await expect(page.getByText("1 member", { exact: true })).toBeVisible();
  await sharing.getByRole("button", { name: "Save" }).click();
  await expect(saved).toBeVisible();

  // A member sees it, and can't edit it.
  await memberPage.goto(`/collections/${collection.id}`);
  await expect(memberPage.getByRole("heading", { level: 1, name })).toBeVisible();
  await expect(memberPage.getByText("Can view", { exact: true })).toBeVisible();

  // Once everyone can view it, the group's row says it gives nothing more.
  await choose(page.getByRole("combobox", { name: "Everyone who signs in" }), "Can view");
  await expect(page.getByText("Everyone already has this access")).toBeVisible();
  await choose(page.getByRole("combobox", { name: "Everyone who signs in" }), "Can edit");
  const list = page.getByRole("list", { name: "Users and User groups it's shared with" });
  await expect(list.getByRole("listitem")).toContainText([`${group.name}1 member`]);
  await sharing.getByRole("button", { name: "Cancel" }).click();

  // Taken back.
  await page.getByRole("button", { name: "Remove User or User group 1" }).click();
  await expect(page.getByText("No User or User group added yet.")).toBeVisible();
  await sharing.getByRole("button", { name: "Save" }).click();
  await expect.poll(status).toBe(404);
  await memberPage.reload();
  await expect(memberPage.getByRole("heading", { name: "No such Collection" })).toBeVisible();

  // The history has the group by its name, once it's gone too.
  expect((await page.request.delete(`/api/user-groups/${group.id}`)).ok()).toBe(true);
  await page.goto(`/collections/${collection.id}?tab=history`);
  await expect(page.getByText(`User group ${group.name}`)).toHaveCount(2);
  await expect(page.getByText("no access of its own")).toHaveCount(2);
  await memberPage.context().close();
});
