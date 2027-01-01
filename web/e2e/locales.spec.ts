// The app's own dates, times and numbers are in the locales and time zone the
// Kit resolves (#1155, lib/format.ts), not the browser's.

import { expect, test } from "./support";

test("dates, times, numbers and days follow the chosen locales and time zone", async ({ page }) => {
  // The User's own; the browser is in en-US.
  const saved = await page.request.patch("/api/me/preferences", {
    data: { format_locale: "de-DE", time_locale: "en-GB", time_zone: "Pacific/Auckland" },
  });
  expect(saved.ok()).toBe(true);
  // 11:30 the next day in Auckland.
  const at = "2025-03-04T22:30:00Z";
  await page.route("**/api/drive-offsets", (route) =>
    route.fulfill({ json: { list: { drives: 4812, source: "https://example.test", fetched_at: at }, kept: "data_directory" } }),
  );
  await page.route("**/api/agents", (route) =>
    route.fulfill({
      json: [
        {
          id: 1,
          name: "far-away",
          agent_version: null,
          allowed_library_roots: null,
          can_host_media_libraries: false,
          can_rip: true,
          created_at: at,
          enabled: true,
          last_seen_at: at,
          online: false,
          token_created_at: at,
        },
      ],
    }),
  );
  await page.goto("/settings/agents");
  await expect(page.getByText("Last seen 5. März 2025 11:30")).toBeVisible();
  await expect(page.getByText("4.812 drives")).toBeVisible();
  await expect(page.getByText("fetched 5. März 2025")).toBeVisible();

  // A day in Recent Changes is a day there: this one has 25 hours, as its
  // clocks go back.
  const asked = page.waitForRequest((request) => {
    const url = new URL(request.url());
    return url.pathname === "/api/change-sets" && url.searchParams.has("until");
  });
  await page.goto("/recent-changes?since=2026-04-05&until=2026-04-05");
  const query = new URL((await asked).url()).searchParams;
  expect(query.get("since")).toBe("2026-04-04T11:00:00.000Z");
  expect(query.get("until")).toBe("2026-04-05T12:00:00.000Z");
});
