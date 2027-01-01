import type { Page, Route } from "@playwright/test";

import { expect, test } from "./support";

// Settings › Discogs and the link dialog (#86). CI's server has no Discogs
// app, so the connection is mocked in the browser: Discogs' authorize page
// is stood in for by sending the browser straight back as Discogs does.

type State = { connection: null | Record<string, unknown>; available: boolean };

const connected = (collections: { id: number; name: string }[] = []) => ({
  username: "smoke-user",
  discogs_user_id: 1000001,
  connected_at: "2026-11-01T10:00:00Z",
  verified_at: "2026-11-16T10:00:00Z",
  collections,
});

/** Answer `GET /api/me/discogs` from `state`, which the test changes. */
async function mockState(page: Page, state: { current: State }) {
  await page.route("**/api/me/discogs", (route: Route) =>
    route.request().method() === "GET" ? route.fulfill({ json: state.current }) : route.fallback(),
  );
}

test("a User connects their Discogs account, and disconnects it", async ({ page }) => {
  const state = { current: { connection: null, available: true } as State };
  await mockState(page, state);
  // Discogs sends the browser back to the callback, which comes back here.
  await page.route("**/api/me/discogs/connect", (route) => {
    state.current = { connection: connected([{ id: 7, name: "Shelf CDs" }]), available: true };
    return route.fulfill({ json: { authorize_url: "/settings/discogs?discogs=connected" } });
  });

  await page.goto("/settings/discogs");
  await expect(page.getByText("Not connected")).toBeVisible();
  await page.getByRole("button", { name: "Connect Discogs" }).click();
  await expect(page.getByText("Your Discogs account is connected")).toBeVisible();
  // Said once, then dropped from the URL.
  await expect(page).toHaveURL(/\/settings\/discogs$/);
  const card = page.locator("section").filter({ has: page.getByRole("heading", { name: "Connected as smoke-user" }) });
  await expect(card.getByRole("link", { name: "Shelf CDs" })).toHaveAttribute("href", /\/collections\/7\?tab=discogs/);

  // Disconnecting says which Collections it leaves to link again.
  await page.route("**/api/me/discogs", (route) => {
    if (route.request().method() !== "DELETE") return route.fallback();
    state.current = { connection: null, available: true };
    return route.fulfill({ json: { collections: [{ id: 7, name: "Shelf CDs" }] } });
  });
  await card.getByRole("button", { name: "Disconnect" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toContainText("Shelf CDs will need linking again");
  await dialog.getByRole("button", { name: "Disconnect" }).click();
  await expect(page.getByText("Disconnected. Shelf CDs needs linking again.")).toBeVisible();
  await expect(page.getByText("Not connected")).toBeVisible();
});

test("a refusal on Discogs is said, and a server without the app says so", async ({ page }) => {
  const state = { current: { connection: null, available: true } as State };
  await mockState(page, state);
  await page.goto("/settings/discogs?discogs=denied");
  await expect(page.getByText("Nothing was connected: Discogs was told no")).toBeVisible();
  await page.goto(`/settings/discogs?discogs=failed&message=${encodeURIComponent("Discogs refused to finish")}`);
  await expect(page.getByText("Discogs refused to finish")).toBeVisible();

  state.current = { connection: null, available: false };
  await page.goto("/settings/discogs");
  await expect(page.getByText("Not available on this server")).toBeVisible();
  await expect(page.getByRole("button", { name: "Connect Discogs" })).toHaveCount(0);
});

test("the link dialog offers the User's Discogs account first", async ({ page, smoker }) => {
  const state = { current: { connection: connected(), available: true } as State };
  await mockState(page, state);
  let sent: unknown;
  await page.route(`**/api/collections/${smoker.collection.id}/discogs`, (route) => {
    // Without the server's secret key nothing links.
    if (route.request().method() === "GET") return route.fulfill({ json: { account: null, secret_key: true } });
    if (route.request().method() !== "PUT") return route.fallback();
    sent = route.request().postDataJSON();
    return route.fulfill({
      json: {
        username: "smoke-user",
        discogs_user_id: 1000001,
        linked_at: "2026-11-16T10:00:00Z",
        verified_at: "2026-11-16T10:00:00Z",
        refreshed_at: "2026-11-16T10:00:00Z",
        via: "connection",
        connection_user: { id: 1, name: smoker.name },
      },
    });
  });

  await page.goto(`/collections/${smoker.collection.id}?tab=discogs`);
  await page.getByRole("button", { name: "Link to Discogs" }).click();
  const dialog = page.getByRole("dialog");
  const mine = dialog.getByRole("radio", { name: /Use my Discogs account \(smoke-user\)/ });
  await expect(mine).toBeChecked();
  // No token needed: no token field until the token is picked.
  // The field's show button is named after it too.
  const token = dialog.getByLabel("Personal access token", { exact: true }).and(page.locator("input"));
  await expect(token).toHaveCount(0);
  await dialog.getByRole("radio", { name: "Use a personal access token" }).click();
  await expect(token).toBeVisible();
  await mine.click();
  await dialog.getByRole("checkbox", { name: /Import its items/ }).click();
  await dialog.getByRole("button", { name: "Link", exact: true }).click();
  await expect(page.getByText("Linked to smoke-user")).toBeVisible();
  expect(sent).toEqual({ connection: true });
});
