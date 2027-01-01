import type { Page, Request, Route } from "@playwright/test";

import { expect, listRows, sortBy, test } from "./support";

// Suggested links (#700): the page with its banner, Filters, rows and Sheet,
// linking all strong matches, one by hand, dismissing, and starting a Link
// search from the Releases list's picks. The Release is real (its page and
// summary), the Suggested links and the search are mocked (`page.route`),
// since a real search asks MusicBrainz and Discogs.

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

type Summary = Record<string, unknown> & { id: number };

async function makeRelease(page: Page): Promise<Summary> {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const { id: artistId } = await post<{ id: number }>(page, "/api/artists", {
    name: { original: `Link Ensemble ${stamp}`, variants: [] },
  });
  const release = await post<{ id: number }>(page, "/api/releases", {
    title: { original: "Ghost Notes", variants: [] },
    artist_credit: { entries: [{ artist_id: artistId }] },
    date: "2014",
    label: "Norrsken",
    catalogue_number: "NRS-220",
    musicbrainz_id: crypto.randomUUID(),
    media: [
      {
        position: 1,
        format: "cd",
        tracks: [
          { position: 1, title: { original: "Overture", variants: [] }, length_ms: 312000 },
          { position: 2, title: { original: "Ghost Notes", variants: [] }, length_ms: 423000 },
        ],
      },
    ],
  });
  const listed = await page.request.get(`/api/releases?q=${encodeURIComponent(`Link Ensemble ${stamp}`)}`);
  const page1 = (await listed.json()) as { releases: Summary[] };
  return page1.releases.find((r) => r.id === release.id) ?? (page1.releases[0] as Summary);
}

function candidate(id: string, strength: string, extra: Record<string, unknown> = {}) {
  return {
    external_id: id,
    url: `https://www.discogs.com/release/${id}`,
    title: "Ghost Notes",
    artist_credit: "Link Ensemble",
    label: "Norrsken",
    catalogue_number: "NRS-220",
    barcode: null,
    country: "Sweden",
    date: "2014",
    formats: ["CD"],
    medium_count: 1,
    track_count: 2,
    track_lengths: [[312000, 423000]],
    track_comparison: [["agrees", "agrees"]],
    strength,
    why: strength === "strong" ? "MusicBrainz links this release and the Release's to each other" : "the artist and title agree",
    linked_to: null,
    artist: null,
    ...extra,
  };
}

function link(release: Summary, id: number, candidates: unknown[], preselected: string | null, extra: Record<string, unknown> = {}) {
  return {
    id,
    kind: "release",
    source: "discogs",
    release: { ...release, title: { ...(release.title as object) } },
    artist: null,
    revision: 1,
    candidates,
    best: (candidates[0] as { strength?: string } | undefined)?.strength ?? null,
    preselected,
    lookup_failed: null,
    dismissed: false,
    dismissed_by: null,
    found_at: "2026-11-25T16:00:00Z",
    searched_at: "2026-11-25T16:00:00Z",
    ...extra,
  };
}

const counts = {
  strong: 1,
  good: 0,
  weak: 1,
  no_candidates: 0,
  preselected: 1,
  not_preselected: 1,
  linked_elsewhere: 0,
  lookup_failed: 0,
};

const finished = {
  state: "finished",
  source: "either",
  search_again: false,
  include_dismissed: false,
  user_id: 1,
  started_by: "Sam",
  started_at: "2026-11-25T14:02:00Z",
  finished_at: "2026-11-25T16:40:00Z",
  total: 3,
  releases: 3,
  artists: 0,
  searched: 3,
  failed: 0,
  strong: 1,
  good: 0,
  weak: 1,
  nothing: 1,
  estimated_seconds_left: null,
  error: null,
};

/** Mock the Suggested links and the search; what was sent, by path. */
async function mock(page: Page, links: unknown[]) {
  const sent: Request[] = [];
  await page.route(/\/api\/suggested-links(\?|$)/, (route: Route) => {
    const url = new URL(route.request().url());
    const dismissed = url.searchParams.get("dismissed") === "true";
    const shown = dismissed ? [] : links;
    void route.fulfill({
      json: { links: shown, total: shown.length, strong_preselected: dismissed ? 0 : 1, counts },
    });
  });
  await page.route(/\/api\/link-search$/, (route) => {
    if (route.request().method() === "POST") {
      sent.push(route.request());
      return route.fulfill({ status: 202, json: { ...finished, state: "running", searched: 0, total: 12 } });
    }
    return route.fulfill({ json: { search: finished, previous: null } });
  });
  await page.route(/\/api\/link-search\/preview$/, (route) => {
    sent.push(route.request());
    const part = (n: number) => ({
      to_search: n,
      in_musicbrainz: 0,
      in_discogs: n,
      skipped: { linked_to_both: 0, linked_to_neither: 2, other_source: 0, pending: 1, dismissed: 0 },
    });
    return route.fulfill({
      json: {
        to_search: 12,
        releases: part(12),
        artists: part(0),
        discogs_account: true,
        running: false,
        estimated_seconds: 60,
      },
    });
  });
  await page.route(/\/api\/suggested-links\/(link-strong|\d+\/link|\d+)$/, (route) => {
    sent.push(route.request());
    const method = route.request().method();
    if (method === "PATCH") return route.fulfill({ json: { ...(links[0] as object), dismissed: true } });
    return route.fulfill({
      json: {
        linked: [{ suggested_link_id: 1, kind: "release", object_id: 1, source: "discogs", external_id: "9001", revision: 2 }],
        skipped: [],
        change_set_id: 42,
      },
    });
  });
  return sent;
}

test.describe("Suggested links", () => {
  // Their Releases have no Copy in the worker's Collection.
  test.use({ scope: "all" });

  test("the page shows what waits, and links all strong matches behind a confirmation", async ({ page, isMobile }) => {
    const release = await makeRelease(page);
    const sent = await mock(page, [
      link(release, 1, [candidate("9001", "strong")], "9001"),
      link(release, 2, [candidate("9002", "weak"), candidate("9003", "weak")], null),
    ]);
    await page.goto("/suggested-links");
    await expect(page.getByText(/2 to review/).first()).toBeVisible();
    await expect(page.getByText(/^Last Link search finished .*, started by Sam/)).toBeVisible();
    const rows = listRows(page, isMobile, "Suggested links");
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(0)).toContainText("Strong");
    await expect(rows.nth(1)).toContainText("Weak");
    // On phones, what a row can do is in its Sheet.
    if (!isMobile) {
      await expect(rows.nth(0).getByRole("button", { name: "Link", exact: true })).toBeVisible();
      await expect(rows.nth(1).getByRole("button", { name: "Choose…" })).toBeVisible();
    }

    await page.getByRole("button", { name: /Link 1 strong match/ }).click();
    const dialog = page.getByRole("alertdialog", { name: "Link 1 strong match?" });
    await expect(dialog).toContainText("Nothing is pulled");
    await dialog.getByRole("button", { name: "Link 1" }).click();
    await expect.poll(() => sent.some((r) => r.url().endsWith("/api/suggested-links/link-strong"))).toBe(true);
    await expect(page.getByText(/Linked 1 strong match/)).toBeVisible();
  });

  test("they sort by what the view shows, and the columns can be hidden (#1236)", async ({ page, isMobile }) => {
    const release = await makeRelease(page);
    await mock(page, [
      link(release, 1, [candidate("9001", "strong")], "9001"),
      link(release, 2, [candidate("9002", "weak"), candidate("9003", "weak")], null),
    ]);
    const asked: string[] = [];
    page.on("request", (request) => {
      const { pathname, searchParams } = new URL(request.url());
      if (pathname === "/api/suggested-links" && searchParams.has("sort")) {
        asked.push(`${searchParams.get("sort")} ${searchParams.get("order")} ${searchParams.get("dismissed")}`);
      }
    });
    await page.goto("/suggested-links");
    await expect(page.getByRole("searchbox", { name: "Filter Suggested links" })).toHaveAttribute(
      "placeholder",
      "Filter titles, Artists…",
    );
    await expect(listRows(page, isMobile, "Suggested links")).toHaveCount(2);
    // The newest found first, until another order is chosen.
    expect(asked.at(-1)).toBe("found_at desc false");
    await sortBy(page, isMobile, "Strength", "Strength, weakest first");
    await expect(page).toHaveURL(/[?&]sort=strength\b/);
    await expect.poll(() => asked.at(-1)).toBe("strength asc false");
    // Dismissed has no Strength, so it is in its own order.
    await page.getByRole("radio", { name: /^Dismissed/ }).click();
    await expect.poll(() => asked.at(-1)).toBe("found_at desc true");
    await page.getByRole("radio", { name: /^To review/ }).click();
    await expect.poll(() => asked.at(-1)).toBe("strength asc false");

    if (isMobile) return;
    // The table's columns are the User's own.
    await page.getByRole("button", { name: "Columns" }).click();
    await page.getByRole("menuitemcheckbox", { name: "Candidates" }).click();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("columnheader", { name: "Candidates" })).toHaveCount(0);
    await expect
      .poll(async () => (await (await page.request.get("/api/me")).json()).preferences.list_views.suggested_links?.hidden_columns)
      .toEqual(["count"]);
  });

  test("a row opens its Sheet, where a candidate is picked and linked, or the row dismissed", async ({ page, isMobile }) => {
    const release = await makeRelease(page);
    const sent = await mock(page, [
      link(release, 2, [candidate("9002", "weak", { track_comparison: [["agrees", "differs"]] }), candidate("9003", "weak", { linked_to: { id: 99, name: "Ghost Notes (2nd press)", has_linked_source: null } })], null),
    ]);
    await page.goto("/suggested-links");
    const row = listRows(page, isMobile, "Suggested links").first();
    if (isMobile) await row.getByRole("button", { name: "Ghost Notes" }).click();
    else await row.getByRole("button", { name: "Choose…" }).click();
    const sheet = page.getByRole("dialog", { name: "Ghost Notes" });
    await expect(sheet).toBeVisible();
    await expect(sheet.getByText("Already linked to the Release")).toBeVisible();
    await expect(sheet.getByRole("radio").nth(1)).toBeDisabled();
    await expect(sheet.getByRole("button", { name: "Pick a candidate to link" })).toBeDisabled();
    await sheet.getByRole("radio").first().click();
    const beside = sheet.getByRole("table", { name: "Beside this Release" });
    await expect(beside).toContainText("This Release");
    await expect(beside).toContainText("1 of 2 within 5 s");
    await expect(beside).toContainText("Track 2 more than 5 s apart");
    await sheet.getByRole("button", { name: "Link to this Discogs release" }).click();
    await expect
      .poll(() => sent.find((r) => r.url().endsWith("/api/suggested-links/2/link"))?.postDataJSON())
      .toEqual({ external_id: "9002" });
    await expect(page.getByText(/Nothing was pulled/)).toBeVisible();

    await page.goto("/suggested-links?link=2");
    // The list marks its row (#1137).
    await expect(page.locator('[aria-current="true"]')).toContainText("Ghost Notes");
    await page.getByRole("dialog", { name: "Ghost Notes" }).getByRole("button", { name: /Dismiss: no match on Discogs/ }).click();
    await expect
      .poll(() => sent.find((r) => r.method() === "PATCH")?.postDataJSON())
      .toEqual({ dismissed: true });
  });

  test("a Link search starts from the Releases list's picks", async ({ page, isMobile }) => {
    await makeRelease(page);
    const sent = await mock(page, []);
    await page.goto("/releases?discogs=false");
    const rows = listRows(page, isMobile, "Releases");
    await expect(rows.first()).toBeVisible();
    if (isMobile) await rows.first().getByRole("checkbox").check();
    else await page.getByRole("checkbox", { name: "Pick every row on this page" }).check();
    const picks = page.getByRole("region", { name: "Picks" });
    await expect(picks).toBeVisible();
    const selectAll = picks.getByRole("button", { name: /Select all .* that match/ });
    if (await selectAll.isVisible()) await selectAll.click();
    await picks.getByRole("button", { name: "Find missing links…" }).click();
    const dialog = page.getByRole("dialog", { name: /^Find missing links for / });
    await expect(dialog.getByText("Releases to search")).toBeVisible();
    await expect(dialog).toContainText("2 linked to neither source");
    await dialog.getByRole("button", { name: "Search 12 Releases" }).click();
    await expect
      .poll(() => sent.find((r) => r.method() === "POST" && r.url().endsWith("/api/link-search"))?.postDataJSON())
      .toMatchObject({ source: "either", search_again: false, include_dismissed: false });
    await expect(page.getByText("Link search started")).toBeVisible();
  });
});
