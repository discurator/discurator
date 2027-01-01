// Settings (`/settings/…`): registering an Agent shows its token once, and
// the Agent connects with it; a Media library is made with the naming
// preview; an API token is made, works, and stops working once revoked.

import type { Locator, Page } from "@playwright/test";

import { FakeAgent } from "./fake-agent";
import { cardFooter, choose, expect, signIn, test } from "./support";

const unique = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

async function heading(page: Page, name: string) {
  await expect(page.getByRole("heading", { level: 2, name, exact: true })).toBeVisible();
}

/** An Agent's row in Settings › Agents, which opens its page. */
function agentRow(page: Page, name: string): Locator {
  return page.getByRole("list", { name: "Agents", exact: true }).locator("> li").filter({ hasText: name });
}

/** The Drives on an Agent's page. */
function driveRows(page: Page, name: string): Locator {
  return page.getByRole("list", { name: `${name}'s Drives` }).getByRole("listitem");
}


/** A fact's value, by its label. */
function fact(scope: Locator, label: string): Locator {
  return scope.getByRole("term").filter({ hasText: label }).locator("xpath=following-sibling::dd[1]");
}

/** A card, by its title. */
function card(page: Page, name: string): Locator {
  return page.locator("section").filter({ has: page.getByRole("heading", { name, exact: true }) });
}

/** The value under this label, beside its Copy button. */
async function shown(scope: Locator, label: string): Promise<string> {
  const group = scope.getByRole("group", { name: label });
  return ((await group.innerText()).split("\n").pop() ?? "").trim();
}

test("settings has a nav of its own", async ({ page, isMobile }) => {
  await page.goto("/settings");
  await expect(page.getByRole("heading", { level: 1, name: "Settings" })).toBeVisible();
  const nav = page.getByRole("navigation", { name: "Settings" });
  if (isMobile) {
    // On phones, /settings is the list of sections, and each leads back.
    // What each says fits beside its icon, on a narrow phone too: a longer line
    // would end in "…" (#1453, #1430).
    const size = page.viewportSize()!;
    await page.setViewportSize({ width: 360, height: size.height });
    await expect(nav.getByRole("link", { name: /MCP server/ })).toBeVisible();
    const cutOff = await nav.getByRole("link").evaluateAll((links) =>
      links.flatMap((link) => [...link.querySelectorAll("*")])
        .filter((el) => el.children.length === 0 && el.clientWidth > 0 && el.scrollWidth > el.clientWidth)
        .map((el) => el.textContent),
    );
    expect(cutOff).toEqual([]);
    await page.setViewportSize(size);
    await nav.getByRole("link", { name: /Agents and Drives/ }).click();
    await heading(page, "Agents");
    await page.getByRole("link", { name: "Settings", exact: true }).click();
    await expect(nav.getByRole("link", { name: /Media libraries/ })).toBeVisible();
  } else {
    // On desktops, the first section, with the nav beside it.
    await expect(page).toHaveURL(/\/settings\/preferences$/);
    await heading(page, "Preferences");
    for (const [label, title] of [
      ["Names and Variants", "Names and Variants"],
      ["API tokens", "API tokens"],
      ["Agents and Drives", "Agents"],
      ["Media libraries", "Media libraries"],
      ["MCP server", "MCP server"],
    ]) {
      await nav.getByRole("link", { name: label }).click();
      await heading(page, title);
    }
  }
});

test("a registered Agent's token shows once, and the Agent connects with it", async ({ page }) => {
  const name = `kitchen-${unique()}`;
  await page.goto("/settings/agents");
  await heading(page, "Agents");
  await page.getByRole("button", { name: "Register Agent" }).first().click();

  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill(name);
  await dialog.getByRole("checkbox", { name: "Can host Media libraries" }).click();
  await dialog.getByRole("button", { name: "Register Agent" }).click();

  await expect(dialog.getByRole("heading", { name: `${name} is registered` })).toBeVisible();
  await expect(dialog).toContainText("Can rip · Hosts Media libraries");
  await expect(dialog).toContainText("It won't be shown again");
  const token = await shown(dialog, "Agent token");
  expect(token).toMatch(/^dsa_[A-Za-z0-9_-]{43}$/);
  // The steps name this server.
  await expect(dialog).toContainText(`server = "${new URL(page.url()).origin}"`);
  // They are Fedora's and Enterprise Linux's until Debian and Ubuntu are picked.
  const repository = dialog.getByRole("link", { name: "the Discurator package repository" });
  await expect(dialog).toContainText("sudo dnf install discurator-agent");
  await expect(repository).toHaveAttribute("href", "https://docs.discurator.org/agent/install.html#fedora-and-enterprise-linux");
  await dialog.getByRole("radio", { name: "Debian, Ubuntu" }).click();
  await expect(dialog).toContainText("sudo apt install discurator-agent");
  await expect(dialog).not.toContainText("dnf");
  await expect(repository).toHaveAttribute("href", "https://docs.discurator.org/agent/install.html#debian-and-ubuntu");
  await expect(dialog.getByRole("status").filter({ hasText: name })).toHaveText(`Waiting for ${name} to connect…`);

  // Only Done closes it: Escape would lose the token.
  await page.keyboard.press("Escape");
  await expect(dialog).toBeVisible();

  // The Agent connects with the token from the page, and the dialog sees it.
  const agent = await FakeAgent.withToken(page.request, name, token);
  await agent.connect(page.request);
  await expect(dialog.getByRole("status").filter({ hasText: name })).toHaveText(`${name} is connected`);
  agent.send({
    type: "status",
    drives: [
      { device: "/dev/sr0", vendor: "PLEXTOR", model: "PX-W4824TA", serial: `S-${name}` },
      { device: "/dev/sr1", vendor: "ASUS", model: "DRW-24F1ST", port: "pci-0000:00:14.0-usb-0:2:1.0" },
    ],
  });
  await dialog.getByRole("button", { name: "Done" }).click();
  await expect(dialog).toHaveCount(0);

  // Its page opens, with its Drives; the token isn't anywhere on it.
  await expect(page.getByRole("heading", { level: 1, name })).toBeVisible();
  await expect(page).toHaveURL(/\/settings\/agents\/\d+$/);
  await expect(page.getByText("Online", { exact: true })).toBeVisible();
  await expect(driveRows(page, name)).toHaveCount(2);
  await expect(card(page, "Media libraries")).toContainText(`/srv/smoke/${name}`);
  await expect(page.getByText(token)).toHaveCount(0);
  const plextor = driveRows(page, name).filter({ hasText: "PX-W4824TA" });
  await expect(plextor).toContainText("Read offset unknown");

  // Set its read offset, which nothing has looked up.
  await plextor.getByRole("button", { name: /^Settings/ }).click();
  const edit = page.getByRole("dialog");
  await expect(edit).toContainText("This Drive can't rip until its read offset is set.");
  await edit.getByLabel("Name").fill("Top bay");
  await edit.getByLabel("Read offset").fill("+30");
  await edit.getByRole("button", { name: "Save", exact: true }).click();
  await expect(edit).toHaveCount(0);
  await expect(plextor).toContainText("Top bay");
  await expect(plextor).toContainText("Read offset +30, set by hand");

  // A rename sends only the name: the offset it opened with would put
  // back what it saw over someone else's change (#283).
  const patches: unknown[] = [];
  page.on("request", (request) => {
    if (request.method() === "PATCH" && /\/api\/drives\/\d+$/.test(request.url())) patches.push(request.postDataJSON());
  });
  await plextor.getByRole("button", { name: /^Settings/ }).click();
  await edit.getByLabel("Name").fill("Upper bay");
  await edit.getByRole("button", { name: "Save", exact: true }).click();
  await expect(edit).toHaveCount(0);
  await expect(plextor).toContainText("Upper bay");
  expect(patches).toEqual([{ name: "Upper bay" }]);

  // Its read settings: the defaults, and no history yet.
  await expect(plextor).toContainText("Read speed max");
  await plextor.getByRole("button", { name: /^Settings/ }).click();
  await expect(edit.getByLabel("Read speed")).toHaveValue("max");
  await expect(edit).toContainText("No Rip has measured");
  await edit.getByLabel("Read speed").fill("49");
  await edit.getByLabel("Read speed").fill("400");
  await expect(edit.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
  await edit.getByLabel("Read speed").fill("24x");
  await edit.getByLabel("Slow under, of its usual").fill("60");
  await edit.getByLabel("Slow under, without history").fill("");
  await edit.getByRole("button", { name: "Save", exact: true }).click();
  await expect(edit).toHaveCount(0);
  await expect(plextor).toContainText("Read speed 24");
  // Only the read settings it changed, and not the name.
  expect(patches.at(-1)).toEqual({ read_speed: "24", slow_below_percent: 60, slow_below_times: null });

  // A Drive with history shows its usual rate by band, and which bands
  // have too few Rips to go by.
  await page.route(/\/api\/drives\/\d+\/read-rates$/, (route) =>
    route.fulfill({
      json: {
        rips: 4,
        min_rips: 3,
        bands: [
          { start_sector: 0, end_sector: 22500, times: 7.04, rips: 4, stretches: 40, usual: true },
          { start_sector: 90000, end_sector: 112500, times: 13.96, rips: 2, stretches: 9, usual: false },
        ],
      },
    }),
  );
  await plextor.getByRole("button", { name: /^Settings/ }).click();
  await expect(edit).toContainText("From 4 Rips; a band needs 3");
  await expect(fact(edit, "0:00–5:00")).toHaveText("7× · 4 Rips");
  await expect(fact(edit, "20:00–25:00")).toHaveText("14× · 2 of 3 Rips: not yet");
  await edit.getByRole("button", { name: "Cancel" }).click();
  await expect(edit).toHaveCount(0);
  await page.unroute(/\/api\/drives\/\d+\/read-rates$/);

  // Disabling it disconnects it.
  await page.getByRole("switch", { name: "Enabled" }).click();
  await expect(page.getByText("Disabled", { exact: true })).toBeVisible();
  await agent.disconnect();
});

test("a Drive shows what the native engine detected, takes its overrides, and detects again", async ({ page }) => {
  // #817, in a test of its own (#887): the Agent and Drive are this test's.
  const agent = await FakeAgent.register(page.request, "native-drive");
  await agent.connect(page.request);
  agent.reportDrives([{ device: "/dev/sr0", vendor: "PLEXTOR", model: "PX-W4824TA", serial: `N-${agent.name}` }]);
  // Stored before the page loads: its live event could come before the
  // page listens, and the page would never list the Drive (#902).
  await expect
    .poll(async () => (await (await page.request.get(`/api/agents/${agent.id}/drives`)).json()).length)
    .toBe(1);
  // Where its row was, until Agents had pages.
  await page.goto(`/settings/agents?agent=${agent.id}`);
  await expect(page).toHaveURL(new RegExp(`/settings/agents/${agent.id}$`));
  const plextor = driveRows(page, agent.name).filter({ hasText: "PX-W4824TA" });
  await expect(plextor).toBeVisible();
  const edit = page.getByRole("dialog");
  const patches: unknown[] = [];
  page.on("request", (request) => {
    if (request.method() === "PATCH" && /\/api\/drives\/\d+$/.test(request.url())) patches.push(request.postDataJSON());
  });

  // Nothing detected yet, then the Agent's.
  await plextor.getByRole("button", { name: /^Settings/ }).click();
  await expect(edit).toContainText("Not detected yet");
  await expect(edit.getByRole("button", { name: "Detect again" })).toBeDisabled();
  await expect(edit).toContainText("Put a disc in to detect again.");
  await edit.getByRole("button", { name: "Cancel" }).click();
  agent.send({
    type: "drive_features",
    drive: { device: "/dev/sr0" },
    engine: "native",
    engine_version: "1.6.0",
    vendor: "PLEXTOR",
    model: "PX-W4824TA",
    firmware: "1.04",
    accurate_stream: true,
    c2: { supported: true, layout: "subchannel_first" },
    cache: { caches: true, kib: 1024, fua_empties: true, sure: true },
  });
  await expect(async () => {
    await plextor.getByRole("button", { name: /^Settings/ }).click();
    try {
      await expect(fact(edit, "Cache")).toHaveText("about 1024 KiB, FUA empties it", { timeout: 1000 });
    } finally {
      await edit.getByRole("button", { name: "Cancel" }).click();
    }
  }).toPass();
  await plextor.getByRole("button", { name: /^Settings/ }).click();
  await expect(fact(edit, "Accurate stream")).toHaveText("yes");
  await expect(fact(edit, "C2 pointers")).toHaveText("yes, after the subchannel");
  await expect(edit).toContainText("with native 1.6.0, firmware 1.04");

  // The overrides: a cache set by hand, and C2 not used.
  await edit.getByRole("radio", { name: "Caches", exact: true }).click();
  await edit.getByLabel("Cache size").fill("2048");
  await edit.getByRole("radio", { name: "Don't use" }).click();
  await edit.getByRole("button", { name: "Save", exact: true }).click();
  await expect(edit).toHaveCount(0);
  expect(patches.at(-1)).toEqual({ cache: { mode: "size", kib: 2048 }, c2: "off" });
  await plextor.getByRole("button", { name: /^Settings/ }).click();
  await expect(edit.getByRole("radio", { name: "Caches", exact: true })).toBeChecked();
  await expect(edit.getByLabel("Cache size")).toHaveValue("2048");
  await expect(edit.getByRole("radio", { name: "Don't use" })).toBeChecked();
  await edit.getByRole("button", { name: "Cancel" }).click();

  // With a disc in, Detect again asks the Agent, and shows its refusal.
  agent.reportDisc("/dev/sr0", { musicbrainz_id: "nljDXdC8B_pDwbdY1vZJvdrAZI4-", toc: "1+1+55370+150", tracks: [1] });
  await expect(async () => {
    await plextor.getByRole("button", { name: /^Settings/ }).click();
    try {
      await expect(edit.getByRole("button", { name: "Detect again" })).toBeEnabled({ timeout: 1000 });
    } catch (error) {
      await edit.getByRole("button", { name: "Cancel" }).click();
      throw error;
    }
  }).toPass();
  // The fake Agent answers every command as done.
  await edit.getByRole("button", { name: "Detect again" }).click();
  const asked = await agent.next("command", (m) => (m.command as { type: string }).type === "detect_drive");
  expect(asked.command).toEqual({ type: "detect_drive", drive: { device: "/dev/sr0" } });
  await expect(edit).toContainText("Detected.");
  // A refusal is the Agent's message.
  await page.route(/\/api\/drives\/\d+\/detect$/, (route) =>
    route.fulfill({ status: 409, json: { code: "conflict", message: "the drive isn't ready" } }),
  );
  await edit.getByRole("button", { name: "Detect again" }).click();
  await expect(edit.getByRole("alert")).toHaveText("The drive isn't ready");
  await page.unroute(/\/api\/drives\/\d+\/detect$/);
  await edit.getByRole("button", { name: "Cancel" }).click();
  agent.reportDisc("/dev/sr0", null);
  await agent.disconnect();
});

test("each Agent shows the version it runs, and whether it's behind the server", async ({ page }) => {
  // #493: the version from its hello, against the server's (/healthz).
  const server = ((await (await page.request.get("/healthz")).json()) as { version: string }).version;
  const old = await FakeAgent.register(page.request, "behind");
  await old.connect(page.request, { version: "0.9.0" });
  const ahead = await FakeAgent.register(page.request, "ahead");
  await ahead.connect(page.request, { version: "99.0.0" });
  const silent = await FakeAgent.register(page.request, "silent");

  await page.goto("/settings/agents");
  const row = (name: string) => agentRow(page, name);
  await expect(row(old.name)).toContainText("Version 0.9.0 (older than the server)");
  await expect(row(ahead.name)).toContainText("Version 99.0.0 (newer than the server)");
  await expect(row(silent.name)).toContainText("Never connected");
  await expect(row(silent.name)).not.toContainText("Version");

  // On its page too.
  await row(silent.name).getByRole("link").click();
  await expect(page.getByText("Version not reported yet")).toBeVisible();
  await page.goto(`/settings/agents/${old.id}`);
  await expect(page.getByText(`Version 0.9.0, older than the server (${server})`)).toBeVisible();

  // Upgraded, it reconnects saying the server's own: the page follows, with no hint.
  await old.disconnect();
  await old.connect(page.request, { version: server });
  await expect(page.getByText(`Version ${server}`, { exact: true })).toBeVisible();
  await expect(page.getByText(/than the server/)).toHaveCount(0);
  await old.disconnect();
  await ahead.disconnect();
});

test("the drive offset list is fetched from AccurateRip with one button", async ({ page }) => {
  // Mocked: the smoke server never asks AccurateRip, and a fetch would
  // change every worker's Drives (tests/drive_offsets.rs fetches from a
  // fake). The list itself never reaches the browser, only its state.
  let state: Record<string, unknown> = { list: null, kept: "data_directory" };
  let fetched = 0;
  await page.route("**/api/drive-offsets", (route) => route.fulfill({ json: state }));
  await page.route("**/api/drive-offsets/fetch", (route) => {
    fetched++;
    state = {
      list: { drives: 4812, source: "https://www.accuraterip.com/driveoffsets.htm", fetched_at: "2026-11-16T10:00:00Z" },
      kept: "data_directory",
    };
    return route.fulfill({ json: state });
  });
  await page.goto("/settings/agents");
  const section = card(page, "Drive read offsets");
  await expect(section).toContainText("No drive offset list: offsets are unknown until fetched or set by hand.");
  await section.getByRole("button", { name: "Fetch from AccurateRip" }).click();
  await expect(page.getByText("Fetched 4,812 drives from AccurateRip")).toBeVisible();
  await expect(section.getByText(/^AccurateRip drive offsets: /)).toHaveText(/^AccurateRip drive offsets: 4,812 drives, fetched /);
  await expect(section.getByRole("button", { name: "Fetch again" })).toBeEnabled();
  expect(fetched).toBe(1);

  // A failed fetch says why, and the list stays.
  await page.unroute("**/api/drive-offsets/fetch");
  await page.route("**/api/drive-offsets/fetch", (route) =>
    route.fulfill({ status: 502, json: { code: "upstream", message: "AccurateRip couldn't be reached" } }),
  );
  await section.getByRole("button", { name: "Fetch again" }).click();
  await expect(page.getByText("The list wasn't fetched")).toBeVisible();
  await expect(page.getByText("AccurateRip couldn't be reached")).toBeVisible();
  await expect(section.getByText(/^AccurateRip drive offsets: /)).toContainText("4,812 drives");

  // The configuration's own file isn't fetched here.
  state = { list: { drives: 12, source: null, fetched_at: null }, kept: "configured" };
  await page.reload();
  await expect(section.getByText(/^AccurateRip drive offsets: /)).toHaveText("AccurateRip drive offsets: 12 drives");
  await expect(section).toContainText("updated there, not here");
  await expect(section.getByRole("button")).toHaveCount(0);

  // Without a data directory there's nowhere to keep it.
  state = { list: null, kept: "nowhere" };
  await page.reload();
  await expect(section.getByRole("button", { name: "Fetch from AccurateRip" })).toBeDisabled();
  await expect(section).toContainText("no data directory");
});

test("a Media library is made with a live naming preview", async ({ page, isMobile }) => {
  const agent = await FakeAgent.register(page.request, "library-host");
  await agent.connect(page.request);

  // A Release with more than one Medium, from the seed, to preview.
  const listed = await page.request.get("/api/releases?limit=100&sort=title");
  const { releases } = (await listed.json()) as {
    releases: { id: number; medium_count: number; title: { original: string }; artist_credit: { display: string } }[];
  };
  const release = releases.find((r) => r.medium_count > 1)!;
  expect(release, "the seed has a Release with more than one Medium").toBeDefined();

  await page.goto("/settings/media-libraries/new");
  await expect(page).toHaveTitle("New Media library · Discurator");
  await expect(page.getByLabel("Name", { exact: true })).toBeVisible();
  const name = `Lossless ${unique()}`;
  await page.getByLabel("Name", { exact: true }).fill(name);
  await choose(page.getByRole("combobox", { name: "Agent" }), agent.name);
  // The Agent's allowed root, picked from what it reported.
  await expect(page.getByText(`${agent.name} allows roots under ${agent.root}.`)).toBeVisible();
  await page.getByLabel("Root").fill("/srv");
  await expect(page.getByText(`Not under a root ${agent.name} allows.`)).toBeVisible();
  await page.getByRole("option", { name: agent.root }).click();
  await expect(page.getByLabel("Root")).toHaveValue(agent.root);
  await expect(page.getByText(`${agent.name} allows this root.`)).toBeVisible();

  await page.getByRole("button", { name: "Create Media library" }).click();
  await expect(page).toHaveURL(/\/settings\/media-libraries\/\d+$/);

  // How it names files is a tab of its own.
  await page.getByRole("navigation", { name, exact: true }).getByRole("link", { name: "Naming and tags" }).click();
  await expect(page.getByLabel("Folder", { exact: true })).toBeVisible();

  // The preview is beside the form, or on phones in a drawer of its own.
  const preview = isMobile ? page.getByRole("dialog", { name: "Preview" }) : card(page, "Preview");
  const openPreview = async () => {
    if (isMobile) await page.getByRole("button", { name: "Preview" }).click();
  };
  const closePreview = async () => {
    if (!isMobile) return;
    await preview.getByRole("button", { name: "Close" }).click();
    await expect(preview).toHaveCount(0);
  };

  // Preview the Release.
  await openPreview();
  await page.getByRole("combobox", { name: "Release to preview" }).click();
  await page.getByPlaceholder("Search Releases…").fill(release.title.original);
  await page.getByRole("option").filter({ hasText: release.artist_credit.display }).first().click();
  await closePreview();

  // As typed: a pattern of the folder's, and what the server makes of it.
  const folder = page.getByLabel("Folder", { exact: true });
  await folder.fill("{album_artist}/");
  await page.getByRole("button", { name: "{year}", exact: true }).click();
  await expect(folder).toHaveValue("{album_artist}/{year}");
  await folder.fill("{album_artist}/{year} {nope}");
  await openPreview();
  await expect(preview.getByRole("alert")).toContainText("nope");
  await closePreview();
  await folder.fill("{album}<, {year}>");
  const expected = await page.request.post("/api/media-libraries/preview", {
    data: { release_id: release.id, folder_pattern: "{album}<, {year}>" },
  });
  const named = (await expected.json()) as { folder: string; files: { path: string }[] };
  await openPreview();
  await expect(preview.getByRole("alert")).toHaveCount(0);
  await expect(preview).toContainText(named.folder);
  await expect(preview).toContainText("CD1");
  await expect(preview).toContainText(named.files[0].path.split("/").pop()!);
  await expect(preview).toContainText("No two Tracks get the same path.");
  // Picking a file shows its tags.
  await preview.getByRole("button", { name: named.files[1].path.split("/").pop()! }).click();
  await expect(preview).toContainText(`Tags of ${named.files[1].path.split("/").pop()}`);
  await closePreview();

  // Paths in a romanisation, tags in the Originals.
  await page.getByRole("button", { name: "Add a language or script" }).first().click();
  await page.getByRole("option", { name: /^ja-Latn/ }).click();
  await expect(page.getByRole("list", { name: "In paths" })).toContainText("ja-Latn");

  await cardFooter(page, isMobile, "Folders and files").getByRole("button", { name: "Save" }).click();
  await expect(page.getByText(`Saved ${name}`)).toBeVisible();
  // Saving that card left what the other had.
  const saved = page.waitForResponse((r) => r.request().method() === "PUT" && r.url().includes("/api/media-libraries/"));
  await cardFooter(page, isMobile, "Names and covers").getByRole("button", { name: "Save" }).click();
  expect((await saved).ok()).toBe(true);
  await page.reload();
  await expect(page.getByLabel("Folder", { exact: true })).toHaveValue("{album}<, {year}>");
  await expect(page.getByRole("list", { name: "In paths" })).toContainText("ja-Latn");

  // It's in the list, on its Agent.
  if (isMobile) await page.goto("/settings/media-libraries");
  else await page.getByRole("navigation", { name: "Settings" }).getByRole("link", { name: "Media libraries" }).click();
  const listedRow = page.getByRole("list", { name: "Media libraries" }).getByRole("listitem").filter({ hasText: name });
  await expect(listedRow).toContainText(agent.name);
  await expect(listedRow).toContainText(agent.root);
  await agent.disconnect();
});

test("a Media library's page has a breadcrumb, and asks before dropping changes", async ({ page, isMobile }) => {
  const agent = await FakeAgent.register(page.request, "guard-host");
  await agent.connect(page.request);
  const name = `Guarded ${unique()}`;
  const made = await page.request.post("/api/media-libraries", {
    data: { name, agent_id: agent.id, root_path: agent.root },
  });
  expect(made.ok(), await made.text()).toBe(true);
  const { id } = (await made.json()) as { id: number };
  await agent.disconnect();

  await page.goto(`/settings/media-libraries/${id}`);
  await expect(page.getByLabel("Name", { exact: true })).toHaveValue(name);
  await expect(page).toHaveTitle(`${name} · Discurator`);
  const up = isMobile
    ? page.getByRole("link", { name: "Back to Media libraries" })
    : page.getByRole("navigation", { name: "breadcrumb" }).getByRole("link", { name: "Media libraries" });
  if (!isMobile) {
    const crumbs = page.getByRole("navigation", { name: "breadcrumb" });
    await expect(crumbs.getByRole("link", { name: "Settings" })).toHaveAttribute("href", "/settings");
    await expect(crumbs).toContainText(name);
  }

  // Unchanged, it leaves without asking.
  await up.click();
  await expect(page).toHaveURL(/\/settings\/media-libraries$/);
  await page.goto(`/settings/media-libraries/${id}`);
  await expect(page.getByLabel("Name", { exact: true })).toHaveValue(name);

  // Cancel puts a card's settings back as they were saved.
  const form = cardFooter(page, isMobile, "Media library");
  await page.getByLabel("Name", { exact: true }).fill(`${name} renamed`);
  await form.getByRole("button", { name: "Cancel" }).click();
  await expect(page.getByLabel("Name", { exact: true })).toHaveValue(name);

  // Changed, going up asks; keeping the changes stays on the page with them.
  await page.getByLabel("Name", { exact: true }).fill(`${name} renamed`);
  await up.click();
  const ask = page.getByRole("alertdialog", { name: `Discard your changes to ${name}?` });
  await expect(ask).toBeVisible();
  await ask.getByRole("button", { name: "Keep editing" }).click();
  await expect(ask).toHaveCount(0);
  await expect(page).toHaveURL(new RegExp(`/settings/media-libraries/${id}$`));
  await expect(page.getByLabel("Name", { exact: true })).toHaveValue(`${name} renamed`);

  // Discarding them leaves, and nothing was saved.
  await up.click();
  await ask.getByRole("button", { name: "Discard changes" }).click();
  await expect(page).toHaveURL(/\/settings\/media-libraries$/);
  const kept = await (await page.request.get(`/api/media-libraries/${id}`)).json();
  expect(kept.name).toBe(name);

  // Saved changes leave without asking, even before the page has fetched
  // the library again (held back here, as under load): what the save
  // answered is what's saved (#247).
  await page.goto(`/settings/media-libraries/${id}`);
  await expect(page.getByLabel("Name", { exact: true })).toHaveValue(name);
  let refetched = () => {};
  const held = new Promise<void>((resolve) => (refetched = resolve));
  await page.route(`**/api/media-libraries/${id}`, async (route) => {
    if (route.request().method() === "GET") await held;
    await route.continue();
  });
  await page.getByLabel("Name", { exact: true }).fill(`${name} saved`);
  await form.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText(`Saved ${name} saved`)).toBeVisible();
  await up.click();
  await expect(page).toHaveURL(/\/settings\/media-libraries$/);
  await expect(ask).toHaveCount(0);
  refetched();
});

test("a Media library's settings and its own page lead to each other", async ({ page, smoker }) => {
  const agent = await FakeAgent.register(page.request, "there-and-back");
  await agent.connect(page.request);
  const name = `There ${unique()}`;
  const made = await page.request.post("/api/media-libraries", {
    data: { name, agent_id: agent.id, root_path: agent.root },
  });
  expect(made.ok(), await made.text()).toBe(true);
  const { id } = (await made.json()) as { id: number };
  await agent.disconnect();
  const toPage = page.getByRole("link", { name: "Open Media library" });

  await page.goto(`/media-libraries/${id}`);
  // The page's own button: the sidebar has a Settings too.
  const toSettings = page.getByRole("main").getByRole("link", { name: "Settings", exact: true });
  await toSettings.click();
  await expect(page.getByLabel("Name", { exact: true })).toHaveValue(name);
  await toPage.click();
  await expect(page).toHaveURL(new RegExp(`/media-libraries/${id}$`));
  await expect(toSettings).toBeVisible();

  // It's on both tabs, and asks before dropping changes, as any way out does.
  await page.goto(`/settings/media-libraries/${id}?part=naming`);
  await page.getByLabel("Folder", { exact: true }).fill("{album}");
  await toPage.click();
  const ask = page.getByRole("alertdialog", { name: `Discard your changes to ${name}?` });
  await ask.getByRole("button", { name: "Keep editing" }).click();
  await expect(page).toHaveURL(new RegExp(`/settings/media-libraries/${id}\\?part=naming$`));
  await expect(page.getByLabel("Folder", { exact: true })).toHaveValue("{album}");
  await toPage.click();
  await ask.getByRole("button", { name: "Discard changes" }).click();
  await expect(page).toHaveURL(new RegExp(`/media-libraries/${id}$`));

  // Someone who can't change them has it too.
  await signIn(page, `${smoker.name} member`, { admin: false });
  await page.goto(`/settings/media-libraries/${id}`);
  await expect(page.getByTestId("admin-notice")).toBeVisible();
  await toPage.click();
  await expect(page).toHaveURL(new RegExp(`/media-libraries/${id}$`));
});

/** A Media library on an Agent that is offline, open in its settings. */
async function library(page: Page, name: string) {
  const agent = await FakeAgent.register(page.request, "deletion-host");
  await agent.connect(page.request);
  const made = await page.request.post("/api/media-libraries", {
    data: { name, agent_id: agent.id, root_path: agent.root },
  });
  expect(made.ok(), await made.text()).toBe(true);
  await agent.disconnect();
  const { id } = (await made.json()) as { id: number };
  return { id, agent };
}

test("a Media library isn't deleted while a Scan of it hasn't ended, and is once it has", async ({ page }) => {
  const name = `Leaving ${unique()}`;
  const { id, agent } = await library(page, name);
  const scan = await page.request.post(`/api/media-libraries/${id}/scans`, { data: {} });
  expect(scan.ok(), await scan.text()).toBe(true);
  const { job_id } = (await scan.json()) as { job_id: number };

  await page.goto(`/settings/media-libraries/${id}`);
  await page.getByRole("button", { name: "Delete Media library" }).click();
  const waits = page.getByRole("dialog", { name: `${name} can't be deleted yet` });
  await expect(waits).toContainText("A Scan hasn't ended");
  await expect(waits.getByRole("button", { name: "Delete Media library" })).toHaveCount(0);
  await expect(waits.getByRole("link", { name: "Open Scan" })).toHaveAttribute("href", `/media-libraries/${id}/scan`);

  // Stopped elsewhere, the dialog asks instead.
  expect((await page.request.post(`/api/jobs/${job_id}/cancel`)).ok()).toBe(true);
  const asks = page.getByRole("dialog", { name: `Delete ${name}?` });
  await expect(asks).toContainText(`Discurator forgets this Media library. No file is touched: what's there stays in ${agent.root}`);
  await expect(asks.getByText("What you lose")).toHaveCount(0);
  await asks.getByRole("button", { name: "Delete Media library" }).click();
  await expect(page.getByText(`Deleted ${name}`)).toBeVisible();
  await expect(page).toHaveURL(/\/settings\/media-libraries$/);
  expect((await page.request.get(`/api/media-libraries/${id}`)).status()).toBe(404);
});

test("deleting a Media library says how many Holdings go, and sends that number", async ({ page }) => {
  const name = `Full ${unique()}`;
  const { id } = await library(page, name);
  // Real Holdings need a real Agent's Scan (`tests/scans.rs` deletes those).
  let holdings = 1204;
  await page.route(`**/api/media-libraries/${id}/deletion`, (route) =>
    route.fulfill({ json: { holdings, in_the_way: [] } }),
  );
  const sent: (string | null)[] = [];
  await page.route(`**/api/media-libraries/${id}?*`, async (route) => {
    if (route.request().method() !== "DELETE") return route.fallback();
    sent.push(new URL(route.request().url()).searchParams.get("forget_holdings"));
    if (sent.length > 1) return route.fulfill({ status: 204 });
    holdings = 1205;
    await route.fulfill({
      status: 409,
      json: { code: "conflict", message: "the Media library has 1205 Holdings by now, not 1204: look at it again" },
    });
  });
  await page.goto(`/settings/media-libraries/${id}`);
  await page.getByRole("button", { name: "Delete Media library" }).click();
  const asks = page.getByRole("dialog", { name: `Delete ${name}?` });
  await expect(asks).toContainText("forgets this Media library and its 1,204 Holdings. No file is touched");
  await expect(asks).toContainText("Your Releases, Copies and Rips stay too.");
  await expect(asks).toContainText("brings back the Media library and its settings, but not its Holdings");
  // One more by the time it's pressed: refused, and the dialog says the new number.
  await asks.getByRole("button", { name: "Delete Media library" }).click();
  await expect(asks).toContainText("by now, not 1204");
  await expect(asks).toContainText("its 1,205 Holdings");
  await asks.getByRole("button", { name: "Delete Media library" }).click();
  await expect(page).toHaveURL(/\/settings\/media-libraries$/);
  expect(sent).toEqual(["1204", "1205"]);
});

test("everything in the way of deleting a Media library says where it is settled", async ({ page }) => {
  const name = `Busy ${unique()}`;
  const { id, agent } = await library(page, name);
  const obstacle = (kind: string, count: number, id: number, release_id: number | null = null) => ({ kind, count, id, release_id });
  await page.route(`**/api/media-libraries/${id}/deletion`, (route) =>
    route.fulfill({
      json: {
        holdings: 3,
        in_the_way: [
          obstacle("rip_session", 1, 5),
          obstacle("staged_rip", 2, 6, 77),
          obstacle("unsent_rip", 1, 7, 78),
          obstacle("transfer", 3, 8),
          obstacle("bulk_job", 1, 9),
          obstacle("job", 1, 10),
        ],
      },
    }),
  );
  await page.goto(`/settings/media-libraries/${id}`);
  await page.getByRole("button", { name: "Delete Media library" }).click();
  const waits = page.getByRole("dialog", { name: `${name} can't be deleted yet` });
  const rows = waits.getByRole("list", { name: "In the way" }).getByRole("listitem");
  for (const [text, link, href] of [
    ["A disc is being ripped into it", "Open Ripping", "/ripping"],
    ["2 Rips wait in it to be finished", "Open Release", "/releases/77?tab=files"],
    ["1 Rip for it is still where it was ripped", "Open Transfers", `/jobs/transfers?view=failed&library=${id}`],
    ["3 Transfers into it or out of it haven't ended", "Open Transfers", `/jobs/transfers?library=${id}`],
    ["1 Bulk job hasn't ended", "Open Bulk job", "/jobs/bulk/9"],
    ["1 Job on its files hasn't ended", "Open Job", `/jobs?agent=${agent.id}&job=10`],
  ]) {
    await expect(rows.filter({ hasText: text }).getByRole("link", { name: link })).toHaveAttribute("href", href);
  }
  // As many as these scroll on a phone, none over the next. Measured in one
  // go: the sheet may still be sliding in (#1360).
  const gaps = await rows.evaluateAll((all) =>
    all.slice(1).map((row, i) => row.getBoundingClientRect().top - all[i].querySelector("a")!.getBoundingClientRect().bottom),
  );
  expect(gaps).toHaveLength(5);
  expect(Math.min(...gaps)).toBeGreaterThanOrEqual(0);
  await waits.getByRole("button", { name: "Close" }).last().click();
  await expect(waits).toHaveCount(0);
});

test("a token's last use follows the User menu's Times choice", async ({ page, isMobile, playwright }) => {
  const name = `Times ${unique()}`;
  const made = await page.request.post("/api/me/tokens", { data: { name } });
  expect(made.ok(), await made.text()).toBe(true);
  const { token } = (await made.json()) as { token: string };
  await page.goto("/settings/tokens");
  const script = await playwright.request.newContext({
    baseURL: new URL(page.url()).origin,
    extraHTTPHeaders: { Authorization: `Bearer ${token}` },
  });
  expect((await script.get("/api/me")).ok()).toBe(true);
  await script.dispose();
  await page.reload();
  const row = page.getByRole("list", { name: "API tokens" }).getByRole("listitem").filter({ hasText: name });
  await expect(row).toContainText(/· used (now|\d+ (second|minute)s? ago)/);

  if (isMobile) await page.getByRole("button", { name: "Open menu" }).click();
  await page.getByRole("button", { name: "User menu" }).click();
  await page.getByRole("menuitemradio", { name: "Date and time" }).click();
  if (isMobile) await page.keyboard.press("Escape");
  await expect(row).toContainText(/· used \d{1,2}:\d{2}/);
});

test("an API token shows once, works, and is refused once revoked", async ({ page, playwright, smoker }) => {
  const name = `Backup script ${unique()}`;
  await page.goto("/settings/tokens");
  await heading(page, "API tokens");
  await page.getByRole("button", { name: "New token" }).first().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("What is it for?").fill(name);
  await dialog.getByRole("button", { name: "Create token" }).click();
  await expect(dialog).toContainText("It won't be shown again");
  const token = await shown(dialog, "API token");
  expect(token).toMatch(/^dsp_/);
  await dialog.getByRole("button", { name: "Done" }).click();
  // Before the token is used: the list's refetch after making it can be
  // slower than the script below, and then shows it used (#247).
  const row = page.getByRole("list", { name: "API tokens" }).getByRole("listitem").filter({ hasText: name });
  await expect(row).toContainText("never used");

  // A program without the session's cookie, using the token.
  const baseURL = new URL(page.url()).origin;
  const script = await playwright.request.newContext({
    baseURL,
    extraHTTPHeaders: { Authorization: `Bearer ${token}` },
  });
  const me = await script.get("/api/me");
  expect(me.status()).toBe(200);
  expect((await me.json()).name).toBe(smoker.name);

  await row.getByRole("button", { name: "Revoke" }).click();
  // The row can leave the list while it is refetched (on a live event)
  // before the revoke has reached the server: wait for its
  // answer before trying the token again.
  const revoked = page.waitForResponse(
    (response) => response.request().method() === "DELETE" && /\/api\/me\/tokens\/\d+$/.test(response.url()),
  );
  const asked = page.getByRole("alertdialog");
  await expect(asked).toContainText("This can't be undone");
  await expect(asked.getByRole("button", { name: "Cancel" })).toBeVisible();
  await asked.getByRole("button", { name: "Revoke token" }).click();
  expect((await revoked).ok()).toBe(true);
  await expect(row).toHaveCount(0);
  expect((await script.get("/api/me")).status()).toBe(401);
  await script.dispose();
});

test("a token's scopes are chosen when it is made, and an MCP one comes with its command", async ({
  page,
  playwright,
}) => {
  const name = `Claude Code ${unique()}`;
  await page.goto("/settings/tokens");
  await heading(page, "API tokens");
  await page.getByRole("button", { name: "New token" }).first().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("What is it for?").fill(name);
  const api = dialog.getByRole("checkbox", { name: "API" });
  const mcp = dialog.getByRole("checkbox", { name: "MCP" });
  const readOnly = dialog.getByRole("checkbox", { name: "Read-only" });
  await expect(api).toBeChecked();
  await expect(mcp).not.toBeChecked();
  await expect(readOnly).not.toBeChecked();

  // Neither API nor MCP is no token: the form says so rather than asking.
  await api.click();
  await expect(dialog.getByText("Choose API, MCP or both.")).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Create token" })).toBeDisabled();

  await mcp.click();
  await readOnly.click();
  await expect(dialog.getByText("Choose API, MCP or both.")).toHaveCount(0);
  await dialog.getByRole("button", { name: "Create token" }).click();
  await expect(dialog).toContainText("It won't be shown again");
  const token = await shown(dialog, "API token");
  const command = await shown(dialog, "Add it to Claude Code");
  const origin = new URL(page.url()).origin;
  expect(command).toBe(
    `claude mcp add --transport http discurator ${origin}/api/mcp --header "Authorization: Bearer ${token}"`,
  );
  await dialog.getByRole("button", { name: "Done" }).click();

  const row = page.getByRole("list", { name: "API tokens" }).getByRole("listitem").filter({ hasText: name });
  await expect(row).toContainText(/Scopes:\s*MCP\s*Read-only/);
  await expect(row.getByText("API", { exact: true })).toHaveCount(0);

  // It is for MCP only: the REST API refuses it.
  const script = await playwright.request.newContext({
    baseURL: origin,
    extraHTTPHeaders: { Authorization: `Bearer ${token}` },
  });
  expect((await script.get("/api/me")).status()).toBe(403);
  await script.dispose();
});

test("a Media library's schedules are set and cleared in its settings, shown on its page, and notify", async ({
  page,
  isMobile,
}) => {
  const agent = await FakeAgent.register(page.request, "schedule-host");
  await agent.connect(page.request);
  const name = `Scheduled ${unique()}`;
  const made = await page.request.post("/api/media-libraries", {
    data: { name, agent_id: agent.id, root_path: agent.root },
  });
  expect(made.ok(), await made.text()).toBe(true);
  const { id } = (await made.json()) as { id: number };
  await agent.disconnect();

  // Weekly Scans on Wednesdays at 05:00, and a monthly verify on the 31st.
  await page.goto(`/settings/media-libraries/${id}`);
  const scheduling = card(page, "Scheduling");
  await expect(scheduling).toContainText("Hours are the server's time.");
  const scan = scheduling.getByRole("group", { name: "Scan schedule" });
  await choose(scheduling.getByRole("combobox", { name: "Scan", exact: true }), "Weekly");
  await choose(scan.getByRole("combobox", { name: "Day of the week" }), "Wednesday");
  await choose(scan.getByRole("combobox", { name: "Hour" }), "05:00 AM");
  await choose(scheduling.getByRole("combobox", { name: "Verify every Holding" }), "Monthly");
  await choose(scheduling.getByRole("combobox", { name: "Day of the month" }), "On the 31st");
  await expect(scheduling).toContainText("A month without that day runs on its last.");
  await cardFooter(page, isMobile, "Scheduling").getByRole("button", { name: "Save" }).click();
  await expect(page.getByText(`Saved ${name}`)).toBeVisible();
  const saved = await (await page.request.get(`/api/media-libraries/${id}`)).json();
  expect(saved.scan_schedule).toMatchObject({ every: "weekly", weekday: "wednesday", hour: 5 });
  expect(saved.verify_schedule).toMatchObject({ every: "monthly", day: 31, hour: 3 });
  await expect(scheduling).toContainText("Next run:");

  // The library's page says what is scheduled, and when it next runs.
  await page.goto(`/media-libraries/${id}`);
  await expect(page.getByText("Scans Wednesdays at 05:00 AM · next ")).toBeVisible();
  await expect(page.getByText("Verifies on the 31st of each month at 03:00 AM · next ")).toBeVisible();

  // What a scheduled Scan and verify found waits in the status bar, and
  // links to the Scan review and the verify's bulk job. (Mocked: no Agent
  // runs them here.)
  await page.route("**/api/media-libraries", async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    const response = await route.fetch();
    const libraries = (await response.json()) as { id: number }[];
    const json = libraries.map((library) =>
      library.id === id
        ? {
            ...library,
            scheduled_scan: {
              scan_id: 9_100_001,
              scheduled_for: "2026-11-25T03:00:00Z",
              state: "succeeded",
              found_albums: 2,
              waiting: 2,
            },
            scheduled_verify: {
              bulk_job_id: 9_100_002,
              scheduled_for: "2026-11-01T03:00:00Z",
              ended: true,
              damaged: 0,
              missing: 1,
              repaired: 0,
              unrepaired: 0,
              repairing: false,
              failed: 0,
            },
          }
        : library,
    );
    await route.fulfill({ response, json });
  });
  await page.reload();
  // A drawer on phones, opened from its own button.
  if (isMobile) await page.getByRole("button", { name: /waiting for you/ }).click();
  else await page.getByRole("region", { name: "Status bar" }).getByRole("button", { name: /^Show \d/ }).click();
  const tasks = isMobile ? page.getByRole("dialog") : page.getByRole("region", { name: "Status bar" });
  const scanTask = tasks.getByText(`Scheduled Scan of ${name}: 2 Found albums`);
  await expect(scanTask).toBeVisible();
  await expect(tasks.getByText(`Scheduled verify of ${name} found problems`)).toBeVisible();
  await expect(tasks).toContainText("1 Holding with files missing");
  await scanTask.locator("xpath=../..").getByRole("button", { name: "Review" }).click();
  await expect(page).toHaveURL(new RegExp(`/media-libraries/${id}/scan`));
  // The status bar's fetch from the page before can still be in the
  // handler. A plain `unroute` sends it on at once, and the handler's own
  // answer then fails the test, "Route is already handled" (#343, #846).
  await page.unrouteAll({ behavior: "ignoreErrors" });

  // Cleared: nothing scheduled.
  await page.goto(`/settings/media-libraries/${id}`);
  await choose(scheduling.getByRole("combobox", { name: "Scan", exact: true }), "Off");
  await cardFooter(page, isMobile, "Scheduling").getByRole("button", { name: "Save" }).click();
  await expect(page.getByText(`Saved ${name}`)).toBeVisible();
  const cleared = await (await page.request.get(`/api/media-libraries/${id}`)).json();
  expect(cleared.scan_schedule).toBeNull();
  expect(cleared.verify_schedule).toMatchObject({ every: "monthly", day: 31 });
});
