import type { Page, Route } from "@playwright/test";

import { FakeAgent } from "./fake-agent";
import { choose, expect, listRows, pickFilter, signIn, type Smoker, sortBy, test } from "./support";

// Media libraries (#502): the section's list of libraries, and a library's
// Holdings with their counts, filters, sort, pages, a Holding's Sheet and an
// Administrator's picks. The library and the Release are real; the Holdings are
// mocked in the browser (`page.route`), since making them takes a Scan by a
// real Agent (the server's own tests cover the list's filters).

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

type Made = { libraryId: number; libraryName: string; releaseId: number; copyId: number; agent: FakeAgent };

/** A Media library on a connected Agent, and a Release with a Copy in the worker's Collection. */
async function make(page: Page, smoker: Smoker): Promise<Made> {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const { id: artistId } = await post<{ id: number }>(page, "/api/artists", {
    name: { original: `Smoke Ensemble ${stamp}`, variants: [] },
  });
  const release = await post<{ id: number }>(page, "/api/releases", {
    title: { original: "Ghost Notes", variants: [] },
    artist_credit: { entries: [{ artist_id: artistId }] },
    date: "2014",
    media: [{ position: 1, tracks: [{ position: 1, title: { original: "Overture", variants: [] } }] }],
  });
  const copy = await post<{ id: number }>(page, "/api/copies", {
    release_id: release.id,
    collection_id: smoker.collection.id,
  });
  const agent = await FakeAgent.register(page.request, "holdings");
  await agent.connect(page.request);
  const libraryName = `NAS ${stamp}`;
  const library = await post<{ id: number }>(page, "/api/media-libraries", {
    name: libraryName,
    agent_id: agent.id,
    root_path: agent.root,
  });
  return { libraryId: library.id, libraryName, releaseId: release.id, copyId: copy.id, agent };
}

const text = (original: string) => ({ original, variants: [], display: { value: original, tag: null } });
const credit = (name: string) => ({ display: name, original: name, entries: [] });

function rows(made: Made, smoker: Smoker) {
  const row = (id: number, title: string, extra: Record<string, unknown>) => ({
    id,
    release_id: made.releaseId,
    title: text(title),
    artist_credit: credit("Smoke Ensemble"),
    date: "2014",
    folder: `Smoke Ensemble/${title}`,
    number: 1,
    track_files: 10,
    extra_files: 2,
    size: 412_000_000,
    formats: [{ format: "flac", files: 10 }],
    lossless: true,
    tags_differ: false,
    paths_out_of_date: false,
    verdict: null,
    not_verified: false,
    copy: null,
    holding_only: true,
    pending_job_ids: [],
    unwritable_files: 0,
    created_at: "2026-11-19T10:00:00Z",
    ...extra,
  });
  return [
    row(9001, "Ghost Notes", {
      tags_differ: true,
      paths_out_of_date: true,
      verdict: "accurate",
      holding_only: false,
      copy: { copy_id: made.copyId, kind: "digital", collection_id: smoker.collection.id, collection_name: smoker.collection.name },
    }),
    row(9002, "Driftwood", { formats: [{ format: "mp3", files: 10 }], lossless: false, unwritable_files: 1 }),
    row(9003, "Harbour Lights", { formats: [{ format: "kept_as_is", files: 1 }], not_verified: true }),
  ];
}

const total = 120;

/** The library's Holdings, its counts and one Holding, mocked; each list request is kept in `asked`. */
async function mock(page: Page, made: Made, smoker: Smoker): Promise<URL[]> {
  const asked: URL[] = [];
  const holdings = rows(made, smoker);
  await page.route(`**/api/media-libraries/${made.libraryId}/holdings**`, (route: Route) => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith("/summary")) {
      return route.fulfill({
        json: {
          holdings: total,
          size: 49_000_000_000,
          tags_differ: 31,
          paths_out_of_date: 12,
          suspect: 4,
          unripped: 70,
          not_verified: 2,
          holding_only: 64,
          unwritable: 2,
        },
      });
    }
    if (url.pathname.endsWith("/ids")) {
      return route.fulfill({ json: { ids: Array.from({ length: total }, (_, i) => 9001 + i), total } });
    }
    asked.push(url);
    return route.fulfill({ json: { holdings, total } });
  });
  // The library's own counts, as a library of these Holdings would have them.
  await page.route(`**/api/media-libraries/${made.libraryId}`, async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    try {
      const response = await route.fetch();
      const library = (await response.json()) as Record<string, unknown>;
      await route.fulfill({
        response,
        json: { ...library, holding_count: total, holdings_size: 49_000_000_000, unwritable_holding_count: 2 },
      });
    } catch {
      // The test ended while the library was being fetched; nobody is waiting for it.
    }
  });
  await page.route("**/api/holdings/9001", (route) =>
    route.fulfill({
      json: {
        id: 9001,
        release_id: made.releaseId,
        media_library_id: made.libraryId,
        number: 1,
        folder: "Smoke Ensemble/Ghost Notes",
        newer_rip_id: null,
    followers: [],
        tags_differ: true,
        paths_out_of_date: true,
        files: [],
        rip_checks: [],
        pending_job_ids: [],
        created_at: "2026-11-19T10:00:00Z",
        updated_at: "2026-11-19T10:00:00Z",
      },
    }),
  );
  // One of its two discs' folders is read-only to the Agent (#1095).
  const file = (id: number, path: string, writable: boolean) => ({
    id,
    kind: "track",
    path,
    size: 9_000_000,
    sha256: "0".repeat(64),
    audio_hash: "0".repeat(64),
    writable,
  });
  await page.route("**/api/holdings/9002", (route) =>
    route.fulfill({
      json: {
        id: 9002,
        release_id: made.releaseId,
        media_library_id: made.libraryId,
        number: 1,
        folder: "Smoke Ensemble/Driftwood",
        newer_rip_id: null,
    followers: [],
        tags_differ: false,
        paths_out_of_date: false,
        files: [
          file(1, "Smoke Ensemble/Driftwood/CD1/01 Overture.mp3", true),
          file(2, "Smoke Ensemble/Driftwood/CD2/01 Overture.mp3", false),
        ],
        rip_checks: [],
        pending_job_ids: [],
        created_at: "2026-11-19T10:00:00Z",
        updated_at: "2026-11-19T10:00:00Z",
      },
    }),
  );
  return asked;
}

test("the section lists the libraries, a library is picked from them, and shows its Holdings and their counts", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  await mock(page, made, smoker);
  await page.goto("/media-libraries");
  // Desktops open the first library beside the column of them all; phones
  // list them (#528).
  if (isMobile) await expect(page.getByRole("heading", { level: 1, name: "Media libraries" })).toBeVisible();
  else await expect(page).toHaveURL(/\/media-libraries\/\d+/);
  const entry = page.getByRole("main").getByRole("link", { name: made.libraryName });
  await expect(entry).toContainText(made.libraryName);
  await entry.click();

  await expect(page).toHaveURL(new RegExp(`/media-libraries/${made.libraryId}$`));
  if (!isMobile) await expect(entry).toHaveAttribute("aria-current", "page");
  await expect(page.getByRole("heading", { level: 1, name: made.libraryName })).toBeVisible();
  await expect(page.getByText("120 Holdings", { exact: true })).toBeVisible();
  await expect(page.getByText("49 GB", { exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "31 with tags that differ" })).toBeVisible();

  const rows = listRows(page, isMobile, "Holdings");
  await expect(rows).toHaveCount(3);
  const row = (title: string) => rows.filter({ hasText: title });
  const first = row("Ghost Notes");
  await expect(first).toContainText("10 FLAC");
  await expect(first).toContainText("Accurate");
  await expect(row("Harbour Lights")).toContainText("1 kept as is");
  if (isMobile) await expect(first).toContainText("Tags and paths");
  else {
    await expect(first).toContainText("Tags differ");
    await expect(first).toContainText("Paths out of date");
    await expect(first).toContainText(smoker.collection.name);
    await expect(row("Driftwood")).toContainText("Holding only");
    await expect(row("Harbour Lights")).toContainText("Not verified");
  }
  await expect(page.getByText("Page 1 of 3")).toBeVisible();
  if (!isMobile) await expect(page.getByText("Holdings 1–50 of 120")).toBeVisible();
});

test("the counts and Filters filter the list, and a row opens its Holding's Sheet", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  const asked = await mock(page, made, smoker);
  await page.goto(`/media-libraries/${made.libraryId}`);
  const rows = listRows(page, isMobile, "Holdings");
  await expect(rows).toHaveCount(3);

  // A count applies its filter, which goes to the server and shows as a chip.
  await page.getByRole("link", { name: "12 with paths out of date" }).click();
  await expect(page).toHaveURL(/paths_out_of_date=true/);
  await expect.poll(() => asked.at(-1)?.searchParams.get("paths_out_of_date")).toBe("true");
  await expect(page.getByRole("button", { name: /^Remove Paths/ })).toBeVisible();

  // And so does a filter picked in Filters, with the first.
  await pickFilter(page, "Lossy");
  await expect(page).toHaveURL(/lossless=false/);
  await expect.poll(() => asked.at(-1)?.searchParams.get("lossless")).toBe("false");
  expect(asked.at(-1)?.searchParams.get("paths_out_of_date")).toBe("true");

  // A row opens its Holding's Sheet, at its own address; closing it goes back.
  const row = rows.filter({ hasText: "Ghost Notes" });
  if (isMobile) await row.getByRole("button", { name: "Ghost Notes" }).click();
  else await row.locator("td").nth(3).click();
  await expect(page).toHaveURL(/holding=9001/);
  const sheet = page.getByRole("dialog", { name: "Ghost Notes" });
  await expect(sheet.getByRole("heading", { name: "Ghost Notes" })).toBeVisible();
  // The list marks its row (#1137).
  await expect(page.locator('[aria-current="true"]')).toContainText("Ghost Notes");
  await expect(sheet.getByRole("list", { name: /^Not yet as/ })).toContainText("Tags differ");
  await expect(sheet.getByRole("button", { name: "Fix tags" })).toBeVisible();
  await expect(sheet.getByRole("button", { name: "Preview rename" })).toBeVisible();
  await sheet.getByRole("button", { name: isMobile ? "Back to Holdings" : "Close" }).click();
  await expect(sheet).toHaveCount(0);
  await expect(page).not.toHaveURL(/holding=/);
  await expect(page).toHaveURL(/paths_out_of_date=true/);
});

test("Holdings sort by Verdict and by what is to do to their files", async ({ page, smoker, isMobile }) => {
  // #1232.
  const made = await make(page, smoker);
  const asked = await mock(page, made, smoker);
  await page.goto(`/media-libraries/${made.libraryId}`);
  await expect(listRows(page, isMobile, "Holdings")).toHaveCount(3);
  for (const [header, option, sort, order] of [
    ["Verdict", "Verdict, worst first", "verdict", "asc"],
    ["Verdict", "Verdict, best first", "verdict", "desc"],
    ["Files", "Files, most pressing first", "file_state", "desc"],
    ["Files", "Files, least pressing first", "file_state", "asc"],
  ] as const) {
    await sortBy(page, isMobile, header, option);
    await expect.poll(() => [asked.at(-1)?.searchParams.get("sort"), asked.at(-1)?.searchParams.get("order")]).toEqual([sort, order]);
  }
});

test("Holdings with files the Agent can't write: the notice, its count, the filter and the Sheet", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  const asked = await mock(page, made, smoker);
  await page.goto(`/media-libraries/${made.libraryId}`);
  const rows = listRows(page, isMobile, "Holdings");
  await expect(rows).toHaveCount(3);
  // On the Holdings tab: how many, and which rows (#1097).
  const notice = page.getByText("2 Holdings have files the Agent can't write");
  await expect(notice).toBeVisible();
  await expect(rows.filter({ hasText: "Driftwood" })).toContainText(isMobile ? "Can't write files" : "Can't write 1 file");

  // Show them applies the filter, which goes to the server.
  await page.getByRole("link", { name: "Show them" }).click();
  await expect(page).toHaveURL(/unwritable=true/);
  await expect.poll(() => asked.at(-1)?.searchParams.get("unwritable")).toBe("true");
  await expect(page.getByRole("button", { name: /^Remove Permissions/ })).toBeVisible();

  // Dismissed, it stays away in this browser; the count still leads to them.
  await page.getByRole("button", { name: "Dismiss" }).click();
  await expect(notice).toHaveCount(0);
  await page.goto(`/media-libraries/${made.libraryId}`);
  const count = page.getByRole("link", { name: "2 with files the Agent can't write" });
  await expect(count).toBeVisible();
  await expect(notice).toHaveCount(0);
  await count.click();
  await expect(page).toHaveURL(/unwritable=true/);

  // The Holding's Sheet says which folder, and marks its file.
  await page.goto(`/media-libraries/${made.libraryId}?holding=9002`);
  const sheet = page.getByRole("dialog", { name: "Ghost Notes" });
  await expect(sheet).toContainText("The Agent can't write 1 file of 2");
  await expect(sheet).toContainText("Smoke Ensemble/Driftwood/CD2/ · 1 file");
  await sheet.getByRole("button", { name: "2 files" }).click();
  await expect(sheet.getByText("The Agent can't write it")).toHaveCount(1);
});

test("an Administrator picks Holdings, then every one that matches", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  await mock(page, made, smoker);
  await page.goto(`/media-libraries/${made.libraryId}`);
  const rows = listRows(page, isMobile, "Holdings");
  await rows.getByRole("checkbox", { name: "Pick Ghost Notes" }).click();
  const picked = page.getByRole("region", { name: "Picks" });
  await expect(picked).toContainText("1 picked");
  await rows.getByRole("checkbox", { name: "Pick Driftwood" }).click();
  await rows.getByRole("checkbox", { name: "Pick Harbour Lights" }).click();
  await expect(picked).toContainText("3 picked");
  await picked.getByRole("button", { name: `Select all ${total} that match` }).click();
  await expect(picked).toContainText(`All ${total} that match are picked`);
  await picked.getByRole("button", { name: "Clear" }).click();
  await expect(picked).toHaveCount(0);
});

test("someone who isn't an Administrator sees the Holdings, without picks", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  await signIn(page, `${smoker.name} member`, { admin: false });
  await mock(page, made, smoker);
  await page.goto(`/media-libraries/${made.libraryId}`);
  await expect(page.getByTestId("admin-notice")).toContainText("Only an Administrator can scan this Media library");
  const rows = listRows(page, isMobile, "Holdings");
  await expect(rows).toHaveCount(3);
  await expect(rows.getByRole("checkbox")).toHaveCount(0);
  // Its Copy is in the worker's Collection, which this User may see (edit by default).
  if (!isMobile) await expect(rows.filter({ hasText: "Ghost Notes" })).toContainText(smoker.collection.name);
});

// Bulk jobs (#524, #520): the picks bar starts one, its page is its dry run
// and then its progress. The bulk job API is mocked too, since a real one
// needs real Holdings.

const bulkId = 990_001;

function bulkJob(made: Made, state: string, { counts: more, ...extra }: Record<string, unknown> = {}) {
  const counts = {
    holdings: 3, surveying: 0, planned: 2, skipped: 1, refused: 0, cancelled: 0,
    queued: 0, running: 0, succeeded: 0, failed: 0,
    moves: 21, left: 2, brought: 0, trashed: 0, left_behind_truncated: 0,
  };
  return {
    id: bulkId,
    media_library_id: made.libraryId,
    action: "rename",
    left_behind: "leave",
    state,
    counts: { ...counts, ...(more as object) },
    survey_job_ids: [],
    created_at: new Date().toISOString(),
    planned_at: new Date().toISOString(),
    ...extra,
  };
}

const item = (position: number, folder: string, extra: Record<string, unknown> = {}) => ({
  position,
  holding_id: 9001 + position,
  folder,
  state: "planned",
  kept: [],
  plan: {
    old_folder: folder,
    new_folder: folder.replace("/", "/2014 - "),
    moves: [{ from: `${folder}/01 - Overture.flac`, to: `${folder.replace("/", "/2014 - ")}/01 - Overture.flac` }],
    move_count: 10,
    left_behind: [],
    left_behind_truncated: false,
    files: [],
    file_count: 0,
    skipped: [],
  },
  ...extra,
});

/** The bulk job's API, mocked: made, planned, then running once executed. Each request body is kept in `bodies`. */
async function mockBulk(page: Page, made: Made) {
  const bodies: { create?: Record<string, unknown>; executed: boolean } = { executed: false };
  const items = [
    item(0, "Smoke Ensemble/Ghost Notes", {
      plan: {
        ...item(0, "Smoke Ensemble/Ghost Notes").plan,
        left_behind: [
          { path: "Smoke Ensemble/Ghost Notes/notes.txt", kind: "file", fate: "left" },
          { path: "Smoke Ensemble/Ghost Notes/artist.jpg", kind: "link", fate: "left", why: "a link: never followed" },
        ],
      },
    }),
    item(1, "Smoke Ensemble/Night Drive"),
    item(2, "Smoke Ensemble/Quiet Hours", { state: "skipped", reason: "Its paths are up to date already.", plan: null }),
  ];
  const job = () =>
    bodies.executed
      ? bulkJob(made, "running", { executed_at: new Date().toISOString(), counts: { planned: 0, succeeded: 1, running: 1 } })
      : bulkJob(made, "planned");
  await page.route(`**/api/media-libraries/${made.libraryId}/bulk-jobs`, async (route) => {
    if (route.request().method() !== "POST") return route.fallback();
    bodies.create = route.request().postDataJSON();
    return route.fulfill({ status: 201, json: bulkJob(made, "surveying") });
  });
  await page.route("**/api/bulk-jobs**", async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname === "/api/bulk-jobs") {
      // The one there is isn't over, and hasn't failed.
      const none = url.searchParams.get("active") === "false" || url.searchParams.get("failed") === "true";
      return route.fulfill({ json: none ? { bulk_jobs: [], total: 0 } : { bulk_jobs: [job()], total: 1 } });
    }
    if (url.pathname === `/api/bulk-jobs/${bulkId}/execute`) {
      bodies.executed = true;
      return route.fulfill({ status: 202, json: job() });
    }
    if (url.pathname === `/api/bulk-jobs/${bulkId}/items/0`) return route.fulfill({ json: items[0] });
    if (url.pathname === `/api/bulk-jobs/${bulkId}/items`) {
      const q = url.searchParams.get("q")?.toLowerCase() ?? "";
      const shown = (url.searchParams.get("left_behind") === "true" ? [items[0]] : items).filter((one) =>
        one.folder.toLowerCase().includes(q),
      );
      if (url.searchParams.get("sort") === "folder" && url.searchParams.get("order") === "desc") shown.reverse();
      return route.fulfill({ json: { items: shown, total: shown.length } });
    }
    if (url.pathname === `/api/bulk-jobs/${bulkId}`) return route.fulfill({ json: job() });
    return route.fallback();
  });
  return bodies;
}

test("an Administrator renames picked Holdings: the dry run, then executing it", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  await mock(page, made, smoker);
  const bodies = await mockBulk(page, made);
  await page.goto(`/media-libraries/${made.libraryId}`);
  for (const title of ["Ghost Notes", "Driftwood", "Harbour Lights"]) {
    await listRows(page, isMobile, "Holdings").getByRole("checkbox", { name: `Pick ${title}` }).click();
  }
  const picked = page.getByRole("region", { name: "Picks" });
  await expect(picked).toContainText("3 picked");
  await picked.getByRole("button", { name: "Rename…" }).click();

  await expect(page).toHaveURL(new RegExp(`/jobs/bulk/${bulkId}$`));
  expect(bodies.create).toMatchObject({ action: "rename", holding_ids: [9001, 9002, 9003] });
  await expect(page.getByRole("heading", { level: 1, name: "Rename 3 Holdings" })).toBeVisible();
  await expect(page.getByText("Dry run ready", { exact: true })).toBeVisible();
  await expect(page.getByText("Holdings to rename")).toBeVisible();
  await expect(page.getByText("files left behind", { exact: true })).toBeVisible();
  await expect(page.getByTestId("left-behind-choice")).toContainText("leave them where they are");

  const rows = listRows(page, isMobile, "Holdings");
  await expect(rows).toHaveCount(3);
  await expect(rows.nth(0)).toContainText("Smoke Ensemble/2014 - Ghost Notes");
  await expect(rows.nth(0)).toContainText("2 left behind");
  await expect(rows.nth(2)).toContainText("Its paths are up to date already.");
  await rows.nth(0).getByRole("button", { name: "Details of Smoke Ensemble/Ghost Notes" }).click();
  const list = page.getByRole(isMobile ? "list" : "table", { name: "Holdings" });
  await expect(list).toContainText("notes.txt");
  await expect(list).toContainText("a link: never followed");

  // By folder, and sorted by it.
  await sortBy(page, isMobile, "Folder", "Folder, Z–A");
  await expect(rows.first()).toContainText("Quiet Hours");
  const field = page.getByRole("searchbox", { name: "Filter Holdings" });
  await expect(field).toHaveAttribute("placeholder", "Filter folders…");
  await field.fill("night");
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toContainText("Smoke Ensemble/2014 - Night Drive");
  await field.fill("nothing here");
  await expect(page.getByText("No Holdings match")).toBeVisible();
  await page.getByRole("button", { name: "Reset filters" }).last().click();
  await expect(rows).toHaveCount(3);

  // Executing it: one job per Holding, followed live.
  await page.getByRole("button", { name: "Rename 2 Holdings" }).click();
  await expect.poll(() => bodies.executed).toBe(true);
  await expect(page.getByRole("list", { name: "How far it is" })).toContainText("1 renamed");
  // Stopping it asks first.
  await page.getByRole("button", { name: "Stop Bulk job" }).click();
  const ask = page.getByRole("alertdialog", { name: "Stop this Bulk job?" });
  await expect(ask.getByRole("button", { name: "Stop Bulk job" })).toBeVisible();
  await ask.getByRole("button", { name: "Cancel" }).click();
  await expect(ask).toBeHidden();
});

test("copying picked Holdings asks for the library to copy them to", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  const car = await FakeAgent.register(page.request, "car");
  await car.connect(page.request);
  const otherName = `Car ${Date.now()}`;
  const other = await post<{ id: number }>(page, "/api/media-libraries", {
    name: otherName,
    agent_id: car.id,
    root_path: car.root,
  });
  await mock(page, made, smoker);
  const bodies = await mockBulk(page, made);
  await page.goto(`/media-libraries/${made.libraryId}`);
  await listRows(page, isMobile, "Holdings").getByRole("checkbox", { name: "Pick Ghost Notes" }).click();
  await page.getByRole("region", { name: "Picks" }).getByRole("button", { name: "Copy to…" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "Copy 1 Holding to another Media library" })).toBeVisible();
  await choose(dialog.getByRole("combobox"), page.getByRole("option").filter({ hasText: otherName }));
  await dialog.getByRole("button", { name: "Plan the copy" }).click();
  await expect(page).toHaveURL(new RegExp(`/jobs/bulk/${bulkId}$`));
  expect(bodies.create).toMatchObject({ action: "copy", holding_ids: [9001], target_media_library_id: other.id });
});

test("Jobs › Bulk jobs lists them, for an Administrator", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  await mockBulk(page, made);
  await page.goto("/jobs");
  await page.getByRole("navigation", { name: "Jobs" }).getByRole("link", { name: /Bulk jobs/ }).click();
  await expect(page).toHaveURL(/\/jobs\/bulk$/);
  const job = listRows(page, isMobile, "Bulk jobs").filter({ hasText: "Rename 3 Holdings" });
  await expect(job).toHaveCount(1);
  await expect(job).toContainText("Dry run ready");

  // The same four as Jobs, opening on Active.
  const show = page.getByRole("radiogroup", { name: "Bulk jobs to show" });
  await expect(show.getByRole("radio")).toHaveText([/^Active/, "Finished", "Failed", "All"]);
  await expect(show.getByRole("radio", { name: "Active" })).toBeChecked();
  await show.getByRole("radio", { name: "Finished" }).click();
  await expect(page.getByText("No Bulk jobs finished")).toBeVisible();
  // A filter with nothing in it says so, and resets.
  await page.goto(`/jobs/bulk?view=failed&library=${made.libraryId}`);
  await expect(page.getByText("No Bulk jobs match")).toBeVisible();
  // The empty list's, after the one beside the filter's chip.
  await page.getByRole("button", { name: "Reset filters" }).last().click();
  await expect(page.getByText("No Bulk jobs failed")).toBeVisible();
  await show.getByRole("radio", { name: "All" }).click();

  // A column hidden stays hidden.
  if (!isMobile) {
    const progress = page.getByRole("columnheader", { name: "Progress" });
    await expect(progress).toBeVisible();
    await page.getByRole("button", { name: "Columns" }).click();
    await page.getByRole("menuitemcheckbox", { name: "Progress" }).click();
    await expect(progress).toHaveCount(0);
    await page.keyboard.press("Escape");
    await page.reload();
    await expect(job).toHaveCount(1);
    await expect(progress).toHaveCount(0);
  }
  await job.getByRole("link", { name: /Rename 3 Holdings/ }).click();
  await expect(page).toHaveURL(new RegExp(`/jobs/bulk/${bulkId}$`));

  await signIn(page, `${smoker.name} member`, { admin: false });
  await page.goto("/jobs/bulk");
  await expect(page.getByTestId("admin-notice")).toContainText("Only an Administrator can run Bulk jobs");
});

test("Jobs › Transfers lists them: waiting, failed with Retry, done, and stopped", async ({ page, smoker, isMobile }) => {
  const made = await make(page, smoker);
  const transfer = (id: number, extra: Record<string, unknown>) => ({
    id,
    kind: "copy",
    relayed: false,
    switched: false,
    state: "copying",
    source_agent_id: made.agent.id,
    target_agent_id: made.agent.id,
    source_media_library_id: made.libraryId,
    target_media_library_id: made.libraryId,
    holding_id: 9001,
    files: 24,
    bytes: 688_000_000,
    placed: 15,
    placed_bytes: 430_000_000,
    spooled: 0,
    created_at: new Date().toISOString(),
    ...extra,
  });
  const transfers = [
    transfer(801, { relayed: true, kind: "move", waiting_on: "agent", waiting_for: "the target Media library's Agent, which is offline" }),
    transfer(802, { state: "failed", error: "No room left on the device", placed: 3 }),
    transfer(803, { state: "succeeded", placed: 24, placed_bytes: 688_000_000 }),
    transfer(804, { state: "cancelled", stopped_by: "server", error: "its library is paused" }),
  ];
  const retried: number[] = [];
  const stopped: number[] = [];
  await page.route("**/api/transfers**", (route) => {
    const url = new URL(route.request().url());
    const retry = url.pathname.match(/\/api\/transfers\/(\d+)\/retry$/);
    if (retry) {
      retried.push(Number(retry[1]));
      return route.fulfill({ json: transfers[1] });
    }
    const stop = url.pathname.match(/\/api\/transfers\/(\d+)\/cancel$/);
    if (stop) {
      stopped.push(Number(stop[1]));
      Object.assign(transfers[0], { state: "cancelled", stopped_by: "user", waiting_on: null, waiting_for: null });
      return route.fulfill({ json: transfers[0] });
    }
    const states = url.searchParams.getAll("state");
    const shown = states.length ? transfers.filter((t) => states.includes(t.state as string)) : transfers;
    return route.fulfill({ json: { transfers: shown, total: shown.length } });
  });
  await page.route("**/api/holdings/9001", (route) =>
    route.fulfill({ json: { id: 9001, folder: "Smoke Ensemble/2014 - Ghost Notes", media_library_id: made.libraryId } }),
  );
  await page.goto("/jobs");
  await page.getByRole("navigation", { name: "Jobs" }).getByRole("link", { name: /Transfers/ }).click();
  await expect(page).toHaveURL(/\/jobs\/transfers$/);
  const rows = listRows(page, isMobile, "Transfers");
  // Active: what copies, removes or waits.
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toContainText("Waiting for Agent");
  await expect(rows.first()).toContainText("which is offline");
  await expect(rows.first()).toContainText("2014 - Ghost Notes");
  await page.getByRole("radiogroup", { name: "Transfers to show" }).getByRole("radio", { name: "All" }).click();
  await expect(rows).toHaveCount(4);
  const failed = rows.filter({ hasText: "Failed" });
  await expect(failed).toContainText("No room left on the device");
  await failed.getByRole("button", { name: "Retry" }).click();
  await expect.poll(() => retried).toEqual([802]);
  await expect(rows.filter({ hasText: "Done" })).toHaveCount(1);
  await page.getByRole("radiogroup", { name: "Transfers to show" }).getByRole("radio", { name: "Finished" }).click();
  await expect(rows).toHaveCount(2);
  await page.getByRole("radiogroup", { name: "Transfers to show" }).getByRole("radio", { name: "All" }).click();
  await expect(rows.filter({ hasText: "its library is paused" })).toContainText("Stopped");

  // Stop Transfer, in the row's More menu or in what it opens to on phones, asks first.
  const waiting = rows.filter({ hasText: "Waiting" });
  if (isMobile) {
    await waiting.getByRole("button", { name: /^Details/ }).click();
    await page.getByRole("button", { name: "Stop Transfer" }).click();
  } else {
    await waiting.getByRole("button", { name: "More actions" }).click();
    await page.getByRole("menuitem", { name: "Stop Transfer" }).click();
  }
  const ask = page.getByRole("alertdialog", { name: "Stop this Transfer?" });
  await expect(ask).toContainText("goes to that library's trash");
  await ask.getByRole("button", { name: "Stop Transfer" }).click();
  await expect.poll(() => stopped).toEqual([801]);
  await page.reload();
  await expect(rows.filter({ hasText: "Stopped by User" })).toHaveCount(1);
});
