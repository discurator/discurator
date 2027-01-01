// Settings › User groups (#1340): an Administrator finds one in the table,
// makes one, puts Users in and takes them out, names one of the provider's
// groups and deletes it, and nobody else has the pages.

import type { Page } from "@playwright/test";

import { expect, signIn, test } from "./support";

const unique = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

async function user(page: Page): Promise<{ id: number; name: string }> {
  const stamp = unique();
  const made = await page.request.post("/api/users", { data: { username: `kim-${stamp}`, name: `Kim ${stamp}` } });
  expect(made.status(), await made.text()).toBe(201);
  return ((await made.json()) as { user: { id: number; name: string } }).user;
}

type Group = { id: number; name: string; members: Record<string, unknown>[]; provider_group: string | null };

/** Make a User group with `members`, and open its page. */
async function group(page: Page, members: number[] = []): Promise<Group> {
  const made = await page.request.post("/api/user-groups", { data: { name: `Family ${unique()}` } });
  expect(made.status(), await made.text()).toBe(201);
  const { id, name } = (await made.json()) as Group;
  for (const member of members) {
    expect((await page.request.put(`/api/user-groups/${id}/members/${member}`)).ok()).toBe(true);
  }
  await page.goto(`/settings/user-groups/${id}`);
  await expect(page.getByRole("heading", { level: 1, name })).toBeVisible();
  return (await (await page.request.get(`/api/user-groups/${id}`)).json()) as Group;
}

/** Say that the server has a provider, which had `users` in its group "family" at their last sign-in. */
async function withProvider(page: Page, users: { id: number; name: string }[]) {
  await page.route("**/api/auth/options", async (route) => {
    const answer = (await (await route.fetch()).json()) as Record<string, unknown>;
    await route.fulfill({ json: { ...answer, identity_provider: { name: "Authentik" } } });
  });
  await page.route("**/api/identity-provider/groups", (route) => route.fulfill({ json: [{ name: "family", users }] }));
}

const members = (page: Page) => page.getByRole("list", { name: "Members" });

test("a User group is made, and a User is added and removed", async ({ page }) => {
  const kim = await user(page);
  const name = `Music club ${unique()}`;
  await page.goto("/settings/user-groups");
  // One in the heading, or in the empty state on a new server.
  await page.getByRole("button", { name: "New User group" }).click();
  const dialog = page.getByRole("dialog", { name: "New User group" });
  await dialog.getByLabel("Name").fill(name);
  await dialog.getByRole("button", { name: "Create User group" }).click();
  await expect(page.getByRole("heading", { level: 1, name })).toBeVisible();
  await expect(page.getByText("No Users in it yet.")).toBeVisible();

  await page.getByRole("button", { name: "Add User" }).click();
  await page.getByPlaceholder("Find a User").fill(kim.name);
  await page.getByRole("option", { name: kim.name }).click();
  await expect(members(page)).toContainText(kim.name);
  await expect(page.getByText("1 member", { exact: true })).toBeVisible();

  await members(page).getByRole("button", { name: /Remove/ }).click();
  const asked = page.getByRole("alertdialog", { name: `Remove ${kim.name} from ${name}?` });
  await asked.getByRole("button", { name: "Remove", exact: true }).click();
  await expect(page.getByText("No Users in it yet.")).toBeVisible();
});

test("a User group is renamed, but not to another's name", async ({ page }) => {
  const other = await group(page);
  await group(page);
  await page.getByRole("button", { name: "Rename" }).click();
  const dialog = page.getByRole("dialog", { name: /^Rename/ });
  await dialog.getByLabel("Name").fill(other.name.toUpperCase());
  await dialog.getByRole("button", { name: "Rename" }).click();
  await expect(dialog.getByLabel("Name")).toHaveAttribute("aria-invalid", "true");
  const name = `Neighbours ${unique()}`;
  await dialog.getByLabel("Name").fill(name);
  await dialog.getByRole("button", { name: "Rename" }).click();
  await expect(page.getByRole("heading", { level: 1, name })).toBeVisible();
});

test("a User group is deleted, once it has said which Collections stop being shared", async ({ page }) => {
  const kim = await user(page);
  const { id, name } = await group(page, [kim.id]);
  const collection = `Jazz ${unique()}`;
  const made = (await (await page.request.post("/api/collections", { data: { name: collection } })).json()) as { id: number };
  const sharing = await page.request.get(`/api/collections/${made.id}/sharing`);
  const shared = await page.request.put(`/api/collections/${made.id}/sharing`, {
    data: { household_access: "hidden", grants: [], user_group_grants: [{ user_group_id: id, access: "view" }] },
    headers: { "If-Match": sharing.headers().etag },
  });
  expect(shared.ok(), await shared.text()).toBe(true);
  await page.reload();
  await expect(page.getByRole("list", { name: "Collections" })).toContainText(collection);

  await page.getByRole("button", { name: "Delete", exact: true }).click();
  const asked = page.getByRole("alertdialog", { name: `Delete ${name}?` });
  await expect(asked).toContainText(`${collection} stops being shared with ${kim.name}`);
  await asked.getByRole("button", { name: "Delete User group" }).click();
  await expect(page).toHaveURL(/\/settings\/user-groups$/);
  await expect(page.getByRole("link", { name, exact: true })).toHaveCount(0);
  await page.request.delete(`/api/collections/${made.id}`);
});

test("without an identity provider there's no From single sign-on", async ({ page }) => {
  await group(page);
  await expect(page.getByRole("heading", { name: "Collections" })).toBeVisible();
  await expect(page.getByText("From single sign-on")).toHaveCount(0);
});

// The smoke server has no provider, so what it says of one is made up. The
// name itself is saved for real.
test("an Administrator names one of the provider's groups, whose members can't be removed here", async ({ page }) => {
  const kim = await user(page);
  const { id, name } = await group(page, [kim.id]);
  const noor = { id: 999_999, name: "Noor Lind" };
  await withProvider(page, [noor, kim]);
  await page.route(`**/api/user-groups/${id}`, async (route) => {
    const answer = (await (await route.fetch()).json()) as Group;
    if (answer.provider_group === "family") {
      answer.members = [
        { ...kim, by_hand: true, from_provider: true },
        { ...noor, by_hand: false, from_provider: true },
      ];
    }
    await route.fulfill({ json: answer });
  });
  await page.reload();
  await expect(page.getByText(/counts from a User's next sign-in/)).toBeVisible();
  await page.getByRole("button", { name: "Edit" }).click();
  const field = page.getByRole("combobox", { name: /^Group at Authentik/ });
  await field.click();
  await page.getByRole("option", { name: /family/ }).click();
  await expect(page.getByText(/were in it at their last sign-in/)).toBeVisible();
  await page.getByRole("button", { name: "Save" }).click();

  const row = (who: string) => members(page).getByRole("listitem").filter({ hasText: who });
  await expect(row(noor.name)).toContainText("From Authentik");
  await expect(row(noor.name).getByRole("button")).toHaveCount(0);
  await expect(row(kim.name)).toContainText("Added here, and from Authentik");
  await row(kim.name).getByRole("button", { name: /Remove/ }).click();
  const asked = page.getByRole("alertdialog", { name: `Remove ${kim.name} from ${name}?` });
  await expect(asked).toContainText("They stay a member through Authentik");
  await asked.getByRole("button", { name: "Cancel" }).click();

  // One that nobody has been in yet can be typed, and none at all.
  await page.getByRole("button", { name: "Edit" }).click();
  await field.fill("book-club");
  await expect(page.getByText(/No User was in it/)).toBeVisible();
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByRole("button", { name: "Save" })).toHaveCount(0);
  await expect(page.getByText("book-club", { exact: true })).toBeVisible();
  await expect(row(noor.name)).toHaveCount(0);
});

test("a User group is made with one of the provider's groups in one go", async ({ page }) => {
  await withProvider(page, [{ id: 999_999, name: "Noor Lind" }]);
  await page.goto("/settings/user-groups");
  await page.getByRole("button", { name: "New User group" }).click();
  const dialog = page.getByRole("dialog", { name: "New User group" });
  const name = `Family ${unique()}`;
  await dialog.getByLabel("Name").fill(name);
  await expect(dialog.getByText(/Everyone in it is a member too/)).toBeVisible();
  await dialog.getByRole("combobox", { name: /^Group at Authentik/ }).click();
  await page.getByRole("option", { name: /family/ }).click();
  await expect(dialog.getByText("Noor Lind was in it at their last sign-in.")).toBeVisible();
  const [made] = await Promise.all([
    page.waitForRequest((request) => request.method() === "POST" && request.url().endsWith("/api/user-groups")),
    dialog.getByRole("button", { name: "Create User group" }).click(),
  ]);
  expect(made.postDataJSON()).toEqual({ name, provider_group: "family" });
  await expect(page.getByRole("heading", { level: 1, name })).toBeVisible();
  await expect(page.getByText("family", { exact: true })).toBeVisible();
});

test("the list finds and sorts User groups, and its menu renames and deletes one", async ({ page, isMobile }) => {
  const kim = await user(page);
  const full = await group(page, [kim.id]);
  const stamp = unique();
  const made = await page.request.post("/api/user-groups", { data: { name: `Zebra ${stamp}` } });
  expect(made.status()).toBe(201);
  const list = page.getByRole(isMobile ? "list" : "table", { name: "User groups" });
  await page.goto("/settings/user-groups");
  const filter = page.getByLabel("Filter User groups");
  // By a member's name, as by its own.
  await filter.fill(kim.name);
  await expect(list.getByRole("link")).toHaveText([full.name]);
  await expect(list).toContainText(isMobile ? "1 member" : /1\s*None/);
  await filter.fill(stamp);
  await expect(list.getByRole("link")).toHaveText([`Zebra ${stamp}`]);

  await list.getByRole("button", { name: /^More actions/ }).click();
  await page.getByRole("menuitem", { name: "Rename" }).click();
  const dialog = page.getByRole("dialog", { name: `Rename Zebra ${stamp}` });
  await dialog.getByLabel("Name").fill(`Yak ${stamp}`);
  await dialog.getByRole("button", { name: "Rename" }).click();
  await expect(list.getByRole("link")).toHaveText([`Yak ${stamp}`]);

  await list.getByRole("button", { name: /^More actions/ }).click();
  await page.getByRole("menuitem", { name: "Delete User group" }).click();
  const asked = page.getByRole("alertdialog", { name: `Delete Yak ${stamp}?` });
  await expect(asked).toContainText("No Collection is shared with it.");
  await asked.getByRole("button", { name: "Delete User group" }).click();
  await expect(page.getByText("No User groups match")).toBeVisible();

  // Which sort it is comes back with the list.
  if (isMobile) return;
  await page.getByRole("button", { name: "Reset filters" }).click();
  await list.getByRole("columnheader", { name: "Members" }).getByRole("button").click();
  await page.getByRole("menuitemradio", { name: "Members, most first" }).click();
  await expect(page).toHaveURL(/sort=members&order=desc/);
  const saved = async () =>
    ((await (await page.request.get("/api/me")).json()) as { preferences: { list_views: { user_groups?: { sort?: string } } } })
      .preferences.list_views.user_groups?.sort;
  await expect.poll(saved).toBe("members");
  await page.goto("/settings/user-groups");
  await expect(page).toHaveURL(/sort=members/);
});

test("someone who isn't an Administrator has no User groups to see", async ({ page, isMobile, smoker }) => {
  const { id, name } = await group(page);
  await signIn(page, `${smoker.name} member`, { admin: false });
  await page.goto(isMobile ? "/settings" : "/settings/preferences");
  await expect(page.getByRole("link", { name: /^MCP server/ })).toBeVisible();
  await expect(page.getByRole("link", { name: /^User groups/ })).toHaveCount(0);
  await expect(page.getByText("Access", { exact: true })).toHaveCount(0);
  for (const address of ["/settings/user-groups", `/settings/user-groups/${id}`]) {
    await page.goto(address);
    await expect(page.getByTestId("admin-notice")).toContainText(
      "Only an Administrator can see and manage User groups.",
    );
    await expect(page.getByText(name)).toHaveCount(0);
  }
});
