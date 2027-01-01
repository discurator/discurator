import type { Page } from "@playwright/test";

import { choose, expect, type Smoker, test } from "./support";

// Folders from Locations (#88): mapping a Location to a Discogs folder on a
// linked Collection's Discogs tab, applying it to the Copies there, and a
// Copy's folder saying it comes from its Location. CI can't link a Discogs
// account, so Discogs' side and the mappings are mocked in the browser over
// a real Collection, Location and Copy; tests/discogs_folders.rs covers the
// server's side.

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

const folders = [
  { id: 0, name: "All", count: 3 },
  { id: 1, name: "Uncategorized", count: 1 },
  { id: 2000001, name: "Shelf CDs", count: 2 },
];

/** The worker's Collection reads as linked, with these folders. */
async function linked(page: Page, smoker: Smoker) {
  const id = smoker.collection.id;
  const account = {
    discogs_user_id: 1000001,
    username: "smoke-user",
    linked_at: "2026-11-12T20:00:00Z",
    verified_at: "2026-11-12T20:00:00Z",
    refreshed_at: "2026-11-12T20:00:00Z",
    via: "token",
    connection_user: null,
  };
  const patch = async (route: import("@playwright/test").Route) => {
    const response = await route.fetch();
    const body = await response.json();
    const mark = (c: { id: number }) => (c.id === id ? { ...c, discogs_username: "smoke-user" } : c);
    await route.fulfill({ response, json: Array.isArray(body) ? body.map(mark) : mark(body) });
  };
  await page.route("**/api/collections", patch);
  await page.route(`**/api/collections/${id}`, (route) => (route.request().method() === "GET" ? patch(route) : route.fallback()));
  await page.route(`**/api/collections/${id}/discogs`, (route) => route.fulfill({ json: { secret_key: true, account } }));
  await page.route(`**/api/collections/${id}/discogs/folders`, (route) =>
    route.fulfill({ json: { folders, refreshed_at: null } }),
  );
  await page.route(`**/api/collections/${id}/discogs/fields`, (route) =>
    route.fulfill({ json: { fields: [], refreshed_at: null } }),
  );
  await page.route(`**/api/collections/${id}/discogs/import-filter`, (route) =>
    route.fulfill({ json: { formats: [], folder_ids: [], revision: 1, withdrawn: 0 } }),
  );
  await page.route(`**/api/collections/${id}/discogs/pushes?**`, (route) =>
    route.fulfill({ json: { pushes: [], total: 0 } }),
  );
  await page.route(`**/api/collections/${id}/discogs/condition-mapping`, (route) =>
    route.fulfill({ json: { options: [], pushed: [], revision: 1 } }),
  );
  await page.route(`**/api/collections/${id}/discogs/import`, (route) =>
    route.fulfill({
      json: {
        state: "finished",
        started_at: "2026-11-12T20:00:00Z",
        finished_at: "2026-11-12T20:01:00Z",
        items_total: 3,
        items_listed: 3,
        releases_total: 0,
        releases_fetched: 0,
        error: null,
        conflicts: 0,
        suggestions: { pending: 0, matched: 0, matched_copy: 0, new_release: 0, waiting: 0, failed: 0, needs_review: 0, dismissed: 0 },
      },
    }),
  );
}

test("a Location mapped to a Discogs folder is applied to its Copies, which say so", async ({ page, smoker }) => {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const shelf = await post<{ id: number }>(page, "/api/locations", { name: `Shelf ${stamp}` });
  const artist = await post<{ id: number }>(page, "/api/artists", { name: { original: `Folder Artist ${stamp}`, variants: [] } });
  const release = await post<{ id: number }>(page, "/api/releases", {
    title: { original: `Filed ${stamp}`, variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
    media: [{ position: 1, tracks: [] }],
  });
  const copy = await post<{ id: number }>(page, "/api/copies", {
    release_id: release.id,
    collection_id: smoker.collection.id,
    location_id: shelf.id,
  });
  await linked(page, smoker);

  // The mappings, as the server would keep them.
  const state = {
    mappings: [] as unknown[],
    to_apply: 0,
    dropped: [{ location_path: ["Old box"], folder_name: "Gone folder", dropped_at: "2026-11-15T10:00:00Z" }],
  };
  let saved: unknown;
  await page.route(`**/api/collections/${smoker.collection.id}/discogs/folder-mappings`, async (route) => {
    if (route.request().method() === "PUT") {
      const body = route.request().postDataJSON() as { mappings: unknown[] };
      saved = body;
      state.mappings = body.mappings.length
        ? [{ location_id: shelf.id, location_path: [`Shelf ${stamp}`], folder_id: 2000001, folder_name: "Shelf CDs" }]
        : [];
      state.to_apply = body.mappings.length;
    }
    return route.fulfill({ json: state });
  });
  await page.route(`**/api/collections/${smoker.collection.id}/discogs/folder-mappings/dropped`, (route) => {
    state.dropped = [];
    return route.fulfill({ status: 204 });
  });
  await page.route(`**/api/collections/${smoker.collection.id}/discogs/folder-mappings/apply`, (route) => {
    state.to_apply = 0;
    return route.fulfill({ json: { copies: 1 } });
  });

  await page.goto(`/collections/${smoker.collection.id}?tab=discogs`);
  // A mapping a refresh dropped is said, until dismissed.
  const dropped = page.getByTestId("dropped-mappings");
  await expect(dropped).toContainText("Old box → Gone folder");
  await dropped.getByRole("button", { name: "Dismiss" }).click();
  await expect(dropped).toHaveCount(0);

  // Map the shelf to a folder.
  await page.getByRole("button", { name: "Map a Location" }).click();
  const dialog = page.getByRole("dialog", { name: "Map a Location to a folder" });
  await dialog.getByRole("combobox", { name: "Location" }).click();
  await page.getByPlaceholder("Find a Location").fill(`Shelf ${stamp}`);
  await page.getByRole("option", { name: `Shelf ${stamp}`, exact: true }).click();
  await choose(dialog.getByRole("combobox", { name: "Discogs folder" }), "Shelf CDs");
  await dialog.getByRole("button", { name: "Map", exact: true }).click();
  const mapped = page.getByRole("list", { name: "Locations mapped to folders" }).getByRole("listitem");
  await expect(mapped.filter({ hasText: `Shelf ${stamp}` })).toContainText("Shelf CDs");
  expect(saved).toEqual({ mappings: [{ location_id: shelf.id, folder_id: 2000001 }] });

  // Saving touched no Copy: applying it is asked, with the count.
  const toApply = page.getByTestId("mappings-to-apply");
  await expect(toApply).toContainText("1 Copy in mapped Locations has another folder");
  await toApply.getByRole("button", { name: "Apply to 1 Copy" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Apply to 1 Copy" }).click();
  await expect(page.getByText("1 Copy took their Location's folder")).toBeVisible();
  await expect(toApply).toHaveCount(0);

  // Removing the mapping asks, and can be left.
  await mapped.getByRole("button", { name: /^Remove/ }).click();
  const removing = page.getByRole("alertdialog", { name: "Remove this mapping?" });
  await expect(removing).toContainText(`Shelf ${stamp}`);
  await removing.getByRole("button", { name: "Cancel" }).click();
  await expect(removing).toHaveCount(0);
  await expect(mapped).toHaveCount(1);
  await mapped.getByRole("button", { name: /^Remove/ }).click();
  await removing.getByRole("button", { name: "Remove mapping" }).click();
  await expect(mapped).toHaveCount(0);
  expect(saved).toEqual({ mappings: [] });

  // The Copy's folder says where it comes from.
  await page.route(`**/api/copies/${copy.id}`, async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    const response = await route.fetch();
    const body = await response.json();
    await route.fulfill({
      response,
      json: { ...body, discogs_folder_id: 2000001, discogs_folder_location: { id: shelf.id, name: `Shelf ${stamp}` } },
    });
  });
  await page.goto(`/browse?copy=${copy.id}`);
  await expect(page.getByText(`From Location Shelf ${stamp}`)).toBeVisible();
});
