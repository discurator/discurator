import type { Page } from "@playwright/test";

import { FakeAgent } from "./fake-agent";
import { cardFooter, choose, expect, listRows, pickFilter, signIn, test } from "./support";

// Mirrors (#1200): making one, and how it does on its own page, in the
// libraries column and on its source's page. The libraries are real and
// empty, so a new Mirror is in step at once. What it says while it copies,
// waits or needs an Administrator is mocked in the browser (`page.route`):
// getting there takes real files and days (the server's own tests cover it).

const unique = () => `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

async function agent(page: Page, prefix: string): Promise<FakeAgent> {
  const made = await FakeAgent.register(page.request, prefix);
  await made.connect(page.request, { version: "1.9.0", features: ["mirrors"] });
  return made;
}

type Library = { id: number; name: string };

/** An ordinary Media library on an Agent of its own. */
async function makeSource(page: Page): Promise<{ source: Library; basement: FakeAgent }> {
  const basement = await agent(page, "basement");
  const source = await post<Library>(page, "/api/media-libraries", {
    name: `Lossless ${unique()}`,
    agent_id: basement.id,
    root_path: `${basement.root}/music`,
  });
  return { source, basement };
}

/** A source, and a Mirror of it on another Agent. */
async function makeMirror(page: Page) {
  const { source, basement } = await makeSource(page);
  const cabin = await agent(page, "cabin");
  const mirror = await post<Library>(page, "/api/media-libraries", {
    name: `At the cabin ${unique()}`,
    agent_id: cabin.id,
    root_path: `${cabin.root}/music`,
    trash_retention_days: 30,
    follows: { kind: "mirror", source_media_library_id: source.id, max_mbit_per_second: 20 },
  });
  // Its folder is empty, so it starts by itself.
  await cabin.answerDryRun();
  await dryRun(page, mirror, null);
  return { source, basement, mirror, cabin };
}

/** Wait until the server has the library's dry run at `state`, or none. */
async function dryRun(page: Page, library: Library, state: string | null) {
  await expect
    .poll(async () => (await (await page.request.get(`/api/media-libraries/${library.id}`)).json()).follow_dry_run ?? null)
    .toBe(state);
}

type Json = Record<string, unknown>;

/** Patch libraries as the server answers them, in the list and by themselves; `patches` can change between loads. */
async function patchLibraries(page: Page, patches: Map<number, Json>) {
  const patched = (library: Json): Json => {
    const patch = patches.get(library.id as number);
    if (!patch) return library;
    const { follows, ...rest } = patch;
    return { ...library, ...rest, ...(follows ? { follows: { ...(library.follows as Json), ...follows } } : {}) };
  };
  await page.route(/\/api\/media-libraries(\/\d+)?$/, async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    try {
      const response = await route.fetch();
      const json = (await response.json()) as Json | Json[];
      await route.fulfill({ response, json: Array.isArray(json) ? json.map(patched) : patched(json) });
    } catch {
      // The test ended while it was being fetched; nobody is waiting for it.
    }
  });
}

/** The row that names `text`, whatever the list is at this width. */
const listFor = (page: Page, text: string) => page.locator("tr, li").filter({ hasText: text }).last();

const card = (page: Page, title: string) =>
  page.locator("section").filter({ has: page.getByRole("heading", { name: title, exact: true }) });

test("an Administrator makes a Mirror from its source's page, and its own page opens", async ({ page }) => {
  const { source, basement } = await makeSource(page);
  const cabin = await agent(page, "cabin");
  await page.goto(`/media-libraries/${source.id}`);
  await page.getByRole("button", { name: `More actions on ${source.name}` }).click();
  await page.getByRole("menuitem", { name: /Mirror it/ }).click();

  // The source is filled in, and nothing is asked that it decides.
  await expect(page.getByRole("radio", { name: /A Mirror of another/ })).toBeChecked();
  await expect(page.getByRole("combobox", { name: "Mirror of" })).toContainText(source.name);
  await expect(page.getByLabel(/Excluded paths/)).toHaveCount(0);

  // On its source's own machine it isn't an offsite copy, and nothing goes over a line.
  await choose(page.getByRole("combobox", { name: "Agent" }), basement.name);
  await expect(page.getByText(`On the same machine as ${source.name}`)).toBeVisible();
  await expect(page.getByLabel("Limit its speed")).toHaveCount(0);

  const name = `At the cabin ${unique()}`;
  await choose(page.getByRole("combobox", { name: "Agent" }), cabin.name);
  await expect(page.getByText(`On the same machine as ${source.name}`)).toHaveCount(0);
  await page.getByLabel("Name", { exact: true }).fill(name);
  await page.getByLabel("Root").fill(`${cabin.root}/music`);
  await page.getByLabel("Limit its speed").click();
  await page.getByLabel("Highest speed").fill("50");
  await page.getByLabel("Only copy at certain hours").click();
  await choose(page.getByRole("combobox", { name: "From" }), /^(23:00|11:00 PM)$/);
  await expect(page.getByLabel(`Keep what ${source.name} removes for`)).toHaveValue("30");

  const making = page.waitForRequest((r) => r.method() === "POST" && r.url().endsWith("/api/media-libraries"));
  await page.getByRole("button", { name: "Create Mirror" }).click();
  expect((await making).postDataJSON()).toMatchObject({
    name,
    trash_retention_days: 30,
    verify_schedule: { every: "monthly", day: 1, hour: 3 },
    follows: {
      kind: "mirror",
      source_media_library_id: source.id,
      max_mbit_per_second: 50,
      copying_hours: { from: 23, to: 6 },
    },
  });

  // Its folder is looked at first; it's empty, so its page opens, on how it's kept in step.
  await expect(page.getByRole("heading", { name: `Make ${name} a Mirror of ${source.name}` })).toBeVisible();
  await cabin.answerDryRun();
  await expect(page.getByRole("heading", { name, level: 1, exact: true })).toBeVisible();
  await expect(page).toHaveURL(/:\d+\/media-libraries\/\d+$/);
  await expect(card(page, `Keeping in step with ${source.name}`)).toContainText("byte for byte");
  await expect(card(page, "What it protects")).toContainText("50 Mbit/s");
  await expect(page.getByRole("button", { name: "Start Scan" })).toHaveCount(0);
  const tabs = page.getByRole("navigation", { name, exact: true });
  await expect(tabs.getByRole("link")).toHaveText([/^Mirror/, /^Holdings/, /^Restore/, /^History/]);
  await tabs.getByRole("link", { name: /^Holdings/ }).click();
  await expect(page.getByText(`No Holdings in ${name} yet`)).toBeVisible();
});

/** A Mirror made in a folder that isn't looked at yet. */
async function makeWaiting(page: Page) {
  const { source } = await makeSource(page);
  const cabin = await agent(page, "cabin");
  const mirror = await post<Library>(page, "/api/media-libraries", {
    name: `At the cabin ${unique()}`,
    agent_id: cabin.id,
    root_path: `${cabin.root}/music`,
    trash_retention_days: 30,
    follows: { kind: "mirror", source_media_library_id: source.id },
  });
  return { source, mirror, cabin };
}

test("a folder that has files is read first, and becomes a Mirror once an Administrator says so", async ({ page }) => {
  const { source, mirror, cabin } = await makeWaiting(page);
  await page.goto(`/settings/media-libraries/${mirror.id}`);
  await expect(page.getByRole("heading", { name: `Make ${mirror.name} a Mirror of ${source.name}` })).toBeVisible();
  await expect(card(page, "Reading the folder")).toContainText("You can leave this page");
  await expect(page.getByRole("button", { name: "Stop dry run" })).toBeVisible();

  await cabin.answerDryRun(["Mine/notes.txt", "Mine/scan.pdf"]);
  await expect(page.getByText(`not ${source.name}'s, left alone`)).toBeVisible();
  await expect(listFor(page, "Mine/notes.txt")).toContainText(`Not ${source.name}'s. Stays as it is`);
  await expect(page.getByRole("button", { name: "Discard dry run" })).toBeVisible();

  // Its own page says what it waits for, and leads back.
  await page.goto(`/media-libraries/${mirror.id}`);
  const step = card(page, `Keeping in step with ${source.name}`);
  await expect(step).toContainText("Dry run ready");
  await expect(page.getByRole("button", { name: "Verify now" })).toHaveCount(0);
  await step.getByRole("link", { name: "Open dry run" }).click();

  // The folder is looked at once more, and then it's a Mirror.
  await page.getByRole("button", { name: "Make Mirror" }).click();
  await expect(page.getByText("Looking at the folder once more")).toBeVisible();
  await cabin.answerListing(2);
  await expect(page.getByRole("heading", { name: mirror.name, level: 1, exact: true })).toBeVisible();
  await expect(card(page, `Keeping in step with ${source.name}`)).toContainText("byte for byte");
});

test("discarding the dry run of a new Mirror leaves no library", async ({ page }) => {
  const { mirror, cabin } = await makeWaiting(page);
  await cabin.answerDryRun(["Mine/notes.txt"]);
  await dryRun(page, mirror, "waiting");
  await page.goto(`/settings/media-libraries/${mirror.id}`);
  await page.getByRole("button", { name: "Discard dry run" }).click();
  await expect(page).toHaveURL(/\/settings\/media-libraries$/);
  await expect(page.getByText("Its folder is as it was.")).toBeVisible();
  await expect(page.getByRole("listitem").filter({ hasText: mirror.name })).toHaveCount(0);
});

test("a library becomes a Mirror after a dry run, or stays as it was", async ({ page }) => {
  const { source } = await makeSource(page);
  const { source: old, basement: attic } = await makeSource(page);
  await page.goto(`/settings/media-libraries/${old.id}`);
  await page.getByRole("button", { name: "Make it a Mirror…" }).click();
  const dialog = page.getByRole("dialog");
  await choose(dialog.getByRole("combobox", { name: "Mirror of" }), source.name);
  await expect(dialog).toContainText(`Rips, Scans, renames and tag fixes then happen in ${source.name}`);
  await dialog.getByRole("button", { name: "Do a dry run" }).click();
  await expect(page.getByRole("heading", { name: `Make ${old.name} a Mirror of ${source.name}` })).toBeVisible();
  await attic.answerDryRun(["Mine/notes.txt"]);
  await expect(page.getByText("not in any Holding, left alone")).toBeVisible();

  // Discarded, it's the library it was, with its settings.
  await page.getByRole("button", { name: "Discard dry run" }).click();
  await expect(page.getByRole("button", { name: "Make it a Mirror…" })).toBeVisible();
  await expect(page.getByLabel("Name", { exact: true })).toHaveValue(old.name);
});

test("what is in the way of becoming a Mirror is said before the dry run", async ({ page }) => {
  const { source, mirror } = await makeMirror(page);
  await makeSource(page);
  await page.goto(`/settings/media-libraries/${source.id}`);
  await page.getByRole("button", { name: "Make it a Mirror…" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("It can't become a Mirror yet");
  await expect(dialog).toContainText(`${mirror.name} is its Mirror, and a Mirror can't have any.`);
  await expect(dialog.getByRole("button", { name: "Do a dry run" })).toBeDisabled();
});

test("a dry run says what happens to each file, and asks before it trashes Holdings", async ({ page }) => {
  // Mocked: it takes Holdings the other library hasn't got.
  const { source } = await makeSource(page);
  const { source: old } = await makeSource(page);
  await patchLibraries(page, new Map([[old.id, { follow_dry_run: "waiting", trash_retention_days: 30 }]]));
  const some = (files: number, bytes = files * 1_000_000) => ({ files, bytes });
  const run = {
    media_library_id: old.id,
    source_media_library_id: source.id,
    kind: "mirror",
    new_library: false,
    state: "waiting",
    revision: 4,
    created_at: ago(0, 1),
    read: some(36_665),
    total: some(36_665),
    changed: "source",
    summary: {
      kept: some(36_512),
      moved: some(88),
      copied: some(1652),
      replaced: some(9),
      left_alone: some(3),
      removed: some(62),
      removed_holdings: 6,
      trashed: some(62),
      unread_files: 0,
    },
  };
  const holding = {
    holding_id: 1,
    release_id: 1,
    title: { original: "Ferry Songs", variants: [], display: { value: "Ferry Songs", tag: null } },
    artist_credit: null,
    folder: "Ferry Songs",
    number: 1,
    files: 12,
    bytes: 318_000_000,
  };
  await page.route(/\/follow-dry-run$/, (route) => route.fulfill({ json: run }));
  await page.route(/\/follow-dry-run\/holdings/, (route) => route.fulfill({ json: { removals: [holding], total: 6 } }));
  await page.route(/\/follow-dry-run\/files/, (route) => {
    const params = new URL(route.request().url()).searchParams;
    const files = params.getAll("kind").map((kind) => ({
      kind,
      path: `${kind}/01.flac`,
      size: 2_000_000,
      bytes: 2_000_000,
      ...(kind === "moved" && { from_path: "Old/01.flac" }),
      ...(kind === "replaced" && { replaces_size: 1_000_000 }),
    }));
    const found = files.filter((file) => file.path.includes(params.get("q") ?? ""));
    return route.fulfill({ json: { files: found, total: found.length } });
  });
  await page.goto(`/settings/media-libraries/${old.id}`);
  await expect(page.getByText(`${source.name} changed after the first one`)).toBeVisible();
  await expect(listFor(page, "Ferry Songs")).toContainText("12 files");

  const make = page.getByRole("button", { name: "Make Mirror and trash 6 Holdings" });
  await expect(make).toBeDisabled();
  await page.getByRole("checkbox", { name: "Move these 6 Holdings to the trash" }).click();
  await expect(make).toBeEnabled();

  await page.getByRole("radio", { name: /^Moved/ }).click();
  await expect(listFor(page, "moved/01.flac")).toContainText("Moved from Old/01.flac");

  // As many to copy as the numbers say: with those that take another's place.
  await page.getByRole("radio", { name: /^Files to the trash/ }).click();
  await expect(listFor(page, "replaced/01.flac")).toContainText(/trash\s*1 MB/);
  await page.getByRole("radio", { name: /^To copy 1,661/ }).click();
  await expect(listFor(page, "replaced/01.flac")).toContainText("in place of one that differs");
  await expect(listFor(page, "copied/01.flac")).toContainText("2 MB");
  const filter = page.getByRole("searchbox", { name: "Filter files" });
  await filter.fill("replaced");
  await expect(page).toHaveURL(/q=replaced/);
  await expect(page.getByText("copied/01.flac")).toHaveCount(0);
  await filter.fill("nothing like it");
  await expect(page.getByText("No files match")).toBeVisible();
  await page.getByRole("button", { name: "Reset filters" }).click();
  await expect(page.getByText("copied/01.flac")).toBeVisible();
  await page.route(/\/follow-dry-run\/confirm$/, (route) => route.fulfill({ json: { ...run, state: "confirming" } }));
  const confirming = page.waitForRequest(/\/follow-dry-run\/confirm$/);
  await make.click();
  expect((await confirming).postDataJSON()).toEqual({ revision: 4 });
});

test("the libraries column and its source's page say how a Mirror does", async ({ page, isMobile }) => {
  const { source, mirror, cabin } = await makeMirror(page);
  // The column has it right after its source.
  await page.goto(isMobile ? "/media-libraries" : `/media-libraries/${source.id}`);
  const column = page.getByRole("listitem").filter({ hasText: `Mirror of ${source.name}` });
  await expect(column).toContainText(mirror.name);
  await expect(column).toContainText("In step");

  // Its source names it, above the tabs.
  if (isMobile) await page.goto(`/media-libraries/${source.id}`);
  const mirrors = page.getByRole("list", { name: "Its Mirrors" });
  await expect(mirrors).toContainText(`on ${cabin.name}`);
  await expect(mirrors).toContainText("In step");
  await mirrors.getByRole("link", { name: mirror.name }).click();
  await expect(page.getByRole("heading", { name: mirror.name, level: 1 })).toBeVisible();
});

test("a Mirror's settings are its own, and deleting it says what stays", async ({ page, isMobile }) => {
  const { source, mirror, cabin } = await makeMirror(page);
  await page.goto("/settings/media-libraries");
  await expect(page.getByRole("listitem").filter({ hasText: mirror.name })).toContainText(`Mirror of ${source.name}`);
  await page.goto(`/settings/media-libraries/${mirror.id}`);
  await expect(page.getByText(`Mirror of ${source.name} · 0 Holdings`)).toBeVisible();
  await expect(page.getByRole("link", { name: "Naming and tags" })).toHaveCount(0);
  await expect(page.getByLabel("Highest speed")).toHaveValue("20");

  await page.getByLabel("Limit its speed").click();
  const saving = page.waitForRequest((r) => r.method() === "PUT");
  await cardFooter(page, isMobile, "Copying").getByRole("button", { name: "Save" }).click();
  expect((await saving).postDataJSON()).toMatchObject({
    follows: { source_media_library_id: source.id, max_mbit_per_second: null, copying_hours: null },
  });
  await expect(page.getByText(`Saved ${mirror.name}`)).toBeVisible();
  await expect(page.getByText("Off: it copies as fast as the line allows.")).toBeVisible();

  await page.getByRole("button", { name: "Delete Media library" }).click();
  const asks = page.getByRole("alertdialog");
  await expect(asks).toContainText(`Its files stay in ${cabin.root}/music on ${cabin.name}`);
  await asks.getByRole("button", { name: "Delete Mirror" }).click();
  await expect(page).toHaveURL(/\/settings\/media-libraries$/);
});

const ago = (days: number, hours = 0) => new Date(Date.now() - (days * 24 + hours) * 3_600_000).toISOString();

/** Two hours behind a source of 3,184 Holdings. */
const base = {
  state: "behind",
  behind: { holdings: 19, files: 214, bytes: 6_200_000_000 },
  behind_since: ago(0, 2),
  in_step_at: ago(1),
};

/** A Mirror whose page `as` loads with it standing as `follows` says. */
async function standing(page: Page) {
  const made = await makeMirror(page);
  const patches = new Map<number, Json>();
  await patchLibraries(page, patches);
  const as = async (follows: Json, library: Json = {}) => {
    patches.set(made.source.id, { holding_count: 3184, holdings_size: 1_240_000_000_000 });
    patches.set(made.mirror.id, { ...library, follows });
    await page.goto(`/media-libraries/${made.mirror.id}`);
  };
  return { ...made, as, step: card(page, `Keeping in step with ${made.source.name}`), main: page.getByRole("main") };
}

test("a Mirror's page says what waits to be copied, and how long it takes", async ({ page }) => {
  const { source, as, step, main } = await standing(page);
  await as({ ...base, estimate: { bytes_per_second: 2_000_000, seconds: 14_400, done_at: ago(-1) } }, { not_followed: 7 });
  await expect(step).toContainText("214 files, 6.2 GB behind");
  await expect(step).toContainText("Files of 19 Holdings");
  await expect(step).toContainText("About 4 hours");
  await expect(step).toContainText("7 Found albums");
  await expect(step.getByRole("link", { name: "Review them" })).toHaveAttribute("href", `/media-libraries/${source.id}/scan`);

  await as({
    ...base,
    in_step_at: null,
    behind: { holdings: 1197, files: 14_000, bytes: 780_000_000_000 },
  });
  await expect(main.getByText("First copy", { exact: true })).toBeVisible();
  await expect(step.getByRole("progressbar", { name: "The first copy" })).toBeVisible();
  await expect(step).toContainText("1,987 of 3,184 Holdings");

});

test("a Mirror's page says when copying carries on", async ({ page }) => {
  const { cabin, as, step, main } = await standing(page);
  const opens = new Date(Date.now() + 3 * 3_600_000).toISOString();
  await as({ ...base, held_back: "outside_hours", copying_hours: { from: 22, to: 6 }, copying_starts_at: opens });
  await expect(step).toContainText("Starts again");
  await expect(step).toContainText(/It copies from (22:00 to 06:00|10:00 PM to 06:00 AM)/);

  await cabin.disconnect();
  await as(base);
  await expect(main).toContainText(`${cabin.name} is offline`);
  await expect(step).toContainText(`for ${cabin.name} to come back`);
});

test("a Mirror's page says what needs an Administrator", async ({ page }) => {
  const { source, cabin, as, step, main } = await standing(page);
  await as({ ...base, held_back: "agent_outdated" });
  await expect(main.getByText("Needs an upgrade", { exact: true })).toBeVisible();
  await expect(main).toContainText(`${cabin.name}'s Agent is too old to keep a Mirror`);

  await as({ ...base, in_step_at: ago(9), problems: [{ kind: "behind", files: 214, since: ago(9), failing: [] }] });
  await expect(main.getByText("Behind for 9 days", { exact: true })).toBeVisible();
  await expect(main).toContainText("It hasn't been in step since");

  await as({
    ...base,
    behind: { holdings: 1, files: 3, bytes: 90_000_000 },
    problems: [{ kind: "failing_files", files: 3, since: ago(1), failing: [] }],
  });
  await expect(step).toContainText("3 files of 1 Holding, which keep failing");

  await as({ ...base, state: "paused", paused: "large_removal", removals: { holdings: 312, files: 3900, bytes: 1 } });
  await expect(main.getByText("Paused", { exact: true })).toBeVisible();
  await expect(step).toContainText(`when ${source.name} lost 312 Holdings at once`);
});

test("a Mirror's page says how its last verify went, and lists its latest repairs", async ({ page }) => {
  const { source, as, step } = await standing(page);
  const protects = card(page, "What it protects");
  const text = (value: string) => ({ original: value, variants: [], display: { value, tag: null } });
  const last = { started_at: ago(2), ended_at: ago(2), files: 38_206, files_total: 38_206, intact: 38_204, repaired: 2 };
  await as({ in_step_since: ago(0) }, { last_verify: { ...last, ended_at: null, files: 9551, intact: 9550, repaired: 1 } });
  await expect(step).toContainText(`Every Holding in ${source.name} is here, byte for byte. In step since`);
  await expect(protects).toContainText("Now: 9,551 of 38,206 files, 1 repaired so far");
  await expect(page.getByRole("button", { name: "Verify now" })).toBeDisabled();
  await as({ ...base }, { last_verify: { ...last, files: 9551, intact: 9548, repaired: 1 } });
  await expect(protects).toContainText("9,551 of 38,206 files checked, 9,548 intact, 1 repaired, 2 not repaired yet");

  const repairs = page.getByRole("list", { name: "Latest repairs" });
  const repair = { found: "missing", found_at: ago(2), repaired_at: ago(2) };
  await as(
    {
      repairs: [
        {
          ...repair,
          path: "Ida Vell/2004 - Northern Rooms/cover.jpg",
          holding_id: 1,
          title: text("Northern Rooms"),
          artist_credit: { display: "Ida Vell", parts: [] },
        },
        // Its Holding is gone, so it's told where it was.
        {
          ...repair,
          path: "Marlow & Finch/1998 - Harbour Lights/03 - Slow Tide.flac",
          holding_id: null,
          found: "audio_changed",
        },
      ],
    },
    { last_verify: last },
  );
  await expect(protects).toContainText("38,204 files intact, 2 repaired.");
  await expect(repairs).toContainText("Northern Rooms · Ida Vell");
  await expect(repairs).toContainText("Marlow & Finch/1998 - Harbour Lights");
  await expect(repairs).toContainText("03 - Slow Tide.flac");
  await expect(repairs).toContainText("Audio changed, repaired");
});

test("a Mirror's page opens before the Mirror has loaded, and says when it can't", async ({ page }) => {
  const { source, mirror } = await makeMirror(page);
  await page.goto("/media-libraries/" + source.id);
  await expect(page.getByRole("list", { name: "Its Mirrors" })).toBeVisible();
  let answer = () => {};
  const held = new Promise<void>((resolve) => (answer = resolve));
  await page.route(`**/api/media-libraries/${mirror.id}`, async (route) => {
    await held;
    await route.fulfill({ status: 500, json: { error: { code: "internal", message: "Something went wrong" } } });
  });
  await page.getByRole("list", { name: "Its Mirrors" }).getByRole("link", { name: mirror.name }).click();
  await expect(page.getByRole("heading", { name: `Keeping in step with ${source.name}` })).toBeVisible();
  await expect(page.getByRole("heading", { name: source.name, level: 1 })).toHaveCount(0);
  answer();
  const failed = page.getByRole("alert").filter({ hasText: "Couldn't load the Media library" });
  await expect(failed).toBeVisible({ timeout: 15_000 });
  await page.unroute(`**/api/media-libraries/${mirror.id}`);
  await failed.getByRole("button", { name: "Retry" }).click();
  await expect(page.getByRole("heading", { name: mirror.name, level: 1 })).toBeVisible();
});

test("a Mirror's Holdings say how each stands, with a filter and nothing to pick", async ({ page, isMobile }) => {
  const { mirror } = await makeMirror(page);
  const text = (original: string) => ({ original, variants: [], display: { value: original, tag: null } });
  const row = (id: number, title: string, following: Json) => ({
    id,
    release_id: 1,
    title: text(title),
    artist_credit: { display: "Marlow & Finch", original: "Marlow & Finch", entries: [] },
    date: "1998",
    folder: `Marlow & Finch/${title}`,
    number: 1,
    track_files: 13,
    extra_files: 1,
    size: 412_000_000,
    formats: [{ format: "flac", files: 13 }],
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
    following: { in_step: true, kept: false, waits_for: null, error: null, next_try_at: null, ...following },
  });
  const asked: URL[] = [];
  await page.route(`**/api/media-libraries/${mirror.id}/holdings**`, (route) => {
    asked.push(new URL(route.request().url()));
    return route.fulfill({
      json: {
        holdings: [
          row(9101, "Harbour Lights", {}),
          row(9102, "Northern Rooms", { in_step: false, waits_for: "turn" }),
          row(9103, "Paper Lanterns", { kept: true }),
          row(9104, "Tin Roof", {
            in_step: false,
            waits_for: "retry",
            error: "couldn't make /mnt/mirror/Marlow & Finch/Tin Roof: Permission denied (os error 13)",
            next_try_at: inDays(1),
          }),
        ],
        total: 4,
      },
    });
  });

  // A link from somewhere that doesn't know it's a Mirror still finds the list.
  await page.goto(`/media-libraries/${mirror.id}?q=harbour`);
  await expect(page).toHaveURL(new RegExp(`/media-libraries/${mirror.id}/holdings\\?q=harbour`));
  const rows = listRows(page, isMobile, "Holdings");
  await expect(rows.filter({ hasText: "Harbour Lights" })).toContainText("In step");
  await expect(rows.filter({ hasText: "Harbour Lights" })).toContainText("14 files");
  await expect(rows.filter({ hasText: "Northern Rooms" })).toContainText("Behind");
  await expect(rows.filter({ hasText: "Northern Rooms" })).toContainText("Waits its turn");
  await expect(rows.filter({ hasText: "Paper Lanterns" })).toContainText("Kept");
  await expect(rows.filter({ hasText: "Tin Roof" })).toContainText(
    isMobile ? "Couldn't be copied" : "Permission denied. Next try",
  );
  await expect(rows.first().getByRole("checkbox")).toHaveCount(0);

  await pickFilter(page, "Kept", "Mirror");
  await expect.poll(() => asked.at(-1)!.searchParams.get("kept")).toBe("true");

  // A sort of a column that a Mirror hasn't, as another library's list may have left (#1232).
  await page.goto(`/media-libraries/${mirror.id}/holdings?sort=verdict&order=desc`);
  await expect(rows).toHaveCount(4);
  expect(asked.at(-1)!.searchParams.get("sort")).toBeNull();
});

test("someone who isn't an Administrator sees how a Mirror does, and nothing to do", async ({ page }) => {
  const { source, mirror } = await makeMirror(page);
  await signIn(page, `Guest ${unique()}`, { admin: false });
  await page.goto(`/media-libraries/${mirror.id}`);
  await expect(page.getByText("Only an Administrator can verify this Mirror, restore from it or answer when it pauses.")).toBeVisible();
  await expect(card(page, `Keeping in step with ${source.name}`)).toBeVisible();
  await expect(page.getByRole("button", { name: "Verify now" })).toHaveCount(0);
  // To its settings, which are facts, and back (#1303).
  await page.getByRole("link", { name: "Settings", exact: true }).last().click();
  await expect(page).toHaveURL(new RegExp(`/settings/media-libraries/${mirror.id}$`));
  await expect(page.getByRole("heading", { level: 3, name: "Media library", exact: true })).toBeVisible();
  await page.getByRole("link", { name: "Open Media library" }).click();
  await expect(page).toHaveURL(new RegExp(`/media-libraries/${mirror.id}$`));
  await page.goto(`/media-libraries/${source.id}`);
  await expect(page.getByRole("list", { name: "Its Mirrors" })).toContainText(mirror.name);
  await expect(page.getByRole("button", { name: /More actions/ })).toHaveCount(0);
});

/** Paused: 312 of its Holdings would go. */
const paused = (holdings = 312) => ({
  ...base,
  state: "paused",
  paused: "large_removal",
  paused_at: ago(0, 1),
  removals: { holdings, files: holdings * 12, bytes: 118_000_000_000 },
  problems: [{ kind: "large_removal", files: holdings * 12, since: ago(0, 1), failing: [] }],
});
const inStep = { state: "in_step", behind: { holdings: 0, files: 0, bytes: 0 }, problems: [], paused: null, removals: null };

const gone = ["Harbour Lights", "Northern Rooms"].map((title, i) => ({
  holding_id: 9201 + i,
  release_id: 9301 + i,
  title: { original: title, variants: [], display: { value: title, tag: null } },
  artist_credit: { display: "Marlow & Finch", original: "Marlow & Finch", entries: [] },
  folder: `Marlow & Finch/1998 - ${title}`,
  number: 1,
  files: 14,
  bytes: 412_000_000,
  answer: null,
}));

/** A paused Mirror, whose answers the test takes: `answers` has each body, and `next` is how it stands after one. */
async function pausedMirror(page: Page) {
  const made = await makeMirror(page);
  const me = (await (await page.request.get("/api/me")).json()) as { id: number; name: string };
  const patches = new Map<number, Json>([[made.mirror.id, { holding_count: 3184, follows: paused() }]]);
  await patchLibraries(page, patches);
  const answers: Json[] = [];
  let refusal: string | undefined;
  const listed = { removals: gone as Json[], total: 312 };
  await page.route(`**/api/media-libraries/${made.mirror.id}/removals**`, (route) => route.fulfill({ json: listed }));
  await page.route(`**/api/media-libraries/${made.mirror.id}/resume`, async (route) => {
    const body = route.request().postDataJSON() as { removals: string };
    answers.push(body);
    if (refusal) return route.fulfill({ status: 409, json: { code: "conflict", message: refusal } });
    const keeps = body.removals === "keep";
    Object.assign(listed, { removals: [], total: 0 });
    const follows = {
      ...inStep,
      kept_holdings: keeps ? 312 : 0,
      last_answer: { removals: body.removals, answered_by: me.id, answered_at: new Date().toISOString() },
    };
    patches.set(made.mirror.id, { holding_count: 3184, follows });
    const library = (await (await page.request.get(`/api/media-libraries/${made.mirror.id}`)).json()) as Json;
    await route.fulfill({ json: { ...library, follows: { ...(library.follows as Json), ...follows } } });
  });
  return { ...made, me, patches, answers, listed, refuse: (message?: string) => (refusal = message) };
}

/** Open the status bar's list of tasks. */
async function openTasks(page: Page, isMobile: boolean) {
  if (isMobile) await page.getByRole("button", { name: /waiting for you/ }).click();
  else await page.getByRole("region", { name: "Status bar" }).getByRole("button", { name: /^Show \d/ }).click();
}

test("an Administrator keeps what a paused Mirror would remove, in one click", async ({ page }) => {
  const { source, mirror, me, answers } = await pausedMirror(page);
  // The source's page says what happened, and shows which.
  await page.goto(`/media-libraries/${source.id}`);
  await expect(page.getByText("312 Holdings went missing at once")).toBeVisible();
  await expect(page.getByRole("link", { name: "See which" })).toHaveAttribute("href", `/media-libraries/${mirror.id}/removals`);

  await page.goto(`/media-libraries/${mirror.id}`);
  const main = page.getByRole("main");
  await expect(main.getByText("Paused: 312 of its 3,184 Holdings would be removed")).toBeVisible();
  // Removing them isn't offered before they're listed.
  await expect(page.getByRole("button", { name: /^Remove/ })).toHaveCount(0);
  await page.getByRole("button", { name: "Keep all 312" }).click();
  await expect(page.getByText("Kept 312 Holdings")).toBeVisible();
  await expect(card(page, `Keeping in step with ${source.name}`)).toContainText(
    `It also keeps 312 Holdings that ${source.name} no longer has.`,
  );
  await expect(main).toContainText(`${me.name} chose to keep what ${source.name} had lost, today at`);
  await expect(main.getByText("would be removed")).toHaveCount(0);
  expect(answers).toEqual([{ removals: "keep" }]);
});

test("an Administrator removes them only from their list, and is asked again when more have gone", async ({ page, isMobile }) => {
  const { source, mirror, me, patches, answers, listed, refuse } = await pausedMirror(page);
  await page.goto(`/media-libraries/${mirror.id}`);
  await page.getByRole("link", { name: "See what would go" }).click();
  await expect(page.getByRole("heading", { name: "312 Holdings would be removed", level: 1 })).toBeVisible();
  const rows = listRows(page, isMobile, "Holdings");
  await expect(rows).toHaveCount(2);
  await expect(rows.first()).toContainText("Marlow & Finch/1998 - Harbour Lights");
  await expect(rows.first()).toContainText("14 files");

  const asks = page.getByRole("alertdialog");
  await page.getByRole("button", { name: "Remove 312 Holdings…" }).click();
  await expect(asks).toContainText("You can restore them until");
  await asks.getByRole("button", { name: "Cancel" }).click();
  await expect(asks).toHaveCount(0);
  expect(answers).toEqual([]);

  // More went between the page and the answer.
  refuse("340 Holdings would be removed now, not 312: look at them again");
  await page.getByRole("button", { name: "Remove 312 Holdings…" }).click();
  patches.set(mirror.id, { holding_count: 3184, follows: paused(340) });
  listed.total = 340;
  await asks.getByRole("button", { name: "Remove 312 Holdings" }).click();
  await expect(page.getByText(`28 more have gone from ${source.name} since you opened this`)).toBeVisible();
  await expect(page.getByRole("button", { name: "Keep all 340" })).toBeVisible();

  refuse(undefined);
  await page.getByRole("button", { name: "Remove 340 Holdings…" }).click();
  await asks.getByRole("button", { name: "Remove 340 Holdings" }).click();
  await expect(page.getByRole("heading", { name: "Nothing would be removed now", level: 1 })).toBeVisible();
  await expect(page.getByRole("main")).toContainText(`${me.name} chose to remove what ${source.name} had lost, today at`);
  expect(answers).toEqual([
    { removals: "remove", holdings: 312 },
    { removals: "remove", holdings: 340 },
  ]);
});

test("the status bar has a task for each thing a Mirror needs an Administrator for", async ({ page, isMobile }) => {
  const { mirror, patches } = await pausedMirror(page);
  const file = (n: number) => ({
    path: `Ellis Row/1983 - Evening Post/0${n}.flac`,
    holding_id: null,
    message: `couldn't write /mnt/music/Ellis Row/1983 - Evening Post/0${n}.flac: disk full`,
    failures: 3,
    next_try_at: ago(-1),
    size: 31_000_000,
  });
  await page.goto("/settings/media-libraries");
  const task = page.getByText(`${mirror.name} is paused`);
  await openTasks(page, isMobile);
  await expect(task).toBeVisible();
  await expect(page.getByText("312 of its 3,184 Holdings would be removed")).toBeVisible();

  patches.set(mirror.id, {
    follows: {
      ...base,
      in_step_at: ago(9),
      problems: [
        { kind: "behind", files: 214, since: ago(9), failing: [] },
        { kind: "failing_files", files: 2, since: ago(1), failing: [file(4), file(5)] },
      ],
    },
  });
  await page.reload();
  await openTasks(page, isMobile);
  await expect(page.getByText(`${mirror.name} is 9 days behind`)).toBeVisible();
  await expect(page.getByText(`2 files keep failing in ${mirror.name}`)).toBeVisible();
  await expect(page.getByText("Couldn't write: disk full")).toBeVisible();
  // It's solved, so it's gone.
  await expect(task).toHaveCount(0);

  // Its action opens the Mirror, which lists them, and Retry has them tried now.
  await page.getByText(`2 files keep failing in ${mirror.name}`).locator("xpath=ancestor::li[1]").getByRole("button", { name: "Open" }).click();
  await expect(page).toHaveURL(new RegExp(`/media-libraries/${mirror.id}$`));
  // The phone's drawer stays open over the page until it is closed.
  if (isMobile) await page.keyboard.press("Escape");
  const failing = page.getByRole("list", { name: "Files that keep failing" });
  await expect(failing.getByRole("listitem")).toHaveCount(2);
  await expect(failing).toContainText("disk full");
  await expect(failing).toContainText("31 MB");
  const again = page.waitForRequest((r) => r.method() === "POST" && r.url().endsWith(`/media-libraries/${mirror.id}/try-again`));
  await page.getByRole("button", { name: "Retry" }).click();
  await again;
  await expect(page.getByText("Trying them again")).toBeVisible();
});

test("someone who isn't an Administrator can read what would go, without the answers or the tasks", async ({ page, isMobile }) => {
  const { mirror } = await pausedMirror(page);
  await signIn(page, `Guest ${unique()}`, { admin: false });
  await page.goto(`/media-libraries/${mirror.id}`);
  await expect(page.getByText("until an Administrator says whether to keep them")).toBeVisible();
  await expect(page.getByRole("button", { name: /^Keep/ })).toHaveCount(0);
  await expect(page.getByText(/waiting for you/)).toHaveCount(0);
  await page.getByRole("link", { name: "See what would go" }).click();
  await expect(page.getByText("Only an Administrator can say whether to keep them.")).toBeVisible();
  await expect(listRows(page, isMobile, "Holdings")).toHaveCount(2);
  await expect(page.getByRole("button", { name: /^(Keep|Remove)/ })).toHaveCount(0);
});

// Restoring from a Mirror (#1202, #1178): the lists, the dry run and the
// Transfers are mocked, since they take real files.

const inDays = (days: number) => new Date(Date.now() + days * 24 * 3_600_000).toISOString();
const album = { artist: "Marlow & Finch", artist_credit: { display: "Marlow & Finch", original: "Marlow & Finch", entries: [] } };
const titled = (value: string) => ({ original: value, variants: [], display: { value, tag: null } });

function lost(made: { source: Library; mirror: Library }, id: number, title: string, extra: Json = {}): Json {
  return {
    kind: "removed",
    media_library_id: made.mirror.id,
    source_media_library_id: made.source.id,
    removed_holding_id: id,
    holding_id: null,
    release_id: 9400 + id,
    title: titled(title),
    artist_credit: album.artist_credit,
    folder: `${album.artist}/${title}`,
    number: 1,
    files: 12,
    bytes: 341_000_000,
    damaged_in_mirror: 0,
    since: ago(3),
    kept_until: inDays(27),
    damaged_files: [],
    ...extra,
  };
}

/** A Mirror whose Restore tab has `items`; `asked` has each list's query, and `planned` each restore's items. */
async function restorable(page: Page, items: (made: { source: Library; mirror: Library }) => Json[]) {
  const made = await makeMirror(page);
  const all = items(made);
  const asked: URL[] = [];
  const planned: Json[] = [];
  const bulk = { state: "planned", items: [] as Json[], retried: [] as string[] };
  const kindOf = (item: Json) => item.kind as string;
  await page.route(`**/api/media-libraries/${made.mirror.id}/restorable**`, (route) => {
    const url = new URL(route.request().url());
    const kinds = url.searchParams.getAll("kind");
    const q = url.searchParams.get("q")?.toLowerCase() ?? "";
    asked.push(url);
    const match = all.filter((item) => (item.folder as string).toLowerCase().includes(q));
    const shown = match.filter((item) => kinds.length === 0 || kinds.includes(kindOf(item)));
    const n = (kind: string) => match.filter((item) => kindOf(item) === kind).length;
    return route.fulfill({
      json: {
        restorable: shown,
        total: shown.length,
        counts: { removed: n("removed"), kept: n("kept"), waiting: n("waiting"), damaged: n("damaged") },
      },
    });
  });
  const id = 990_301;
  const job = (): Json => {
    const works = bulk.items.filter((item) => item.state !== "skipped");
    const at = (state: string) => bulk.items.filter((item) => item.transfer_state === state).length;
    const ran = bulk.state !== "planned";
    return {
      id,
      action: "restore",
      media_library_id: made.mirror.id,
      target_media_library_id: made.source.id,
      left_behind: "leave",
      state: bulk.state,
      created_at: ago(0),
      planned_at: ago(0),
      executed_at: ran ? ago(0) : null,
      survey_job_ids: [],
      counts: {
        holdings: bulk.items.length, surveying: 0, planned: ran ? 0 : works.length, skipped: bulk.items.length - works.length,
        refused: 0, cancelled: bulk.state === "cancelled" ? at("cancelled") : 0, queued: 0, running: at("copying"), succeeded: at("succeeded"), failed: at("failed") + (bulk.state === "cancelled" ? 0 : at("cancelled")),
        moves: works.reduce((sum, item) => sum + ((item.plan as Json).move_count as number), 0),
        bytes: 1_100_000_000, left: 0, brought: 0, trashed: 0, left_behind_truncated: 0,
      },
    };
  };
  await page.route(`**/api/media-libraries/${made.mirror.id}/restores`, (route) => {
    planned.push(route.request().postDataJSON() as Json);
    return route.fulfill({ status: 201, json: job() });
  });
  await page.route(`**/api/bulk-jobs/${id}**`, (route) => {
    const { pathname } = new URL(route.request().url());
    if (pathname.endsWith("/execute")) {
      bulk.state = "running";
      for (const item of bulk.items) if (item.state !== "skipped") Object.assign(item, { state: "transfer", transfer_state: "copying" });
      return route.fulfill({ status: 202, json: job() });
    }
    if (pathname.endsWith("/cancel")) {
      bulk.state = "cancelled";
      for (const item of bulk.items) if (item.transfer_state === "copying") Object.assign(item, { transfer_state: "cancelled", stopped_by: "user" });
      return route.fulfill({ json: job() });
    }
    const item = /\/items\/(\d+)$/.exec(pathname);
    if (item) return route.fulfill({ json: bulk.items[Number(item[1])] });
    if (pathname.endsWith("/items")) return route.fulfill({ json: { items: bulk.items, total: bulk.items.length } });
    return route.fulfill({ json: job() });
  });
  await page.route("**/api/transfers/*", (route) =>
    route.fulfill({
      json: {
        id: 71, kind: "restore", files: 12, placed: 0,
        ...(bulk.state === "finished" ? { state: "failed", error: "basement: no space left on the disk" } : { state: "copying" }),
      },
    }),
  );
  await page.route("**/api/transfers/*/retry", (route) => {
    bulk.retried.push(route.request().url());
    bulk.state = "finished";
    for (const item of bulk.items) if (item.transfer_state === "failed") item.transfer_state = "succeeded";
    return route.fulfill({ json: {} });
  });
  return { ...made, asked, planned, bulk };
}

/** An item of a restore's dry run. */
const restores = (position: number, folder: string, extra: Json = {}, plan: Json = {}): Json => ({
  position,
  holding_id: null,
  removed_holding_id: position + 1,
  folder,
  state: "planned",
  transfer_id: 70 + position,
  kept: [],
  plan: {
    old_folder: folder,
    new_folder: folder,
    moves: [{ from: `.discurator-trash/x/${folder}/01.flac`, to: `${folder}/01.flac` }],
    move_count: 12,
    bytes: 341_000_000,
    replaced: [],
    left_behind: [],
    left_behind_truncated: false,
    files: [],
    file_count: 0,
    skipped: [],
    ...plan,
  },
  ...extra,
});

test("an Administrator restores removed Holdings, from picking them to the result", async ({ page, isMobile }) => {
  const { source, mirror, asked, planned, bulk } = await restorable(page, (made) => [
    lost(made, 1, "Tin Roof Sessions"),
    lost(made, 2, "Little Weather", { kept_until: inDays(4) }),
    lost(made, 3, "Night Bus", { artist_credit: null, undo_change_set_id: 51, why_not: "its Release was deleted" }),
  ]);
  await page.route("**/api/change-sets/51", (route) =>
    route.fulfill({
      json: {
        id: 51, made_at: ago(10), via: "web", change_count: 1, counts: [], undone_by: [], user: null,
        changes: [{ id: 1, object: "release", object_id: 9403, action: "deleted", label: "Night Bus", fields: [] }],
      },
    }),
  );
  await page.goto(`/media-libraries/${mirror.id}`);
  // The source's name moves the page as it loads, which would move what is being clicked.
  await expect(page.getByRole("heading", { name: `Keeping in step with ${source.name}` })).toBeVisible();
  await page.getByRole("link", { name: /^Restore/ }).click();
  await expect(page).toHaveURL(new RegExp(`/media-libraries/${mirror.id}/restore`));
  const rows = listRows(page, isMobile, "Holdings");
  await expect(rows).toHaveCount(3);
  await expect(rows.filter({ hasText: "Tin Roof" })).toContainText("12 files, 341 MB");
  await expect(rows.filter({ hasText: "Tin Roof" })).toContainText(/Until .*\d/);
  await expect(rows.filter({ hasText: "Little Weather" })).toContainText("4 days left");
  // One of a deleted Release says what to do first, and can't be picked.
  const deleted = rows.filter({ hasText: "Night Bus" });
  await expect(deleted).toContainText("Its Release was deleted");
  await expect(deleted.getByRole("checkbox")).toBeDisabled();
  await expect(deleted.getByRole("link", { name: "Open Change" })).toHaveAttribute("href", "/recent-changes?set=51");

  await page.getByRole("searchbox", { name: "Filter what can be restored" }).fill("tidal");
  await expect(page.getByText("No Holdings match")).toBeVisible();
  expect(asked.some((url) => url.searchParams.get("q") === "tidal")).toBe(true);
  await page.getByRole("button", { name: "Reset filters" }).click();

  for (const title of ["Tin Roof Sessions", "Little Weather"]) await rows.filter({ hasText: title }).getByRole("checkbox").click();
  bulk.items = [
    restores(0, "Marlow & Finch/Tin Roof Sessions"),
    restores(1, "Marlow & Finch/Little Weather", {}, { new_folder: "Marlow & Finch/Little Weather [2]" }),
    restores(2, "Hana Morikawa/Night Bus", { state: "skipped", reason: "its Release was deleted", undo_change_set_id: 51, plan: null }),
  ];
  await page.getByRole("button", { name: "Restore 2…" }).click();
  expect(planned).toEqual([{ items: [{ removed_holding_id: 1 }, { removed_holding_id: 2 }] }]);

  // The dry run: nothing has changed yet, and what can't be restored says why.
  const main = page.getByRole("main");
  await expect(page.getByRole("heading", { name: `Restore 3 Holdings to ${source.name}`, level: 1 })).toBeVisible();
  await expect(main).toContainText("Nothing has changed yet");
  await expect(main).toContainText("files to copy, 1.1 GB");
  await expect(main).toContainText("A restore keeps to the Mirror's highest speed");
  await expect(main).toContainText("Its old folder, Marlow & Finch/Little Weather, is taken, so beside it");
  await expect(main.getByText("Night Bus can't be restored yet")).toBeVisible();
  await expect(main.getByRole("link", { name: "Open Change" })).toHaveAttribute("href", "/recent-changes?set=51");

  await page.getByRole("button", { name: "Restore 2 Holdings" }).click();
  await expect(page.getByRole("button", { name: "Stop Bulk job" })).toBeVisible();
  // The items come with the server's events, which a mocked restore has none of.
  await page.reload();
  await expect(listRows(page, isMobile, "Holdings").first()).toContainText("Copying");
  // All of it runs already, and stopping it stops that too (#1277).
  await page.getByRole("button", { name: "Stop Bulk job" }).click();
  await expect(page.getByRole("alertdialog")).toContainText("What isn't restored yet won't be, and what's done stays done.");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("alertdialog")).toHaveCount(0);

  // One fails, and is retried where it stopped.
  bulk.state = "finished";
  Object.assign(bulk.items[0], { transfer_state: "succeeded" });
  Object.assign(bulk.items[1], { transfer_state: "failed" });
  await page.reload();
  await expect(main.getByText("1 Holding wasn't restored: its Transfer failed")).toBeVisible();
  await expect(main).toContainText(`no space left on the disk. Its files are still safe in ${mirror.name}.`);
  await main.getByRole("button", { name: "Retry" }).click();
  await expect.poll(() => bulk.retried.length).toBe(1);
  await page.reload();
  await expect(main.getByText(`${source.name} has them again`)).toBeVisible();

  // One whose Transfer was stopped has nothing to retry: it's planned again.
  Object.assign(bulk.items[1], { transfer_state: "cancelled" });
  await page.reload();
  await expect(main.getByText("1 Holding wasn't restored: its Transfer was stopped")).toBeVisible();
  await expect(main.getByRole("button", { name: "Retry" })).toHaveCount(0);
  await main.getByRole("button", { name: "Restore the 1 again…" }).click();
  await expect.poll(() => planned.at(-1)).toEqual({ items: [{ removed_holding_id: 2 }] });
});

test("a restore stopped part way says how many were restored", async ({ page }) => {
  const { bulk } = await restorable(page, () => []);
  const copying = { state: "transfer", transfer_state: "copying" };
  bulk.state = "running";
  bulk.items = [
    restores(0, "Marlow & Finch/Tin Roof Sessions", { ...copying, transfer_state: "succeeded" }),
    restores(1, "Marlow & Finch/Little Weather", copying),
    restores(2, "Hana Morikawa/Night Bus", copying),
  ];
  await page.goto("/jobs/bulk/990301");
  await page.getByRole("button", { name: "Stop Bulk job" }).click();
  const ask = page.getByRole("alertdialog", { name: "Stop this Bulk job?" });
  await expect(ask).toContainText("What isn't restored yet won't be, and what's done stays done.");
  await ask.getByRole("button", { name: "Stop Bulk job" }).click();
  await expect(ask).toBeHidden();
  const far = page.getByRole("list", { name: "How far it is" });
  await expect(far).toContainText("1 restored");
  await expect(far).toContainText("2 stopped");
  await expect(page.getByRole("button", { name: "Stop Bulk job" })).toBeHidden();
});

test("damaged files are picked one by one, and one that looks edited only by itself", async ({ page, isMobile }) => {
  const file = (name: string, found: string) => ({
    path: `Marlow & Finch/Harbour Lights/${name}`,
    size: 31_000_000,
    found,
    found_at: ago(2),
    only_by_name: found === "changed",
  });
  const { source, mirror, planned, bulk } = await restorable(page, (made) => [
    lost(made, 0, "Harbour Lights", {
      kind: "damaged",
      removed_holding_id: null,
      holding_id: 77,
      kept_until: null,
      damaged_files: [file("03 - Slow Tide.flac", "audio_changed"), file("04 - Lantern.flac", "changed"), file("cover.jpg", "missing")],
    }),
  ]);
  await page.route("**/api/holdings/77", (route) =>
    route.fulfill({ json: { id: 77, release_id: 9400, media_library_id: source.id, folder: "x", number: 1, files: [], followers: [] } }),
  );
  // Its library's page says what was found, and leads there.
  await page.goto(`/media-libraries/${source.id}`);
  await expect(page.getByText(`1 file damaged and 1 missing in ${source.name}`)).toBeVisible();
  await expect(page.getByText(`${mirror.name} has both intact.`)).toBeVisible();
  await page.getByRole("link", { name: "Restore them…" }).click();
  await expect(page).toHaveURL(new RegExp(`/media-libraries/${mirror.id}/restore\\?view=damaged`));

  const rows = listRows(page, isMobile, "Damaged or missing files");
  await expect(rows).toHaveCount(3);
  await expect(rows.filter({ hasText: "03 - Slow Tide" })).toContainText("Audio changed");
  await expect(rows.filter({ hasText: "cover.jpg" })).toContainText("Missing");
  await expect(rows.filter({ hasText: "04 - Lantern" })).toContainText("Edited");
  if (!isMobile) {
    await page.getByRole("table").locator("thead").getByRole("checkbox").click();
    await expect(page.getByRole("button", { name: "Restore 2…" })).toBeVisible();
    await expect(rows.filter({ hasText: "04 - Lantern" }).getByRole("checkbox")).not.toBeChecked();
  } else {
    for (const name of ["03 - Slow Tide", "cover.jpg"]) await rows.filter({ hasText: name }).getByRole("checkbox").click();
  }
  bulk.items = [
    restores(0, "Marlow & Finch/Harbour Lights", { removed_holding_id: null, holding_id: 77 }, {
      moves: [
        { from: "a/03 - Slow Tide.flac", to: "Marlow & Finch/Harbour Lights/03 - Slow Tide.flac" },
        { from: "a/cover.jpg", to: "Marlow & Finch/Harbour Lights/cover.jpg" },
      ],
      move_count: 2,
      replaced: ["Marlow & Finch/Harbour Lights/03 - Slow Tide.flac"],
    }),
  ];
  await page.getByRole("button", { name: "Restore 2…" }).click();
  expect(planned).toEqual([
    { items: [{ holding_id: 77, files: ["Marlow & Finch/Harbour Lights/03 - Slow Tide.flac", "Marlow & Finch/Harbour Lights/cover.jpg"] }] },
  ]);
  await expect(page.getByRole("heading", { name: `Restore 2 files to ${source.name}`, level: 1 })).toBeVisible();
  await expect(page.getByRole("main")).toContainText(`damaged file to ${source.name}'s trash`);
  await expect(page.getByRole("main")).toContainText("1 replaces a damaged file, 1 was missing");
  await expect(page.getByRole("button", { name: "Restore 2 files" })).toBeVisible();
});

test("what a Mirror kept is restored or removed from its Restore tab", async ({ page, isMobile }) => {
  const { source, mirror } = await restorable(page, (made) =>
    [1, 2].map((id) => lost(made, id, `Kept ${id}`, { kind: "kept", removed_holding_id: null, holding_id: 60 + id, since: null, kept_until: null })),
  );
  const patches = new Map<number, Json>([[mirror.id, { follows: { ...base, ...inStep, kept_holdings: 2 } }]]);
  await patchLibraries(page, patches);
  const answers: Json[] = [];
  await page.route(`**/api/media-libraries/${mirror.id}/resume`, async (route) => {
    answers.push(route.request().postDataJSON() as Json);
    patches.set(mirror.id, { follows: { ...base, ...inStep, kept_holdings: 0 } });
    await route.fulfill({ json: await (await page.request.get(`/api/media-libraries/${mirror.id}`)).json() });
  });
  await page.goto(`/media-libraries/${mirror.id}`);
  // The source's name moves the page as it loads, which would move what is being clicked.
  await expect(page.getByRole("heading", { name: `Keeping in step with ${source.name}` })).toBeVisible();
  await page.getByRole("link", { name: "Restore or remove them" }).click();
  await expect(listRows(page, isMobile, "Holdings")).toHaveCount(2);
  await page.getByRole("button", { name: "Remove all 2 kept…" }).click();
  const asks = page.getByRole("alertdialog");
  await expect(asks).toContainText(`${source.name} itself doesn't have them any more`);
  await asks.getByRole("button", { name: "Cancel" }).click();
  expect(answers).toEqual([]);
  await page.getByRole("button", { name: "Remove all 2 kept…" }).click();
  await asks.getByRole("button", { name: "Remove 2 Holdings" }).click();
  await expect.poll(() => answers).toEqual([{ removals: "remove", holdings: 2 }]);
  await expect(asks).toBeHidden();
});

test("a Release's Files tab says when only a Mirror has its files, and offers them back", async ({ page }) => {
  const { source, mirror, planned, bulk } = await restorable(page, () => []);
  const artist = await post<{ id: number }>(page, "/api/artists", { name: { original: `Lost ${unique()}`, variants: [] } });
  const release = await post<{ id: number }>(page, "/api/releases", {
    title: { original: "Tin Roof Sessions", variants: [] },
    artist_credit: { entries: [{ artist_id: artist.id }] },
    media: [{ position: 1, tracks: [] }],
  });
  const item = lost({ source, mirror }, 5, "Tin Roof Sessions", { release_id: release.id });
  await page.route(`**/api/releases/${release.id}/restorable`, (route) => route.fulfill({ json: [item] }));
  await page.goto(`/releases/${release.id}?tab=files`);
  const main = page.getByRole("main");
  await expect(main.getByText("No Media library has this Release's files now.")).toBeVisible();
  await expect(main.getByText(`${mirror.name} still has this Release's files`)).toBeVisible();
  await expect(main).toContainText(new RegExp(`${source.name} lost them on .+ in that Mirror's trash until`));

  bulk.items = [restores(0, "Marlow & Finch/Tin Roof Sessions")];
  await page.getByRole("button", { name: `Restore to ${source.name}…` }).click();
  await expect(page.getByRole("heading", { name: `Restore 1 Holding to ${source.name}`, level: 1 })).toBeVisible();
  expect(planned).toEqual([{ items: [{ removed_holding_id: 5 }] }]);

  // While it's under way there's nothing to press, and only an Administrator
  // starts one.
  Object.assign(item, { transfer_id: 71, transfer_state: "copying", why_not: "Transfer 71 is restoring it" });
  await page.goto(`/releases/${release.id}?tab=files`);
  await expect(main).toContainText("They're being restored now.");
  await expect(page.getByRole("button", { name: /^Restore to/ })).toHaveCount(0);
  Object.assign(item, { transfer_id: null, transfer_state: null, why_not: null });
  await signIn(page, `Guest ${unique()}`, { admin: false });
  await page.goto(`/releases/${release.id}?tab=files`);
  await expect(main).toContainText("An Administrator can restore them.");
  await expect(page.getByRole("button", { name: /^Restore to/ })).toHaveCount(0);
  await page.goto(`/media-libraries/${mirror.id}/restore`);
  await expect(page.getByText("Only an Administrator can restore from this Mirror.")).toBeVisible();
  await expect(page.getByRole("link", { name: /^Restore/ })).toHaveCount(0);
});

const lacks = (id: number, kind: string, title: string, missing: number, outdated: number, bytes: number): Json => ({
  kind,
  source_holding_id: kind === "staged_rip" || kind === "kept" ? null : id,
  holding_id: null,
  rip_id: kind === "staged_rip" ? id : null,
  release_id: 900_000 + id,
  title: titled(title),
  artist_credit: album.artist_credit,
  folder: `${album.artist}/${title}`,
  number: 1,
  missing_files: missing,
  outdated_files: outdated,
  bytes,
});

/** What `library` lacks of another, as the server answers it; `rows` can change between loads. */
async function lacking(page: Page, library: Library, source: Library, rows: Json[]) {
  await page.route(`**/api/media-libraries/${library.id}/lacking**`, (route) => {
    const offset = Number(new URL(route.request().url()).searchParams.get("offset") ?? 0);
    const counted = rows.filter((row) => row.kind !== "renamed" && row.kind !== "kept");
    const sum = (of: (row: Json) => number) => counted.reduce((all, row) => all + of(row), 0);
    return route.fulfill({
      json: {
        source_media_library_id: source.id,
        holdings: counted.length,
        files: sum((row) => (row.missing_files as number) + (row.outdated_files as number)),
        bytes: sum((row) => row.bytes as number),
        kept: rows.filter((row) => row.kind === "kept").length,
        lacking: rows.slice(offset),
        total: rows.length,
      },
    });
  });
}

/** Say that an Agent was last seen some days ago. */
async function goneFor(page: Page, agent: FakeAgent, days: number) {
  await page.route("**/api/agents", async (route) => {
    try {
      const response = await route.fetch();
      const agents = ((await response.json()) as Json[]).map((it) =>
        it.id === agent.id ? { ...it, online: false, last_seen_at: ago(days) } : it,
      );
      await route.fulfill({ response, json: agents });
    } catch {
      // The test ended while it was being fetched; nobody is waiting for it.
    }
  });
}

test("taking over from a lost library says what is only in the Mirror's trash", async ({ page }) => {
  const until = inDays(12);
  const { source, basement, cabin, mirror } = await restorable(page, (made) => [
    lost(made, 0, "Tin Roof Sessions", { kept_until: inDays(20) }),
    lost(made, 1, "Little Weather", { kept_until: until }),
  ]);
  await basement.disconnect();
  await goneFor(page, basement, 10);
  // One whose restore was stopped: still its source's, and not the Mirror's.
  await page.route("**/api/media-libraries", async (route) => {
    try {
      const response = await route.fetch();
      const libraries = ((await response.json()) as Json[]).map((it) => (it.id === source.id ? { ...it, holding_count: 1 } : it));
      await route.fulfill({ response, json: libraries });
    } catch {
      // The test ended while it was being fetched; nobody is waiting for it.
    }
  });
  await page.goto(`/media-libraries/${mirror.id}/take-over`);
  await expect(page.getByText("2 removed Holdings are only in this Mirror's trash")).toBeVisible();
  const main = page.getByRole("main");
  const day = new Date(until).toLocaleDateString("en-US", { month: "long", day: "numeric" });
  await expect(main).toContainText(new RegExp(`From ${day}(, \\d{4})?, Discurator deletes their files from there`));
  // A restore can't run without its Agent, so the page says what can be done instead.
  await expect(main).toContainText(`Restoring them needs ${basement.name}`);
  await expect(main).toContainText(`move their folders out of .discurator-trash in the library's folder on ${cabin.name}, and scan`);
  await expect(main.getByRole("link", { name: "Restore tab" })).toHaveAttribute("href", `/media-libraries/${mirror.id}/restore`);
  await expect(page.getByText("Nothing else is missing")).toBeVisible();
  await expect(page.getByText("Nothing is missing")).toHaveCount(0);
  await expect(page.getByText(`It has every file ${source.name} had.`)).toBeVisible();
  await expect(page.getByRole("button", { name: "Take over", exact: true })).toBeEnabled();
});

test("taking over from a library that works offers to restore what is only in the trash", async ({ page }) => {
  const { source, mirror } = await restorable(page, (made) => [lost(made, 0, "Tin Roof Sessions", { kept_until: null })]);
  await page.goto(`/media-libraries/${mirror.id}/take-over`);
  await expect(page.getByText("1 removed Holding is only in this Mirror's trash")).toBeVisible();
  const main = page.getByRole("main");
  await expect(main).toContainText("It stays there until someone empties the trash.");
  await expect(main).toContainText(`To keep it, restore it to ${source.name} first.`);
});

test("taking over waits until it's known what is only in the trash", async ({ page }) => {
  const { basement, mirror } = await makeMirror(page);
  await basement.disconnect();
  await goneFor(page, basement, 10);
  let broken = true;
  await page.route(`**/api/media-libraries/${mirror.id}/restorable**`, (route) =>
    broken ? route.fulfill({ status: 500, json: { code: "internal", message: "something went wrong" } }) : route.continue(),
  );
  await page.goto(`/media-libraries/${mirror.id}/take-over`);
  await expect(page.getByText(`Couldn't load what is only in ${mirror.name}'s trash`)).toBeVisible();
  await expect(page.getByRole("button", { name: "Take over", exact: true })).toBeDisabled();
  await expect(page.getByText(/Nothing (else )?is missing/)).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Retry" })).toBeVisible();
  // Not by Retry: the server's events load it again too, and may be first.
  broken = false;
  await page.reload();
  await expect(page.getByText("Nothing is missing")).toBeVisible();
  await expect(page.getByRole("button", { name: "Take over", exact: true })).toBeEnabled();
});

test("a Mirror in step takes over from a library that is lost, which is then forgotten", async ({ page, isMobile }) => {
  const { source, basement, mirror } = await makeMirror(page);
  const collection = await post<{ id: number; name: string }>(page, "/api/collections", {
    name: `Shelf ${unique()}`,
    default_media_library_id: source.id,
  });
  await basement.disconnect();
  await goneFor(page, basement, 10);

  // Its page offers it once the source's Agent has been away for a week.
  await page.goto(`/media-libraries/${mirror.id}`);
  await expect(page.getByText(`${basement.name} has been offline since`)).toBeVisible();
  await page.getByRole("link", { name: `Take over from ${source.name}…` }).click();
  await expect(page.getByRole("heading", { name: `Take over from ${source.name}`, level: 1 })).toBeVisible();
  await expect(page.getByText("Nothing is missing")).toBeVisible();
  await expect(page.getByRole("radio", { name: `Take over ${source.name}'s` })).toBeChecked();
  await expect(page.getByRole("checkbox", { name: `Make it the default Media library of ${collection.name}` })).toBeChecked();
  await page.getByRole("button", { name: "Take over", exact: true }).click();

  // It's an ordinary library now, and the Collection's.
  await expect(page.getByRole("heading", { name: mirror.name, level: 1 })).toBeVisible();
  await expect(page.getByText(`It took over from ${source.name}`)).toBeVisible();
  await expect(page.getByText("so this is the only copy")).toBeVisible();
  await expect(page.getByRole("button", { name: "Start Scan" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Mirror it…" })).toHaveAttribute(
    "href",
    `/settings/media-libraries/new?mirror_of=${mirror.id}`,
  );
  const now = (await (await page.request.get(`/api/collections/${collection.id}`)).json()) as Json;
  expect(now.default_media_library_id).toBe(mirror.id);

  // The old one can't be a Mirror while its machine is away, but it can be forgotten.
  await page.getByRole("link", { name: "its page" }).click();
  await expect(page.getByRole("heading", { name: source.name, level: 1 })).toBeVisible();
  await expect(page.getByRole("main")).toContainText(`${mirror.name} took over from this Media library`);
  await expect(page.getByRole("button", { name: "Start Scan" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Make it a Mirror…" })).toBeDisabled();
  const asks = page.getByRole("alertdialog");
  await page.getByRole("button", { name: `Forget ${source.name}…` }).click();
  await expect(asks).toContainText("No file is touched");
  await asks.getByRole("button", { name: "Cancel" }).click();
  await expect(asks).toHaveCount(0);
  await page.getByRole("button", { name: `Forget ${source.name}…` }).click();
  await asks.getByRole("button", { name: `Forget ${source.name}` }).click();

  await expect(page.getByText(`Forgot ${source.name}`)).toBeVisible();
  await expect(page.getByRole("heading", { name: mirror.name, level: 1 })).toBeVisible();
  await expect(page.getByText(`It took over from ${source.name}`)).toHaveCount(0);
  expect((await page.request.get(`/api/media-libraries/${source.id}`)).status()).toBe(404);
  if (!isMobile) await expect(page.getByRole("link", { name: source.name })).toHaveCount(0);
});

test("a Mirror that is behind takes over only without what it lacks, once that is ticked", async ({ page, isMobile }) => {
  const { source, basement, mirror } = await makeMirror(page);
  const second = await agent(page, "attic");
  const other = await post<Library>(page, "/api/media-libraries", {
    name: `Second disk ${unique()}`,
    agent_id: second.id,
    root_path: `${second.root}/music`,
    follows: { kind: "mirror", source_media_library_id: source.id },
  });
  await second.answerDryRun();
  await dryRun(page, other, null);
  await basement.disconnect();
  await goneFor(page, basement, 3);
  const rows = [
    lacks(1, "missing", "Harbour Lights", 11, 0, 298_000_000),
    lacks(2, "missing", "Northern Rooms", 11, 0, 302_000_000),
    lacks(3, "missing", "Paper Lanterns", 15, 0, 448_000_000),
    lacks(4, "outdated", "Salt and Static", 0, 2, 61_000_000),
    lacks(5, "incomplete", "Second Winter", 1, 0, 30_000_000),
    lacks(6, "staged_rip", "The Long Field", 9, 0, 250_000_000),
    lacks(7, "kept", "Glass Harbour", 0, 0, 0),
  ];
  await lacking(page, mirror, source, rows);
  await lacking(page, other, source, rows);
  const asked: Json[] = [];
  let refusal: string | undefined = "the Media library lacks something of 7 Holdings now, not 6: look at them again";
  await page.route(`**/api/media-libraries/${mirror.id}/stop-following`, async (route) => {
    asked.push(route.request().postDataJSON() as Json);
    if (refusal) {
      rows.push(lacks(8, "missing", "Evening Post", 4, 0, 90_000_000));
      return route.fulfill({ status: 409, json: { code: "conflict", message: refusal } });
    }
    // What the server lacks is nothing, so any number is enough for it.
    await route.continue();
  });

  await page.goto(`/media-libraries/${mirror.id}`);
  // Three days isn't long enough to offer it, so it's in the menu.
  await expect(page.getByText(`${basement.name}, which has ${source.name}, is offline`)).toBeVisible();
  await page.getByRole("button", { name: `More actions on ${mirror.name}` }).click();
  await page.getByRole("menuitem", { name: /Take over…/ }).click();
  await expect(page.getByText(`It lacks some of what ${source.name} had`)).toBeVisible();
  await expect(page.getByText(/49 files, .* behind when/)).toBeVisible();
  await expect(page.getByRole("main")).toContainText(
    `4 were never copied, 1 is only partly here and 1 is older than ${source.name}'s.`,
  );

  // The list comes before the word, and can be narrowed.
  const list = listRows(page, isMobile, "What it lacks");
  await expect(list).toHaveCount(5);
  await page.getByRole("button", { name: "Show all 6" }).click();
  await expect(list).toHaveCount(6);
  await expect(page.getByRole("main")).not.toContainText("Glass Harbour");
  await page.getByRole("radio", { name: /Older here/ }).click();
  await expect(list).toHaveCount(1);
  await expect(list.first()).toContainText("Salt and Static");
  await page.getByRole("searchbox", { name: "Filter what's missing" }).fill("harbour");
  await expect(page.getByText("No Holdings match")).toBeVisible();
  await page.getByRole("button", { name: "Reset filters" }).click();
  await expect(list).toHaveCount(6);

  // It can't be done without the tick, and one more that is lacking takes the tick away.
  const take = page.getByRole("button", { name: /^Take over without/ });
  await expect(take).toBeDisabled();
  await page.getByRole("checkbox", { name: "Take over without these 6 Holdings' files" }).click();
  await take.click();
  await expect(page.getByText("the Media library lacks something of 7 Holdings now")).toBeVisible();
  const seven = page.getByRole("checkbox", { name: "Take over without these 7 Holdings' files" });
  await expect(seven).not.toBeChecked();
  await expect(take).toBeDisabled();

  refusal = undefined;
  await seven.click();
  await page.getByRole("radio", { name: "Keep its own" }).click();
  await expect(page.getByRole("checkbox", { name: `Move ${other.name} to it` })).toBeChecked();
  await page.getByRole("button", { name: "Take over without 7 Holdings" }).click();
  await expect(page.getByText(`It took over from ${source.name}`)).toBeVisible();
  expect(asked).toEqual([
    { lacking_holdings: 6, keep_own_settings: false, followers: [other.id], collections: [] },
    { lacking_holdings: 7, keep_own_settings: true, followers: [other.id], collections: [] },
  ]);
  // The other Mirror follows it now, so it isn't the only copy.
  await expect(card(page, "Its Mirrors")).toContainText(other.name);
  await expect(page.getByText("this is the only copy")).toHaveCount(0);

  // Forgetting the old one names what only that has, and wants a tick for it.
  await page.goto(`/media-libraries/${source.id}`);
  await page.getByRole("button", { name: `Forget ${source.name}…` }).click();
  const asks = page.getByRole("dialog");
  await expect(asks).toContainText(`${mirror.name} lacks files of`);
  await expect(asks).toContainText("Harbour Lights");
  await expect(asks).toContainText("and 4 more.");
  await asks.getByRole("button", { name: "Show all 7" }).click();
  await expect(asks).toContainText("Evening Post");
  const forget = asks.getByRole("button", { name: `Forget ${source.name} and 7 Holdings` });
  await expect(forget).toBeDisabled();
  await asks.getByRole("checkbox", { name: "Forget these 7 Holdings too" }).click();
  await forget.click();
  await expect(page.getByText(`Forgot ${source.name}`)).toBeVisible();
  await expect(page.getByRole("heading", { name: mirror.name, level: 1 })).toBeVisible();
});

test("a library that still works is taken over only when an Administrator insists, and can become a Mirror", async ({ page }) => {
  const { source, basement, mirror } = await makeMirror(page);
  await page.goto(`/media-libraries/${mirror.id}/take-over`);
  await expect(page.getByText(`${basement.name} is online, and ${source.name} still works`)).toBeVisible();
  await expect(page.getByRole("link", { name: "restore" })).toHaveAttribute("href", `/media-libraries/${mirror.id}/restore`);
  const take = page.getByRole("button", { name: "Take over", exact: true });
  await expect(take).toBeDisabled();
  await page.getByRole("checkbox", { name: "Take over anyway" }).click();
  await take.click();
  await expect(page.getByText(`It took over from ${source.name}`)).toBeVisible();

  // Dismissed, it stays away.
  await page.getByRole("button", { name: "Dismiss" }).click();
  await expect(page.getByText(`It took over from ${source.name}`)).toHaveCount(0);

  await page.goto(`/media-libraries/${source.id}`);
  await page.getByRole("button", { name: "Make it a Mirror…" }).click();
  await expect(page.getByRole("dialog").getByRole("combobox", { name: "Mirror of" })).toContainText(mirror.name);
  await page.getByRole("button", { name: "Do a dry run" }).click();
  await expect(page.getByRole("heading", { name: `Make ${source.name} a Mirror of ${mirror.name}` })).toBeVisible();
});

test("a Mirror that has files this one lacks isn't moved to it", async ({ page }) => {
  const { source, basement, mirror } = await makeMirror(page);
  const second = await agent(page, "attic");
  const other = await post<Library>(page, "/api/media-libraries", {
    name: `Second disk ${unique()}`,
    agent_id: second.id,
    root_path: `${second.root}/music`,
    follows: { kind: "mirror", source_media_library_id: source.id },
  });
  await second.answerDryRun();
  await dryRun(page, other, null);
  await basement.disconnect();
  await lacking(page, mirror, source, [lacks(1, "missing", "Harbour Lights", 11, 0, 298_000_000)]);
  await lacking(page, other, source, []);
  await page.goto(`/media-libraries/${mirror.id}/take-over`);
  await expect(page.getByText(`It has files of a Holding that ${mirror.name} lacks`)).toBeVisible();
  const move = page.getByRole("checkbox", { name: `Move ${other.name} to it` });
  await expect(move).toBeDisabled();
  await expect(move).not.toBeChecked();
});

test("someone who isn't an Administrator can't let a Mirror take over", async ({ page }) => {
  const { mirror } = await makeMirror(page);
  await signIn(page, `Guest ${unique()}`, { admin: false });
  await page.goto(`/media-libraries/${mirror.id}`);
  await expect(page.getByRole("heading", { name: mirror.name, level: 1 })).toBeVisible();
  await expect(page.getByRole("button", { name: `More actions on ${mirror.name}` })).toHaveCount(0);
  await page.goto(`/media-libraries/${mirror.id}/take-over`);
  await expect(page.getByText("Only an Administrator can let a Mirror take over.")).toBeVisible();
});
