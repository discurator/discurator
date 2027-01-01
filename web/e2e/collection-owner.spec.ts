import type { Browser, Page } from "@playwright/test";

import { cardFooter, expect, signIn, test, waitFor } from "./support";

// Giving a Collection to another User (#1342), as its owner and as an
// Administrator. The Users are the test's own, each in a browser of their own.

function stamp(): string {
  return `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
}

/** A page in a browser of its own, signed in as `name`, as wide as this test's. */
async function someone(browser: Browser, name: string): Promise<Page> {
  const { baseURL, viewport, isMobile, hasTouch } = test.info().project.use;
  const context = await browser.newContext({ baseURL, viewport, isMobile, hasTouch });
  const page = await context.newPage();
  await signIn(page, name, { admin: false });
  return page;
}

async function makeCollection(page: Page, name: string, household_access?: string): Promise<number> {
  const made = await page.request.post("/api/collections", { data: { name } });
  expect(made.ok(), await made.text()).toBe(true);
  const { id } = (await made.json()) as { id: number };
  if (household_access) {
    const shared = await page.request.put(`/api/collections/${id}/sharing`, { data: { household_access, grants: [] } });
    expect(shared.ok(), await shared.text()).toBe(true);
  }
  return id;
}

/** Pick `name` as the owner and save, which asks first. */
async function give(page: Page, isMobile: boolean, name: string) {
  await page.getByRole("combobox", { name: "Owner" }).click();
  await page.getByPlaceholder("Find a User").fill(name);
  await page.getByRole("option", { name, exact: true }).click();
  await cardFooter(page, isMobile, "Collection").getByRole("button", { name: "Save" }).click();
  return page.getByRole("alertdialog");
}

test("its owner gives a Collection away, and goes to the list when they can't see it any more", async ({
  browser,
  isMobile,
  smoker,
}) => {
  const id = stamp();
  const [from, to] = [`${smoker.name} giver ${id}`, `${smoker.name} taker ${id}`];
  const giver = await someone(browser, from);
  const taker = await someone(browser, to);
  const name = `Given ${id}`;
  const collection = await makeCollection(giver, name, "hidden");

  await giver.goto(`/collections/${collection}`);
  const ask = await give(giver, isMobile, to);
  await expect(ask).toContainText(`Give ${name} to ${to}?`);
  await expect(ask).toContainText(`${to} will be able to do everything with it.`);
  await expect(ask).toContainText("You won't see it or its Copies any more.");
  // Cancel changes nothing, and keeps the pick.
  await ask.getByRole("button", { name: "Cancel" }).click();
  await expect(giver.getByRole("combobox", { name: "Owner" })).toHaveText(to);

  // The live event says it's gone before the save has answered: that isn't
  // an error to show.
  let answer = () => {};
  const held = new Promise<void>((resolve) => (answer = resolve));
  await giver.route(`**/api/collections/${collection}`, async (route) => {
    if (route.request().method() !== "PUT") return route.fallback();
    const response = await route.fetch();
    await held;
    await route.fulfill({ response });
  });
  const refetched = giver.waitForResponse(
    (r) => new URL(r.url()).pathname === `/api/collections/${collection}` && r.status() === 404,
  );
  await cardFooter(giver, isMobile, "Collection").getByRole("button", { name: "Save" }).click();
  await ask.getByRole("button", { name: "Change owner" }).click();
  await waitFor("the page asked again and got a 404", refetched);
  await expect(giver.getByRole("heading", { name })).toHaveCount(0);
  await expect(giver.getByText("No such Collection")).toHaveCount(0);
  answer();
  await expect(giver).toHaveURL(/\/collections$/);
  await expect(giver.getByText(`The owner of the Collection ${name} has been changed to ${to}`)).toBeVisible();

  // It's all the new owner's.
  await taker.goto(`/collections/${collection}`);
  await expect(taker.getByRole("combobox", { name: "Owner" })).toHaveText(to);
  await expect(taker.getByRole("heading", { name: "Sharing", exact: true })).toBeVisible();
});

test("someone who gave a Collection away and may still see it stays on its page", async ({
  browser,
  isMobile,
  smoker,
}) => {
  const id = stamp();
  const [from, to] = [`${smoker.name} giver ${id}`, `${smoker.name} taker ${id}`];
  const giver = await someone(browser, from);
  await someone(browser, to);
  const collection = await makeCollection(giver, `Shown ${id}`, "view");

  await giver.goto(`/collections/${collection}`);
  const ask = await give(giver, isMobile, to);
  await expect(ask).toContainText("You can still view it, but not edit it.");
  await ask.getByRole("button", { name: "Change owner" }).click();
  await expect(giver.getByTestId("collection-read-only")).toContainText(to);
  await expect(giver).toHaveURL(new RegExp(`/collections/${collection}$`));
  await expect(giver.getByRole("combobox", { name: "Owner" })).toHaveCount(0);
});

test("an Administrator gives someone's Collection to another, whose Sharing still saves", async ({
  page,
  browser,
  isMobile,
  smoker,
}) => {
  const id = stamp();
  const [from, to] = [`${smoker.name} giver ${id}`, `${smoker.name} taker ${id}`];
  const giver = await someone(browser, from);
  const taker = await someone(browser, to);
  const name = `Moved ${id}`;
  const collection = await makeCollection(giver, name);
  // The new owner could see it already, by a Grant that then means nothing.
  const { id: takerId } = (await (await taker.request.get("/api/me")).json()) as { id: number };
  const shared = await giver.request.put(`/api/collections/${collection}/sharing`, {
    data: { household_access: "hidden", grants: [{ user_id: takerId, access: "view" }] },
  });
  expect(shared.ok(), await shared.text()).toBe(true);
  const { revision: before } = (await shared.json()) as { revision: number };
  // Linked through its owner's Discogs connection, as CI can't have it.
  await page.route(`**/api/collections/${collection}`, async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    const response = await route.fetch();
    await route.fulfill({ response, json: { ...(await response.json()), discogs_username: "smoke-user" } });
  });
  const at = "2026-11-12T20:00:00Z";
  await page.route(`**/api/collections/${collection}/discogs`, (route) =>
    route.fulfill({
      json: {
        secret_key: true,
        account: {
          discogs_user_id: 1000001,
          username: "smoke-user",
          linked_at: at,
          verified_at: at,
          via: "connection",
          connection_user: { id: 1, name: from },
        },
      },
    }),
  );

  await page.goto(`/collections/${collection}`);
  const ask = await give(page, isMobile, to);
  await expect(ask).toContainText(`${from} won't see it or its Copies any more.`);
  await expect(ask).toContainText(`It stays linked to Discogs through ${from}'s Discogs account.`);
  // Sharing saves from the revision this makes, so wait for its card to have it.
  const refreshed = page.waitForResponse(
    async (r) =>
      new URL(r.url()).pathname === `/api/collections/${collection}/sharing` &&
      r.ok() &&
      ((await r.json()) as { revision: number }).revision > before,
  );
  await ask.getByRole("button", { name: "Change owner" }).click();
  await expect(page.getByText(`The owner of the Collection ${name} has been changed to ${to}`)).toBeVisible();
  // The Administrator still sees it, and can still share it.
  await expect(page.getByText(`owner ${to}`)).toBeVisible();
  await waitFor("the Sharing card has the new revision", refreshed);
  await expect(page.getByText(/^No User( or User group)? added yet\.$/)).toBeVisible();
  await page.getByRole("combobox", { name: "Everyone who signs in" }).click();
  await page.getByRole("option", { name: "Can view", exact: true }).press("Enter");
  await cardFooter(page, isMobile, "Sharing").getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Sharing saved")).toBeVisible();
});

test("a name the new owner has already is said in the form", async ({ browser, isMobile, smoker }) => {
  const id = stamp();
  const [from, to] = [`${smoker.name} giver ${id}`, `${smoker.name} taker ${id}`];
  const giver = await someone(browser, from);
  const taker = await someone(browser, to);
  const name = `Taken ${id}`;
  await makeCollection(taker, name);
  const collection = await makeCollection(giver, name);

  await giver.goto(`/collections/${collection}`);
  const ask = await give(giver, isMobile, to);
  await ask.getByRole("button", { name: "Change owner" }).click();
  await expect(ask).toHaveCount(0);
  await expect(giver.getByText(`${to} already has a Collection called ${name}`)).toBeVisible();
  // Nothing changed, and another name goes through.
  const now = (await (await giver.request.get(`/api/collections/${collection}`)).json()) as { owner: { name: string } };
  expect(now.owner.name).toBe(from);
  await giver.getByRole("textbox", { name: "Name" }).fill(`${name} too`);
  await expect(giver.getByText(`${to} already has a Collection called ${name}. Give`)).toBeVisible();
  await cardFooter(giver, isMobile, "Collection").getByRole("button", { name: "Save" }).click();
  await ask.getByRole("button", { name: "Change owner" }).click();
  await expect(giver.getByText(`The owner of the Collection ${name} too has been changed to ${to}`)).toBeVisible();
});
