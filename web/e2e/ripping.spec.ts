import type { Locator, Page } from "@playwright/test";

import { FakeAgent } from "./fake-agent";
import { expect, listRows, test } from "./support";

// Ripping: two Drives on one fake Agent (`fake-agent.ts`), which speaks the
// Agent protocol. One Drive gets a disc a Copy's Medium has the disc ID of,
// starts it, shows its progress on the Track grid, and comes out Suspect,
// which is reviewed and discarded. The other gets a disc nothing has, whose
// MusicBrainz lookup is mocked in the browser (`page.route`) to name the
// same Release, so its Copy is picked in the dialog and both Drives rip at
// once. No disc is read: the Agent's reports are made up here. A third disc's
// Release is here linked to Discogs only (#432): the lookup suggests it, and
// the Rip goes into its Copy and links it to the MusicBrainz release. A
// fourth's Release has no Copy (#440): found in the dialog, it gets a new one.

async function post<T>(page: Page, path: string, data: unknown): Promise<T> {
  const response = await page.request.post(path, { data });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()) as T;
}

const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/** A made-up MusicBrainz disc ID, unique to this run. */
function discId(): string {
  let id = "";
  for (let i = 0; i < 27; i++) id += alphabet[Math.floor(Math.random() * alphabet.length)];
  return `${id}-`;
}

const toc = "1+3+60000+150+20000+40000";
const sha = (n: number) => n.toString(16).padStart(64, "0");

type StartRip = {
  drive: { device: string };
  disc_id: number;
  staging: { kind: string; root: string; name: string; media_library_id: number };
};

async function setUp(page: Page) {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const title = `Harbour Songs ${stamp}`;
  const known = discId();
  const collection = await post<{ id: number }>(page, "/api/collections", { name: `Ripping ${stamp}` });
  const { id: artistId } = await post<{ id: number }>(page, "/api/artists", {
    name: { original: `Smoke Artist ${stamp}`, variants: [] },
  });
  const release = await post<{ id: number }>(page, "/api/releases", {
    title: { original: title, variants: [] },
    artist_credit: { entries: [{ artist_id: artistId }] },
    media: [
      {
        position: 1,
        disc_ids: [known],
        tracks: [1, 2, 3].map((position) => ({
          position,
          title: { original: `Track ${position}`, variants: [] },
          length_ms: 200_000,
        })),
      },
    ],
  });
  const copy = await post<{ id: number; discs: { id: number }[] }>(page, "/api/copies", {
    release_id: release.id,
    collection_id: collection.id,
  });
  const agent = await FakeAgent.register(page.request, "ripping", { canRip: true });
  await agent.connect(page.request);
  const serial = stamp.replace(/\D/g, "");
  agent.reportDrives([
    { device: "/dev/sr0", vendor: "SMOKE", model: "Writer A", serial: `A${serial}` },
    { device: "/dev/sr1", vendor: "SMOKE", model: "Writer B", serial: `B${serial}` },
  ]);
  let drives: { id: number; device: string }[] = [];
  await expect
    .poll(async () => {
      drives = await (await page.request.get(`/api/agents/${agent.id}/drives`)).json();
      return drives.length;
    })
    .toBe(2);
  for (const drive of drives) {
    const name = drive.device === "/dev/sr0" ? `Left ${serial}` : `Right ${serial}`;
    const response = await page.request.patch(`/api/drives/${drive.id}`, { data: { name, offset_override: 6 } });
    expect(response.ok(), await response.text()).toBe(true);
  }
  const library = await post<{ id: number; name: string }>(page, "/api/media-libraries", {
    name: `Main ${stamp}`,
    agent_id: agent.id,
    root_path: agent.root,
  });
  return { title, known, release, copy, agent, library, left: `Left ${serial}`, right: `Right ${serial}` };
}

/** A Drive's card, by its heading. */
function driveCard(page: Page, name: string): Locator {
  return page.locator("section").filter({ has: page.getByRole("heading", { name, exact: true }) });
}

test("two Drives rip at once, an unknown disc is matched, and a Suspect Rip is reviewed", async ({ page, isMobile }) => {
  const made = await setUp(page);
  const { agent } = made;
  const unknown = discId();
  // The Release isn't linked to it really, so the Rip links it (#432): a
  // release of its own each run, since only one Release may be linked to one.
  const linkedTo = crypto.randomUUID();
  await page.route(`**/api/musicbrainz/discids/${unknown}*`, (route) =>
    route.fulfill({
      json: {
        disc_id: unknown,
        matched_by: "disc_id",
        matches: [
          {
            medium_positions: [1],
            release: {
              id: linkedTo,
              title: made.title,
              artist: "Smoke Artist",
              artist_credit: [],
              labels: [],
              media: [{ position: 1, track_count: 3, format: "CD" }],
              date: "2001",
              country: "GB",
              release_id: made.release.id,
            },
            suggestions: [],
          },
        ],
      },
    }),
  );

  await page.goto("/ripping");
  const left = driveCard(page, made.left);
  const right = driveCard(page, made.right);
  await expect(left.getByText("Insert a disc")).toBeVisible();
  await expect(right.getByText("Insert a disc")).toBeVisible();

  // A disc whose Medium has its disc ID: matched, ready to rip.
  agent.reportDisc("/dev/sr0", { musicbrainz_id: made.known, toc, tracks: [1, 2, 3] });
  await expect(left.getByText("Ready")).toBeVisible();
  await expect(left.getByText(made.title)).toBeVisible();
  await expect(left.getByLabel("Into Media library")).toContainText(made.library.name);
  await left.getByRole("button", { name: "Start Rip" }).click();
  const leftStart = (await agent.next("command", (m) => (m.command as { type: string }).type === "start_rip"))
    .command as StartRip;
  expect(leftStart.disc_id).toBe(made.copy.discs[0].id);
  expect(leftStart.staging.media_library_id).toBe(made.library.id);
  // The server commits the session after sending the command (#305), so
  // the Agent answers once the card says so, as a real one reading a disc does.
  await expect(left.getByText("Starting…")).toBeVisible();

  agent.send({
    type: "rip_progress",
    drive: { device: "/dev/sr0" },
    disc_id: leftStart.disc_id,
    track: 2,
    pass: "copy",
    done: 50,
    total: 100,
    tracks_done: 1,
    tracks_total: 3,
  });
  await expect(left.getByText("Track 2 of 3 · copy pass")).toBeVisible();
  await expect(left.getByText(/^1\. Track 1, Ripped/)).toBeVisible();
  await expect(left.getByText(/^2\. Track 2, Ripping now/)).toBeVisible();
  await expect(left.getByText(/^3\. Track 3, To rip/)).toBeVisible();

  // A disc nothing has: MusicBrainz names the Release, whose Copy is picked.
  agent.reportDisc("/dev/sr1", { musicbrainz_id: unknown, toc, tracks: [1, 2, 3] });
  await expect(right.getByText(/^In Discurator already\?/)).toBeVisible();
  await right.getByRole("button", { name: "Pick the Copy" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByText("Is it one of these Copies?")).toBeVisible();
  await dialog.getByText(/Ripping .* · Disc 1/).click();
  await dialog.getByRole("button", { name: "Start Rip" }).click();
  const rightStart = (await agent.next("command", (m) => (m.command as { type: string }).type === "start_rip"))
    .command as StartRip;
  expect(rightStart.drive.device).toBe("/dev/sr1");
  expect(rightStart.disc_id).toBe(made.copy.discs[0].id);
  await expect(dialog).toBeHidden();
  await expect(right.getByText("Starting…")).toBeVisible();
  // Every User sees every Drive, so other tests' Drives may be busy too.
  // Phones have no summary beside the title.
  if (test.info().project.name !== "phone") {
    await expect(page.getByText(/^([2-9]|\d{2,}) Drives busy/)).toBeVisible();
  }

  // The left one comes out Suspect: Track 2's passes differ, AccurateRip has
  // it with other checksums, and one rip in CTDB isn't enough to confirm it
  // (#1357). The Agent says nothing of each Track's Verdict, as an older one.
  const track = (number: number, clean: boolean) => ({
    number,
    checksums: { accuraterip_v1: number, accuraterip_v2: number, ctdb: number },
    clean,
    accuraterip: { status: clean ? "absent" : "mismatched" },
    ctdb: clean ? { status: "absent" } : { status: "matched", confidence: 1, offset: 0 },
  });
  const folder = `${leftStart.staging.root}/.discurator-staging/${leftStart.staging.name}`;
  agent.send({
    type: "rip",
    disc_id: leftStart.disc_id,
    drive: { device: "/dev/sr0" },
    read_offset: 6,
    verification: {
      verdict: "accurate",
      accuraterip: { status: "found" },
      ctdb: { status: "found" },
      tracks: [track(1, true), track(2, false), track(3, true)],
    },
    log: "smoke log",
    staged: {
      media_library_id: made.library.id,
      folder,
      tracks: [1, 2, 3].map((number) => ({
        number,
        file: `0${number}.flac`,
        hashes: { size: 1000, sha256: sha(number), audio_sha256: sha(number + 10) },
      })),
      extras: [],
    },
  });
  const why =
    "only 1 rip in CTDB matches, AccurateRip has other checksums, and test and copy didn't agree, or had errors";
  await expect(left.getByText(`The Rip needs a look: track 2: ${why}.`)).toBeVisible();
  await expect(left.getByText(/^2\. Track 2, Suspect/)).toBeVisible();
  await expect(left.getByText(/^1\. Track 1, Secure/)).toBeVisible();
  await left.getByRole("button", { name: "Review" }).click();
  const review = page.getByRole("dialog");
  await expect(review.getByText(`Track 2: ${why}.`)).toBeVisible();
  const tracks = listRows(page, isMobile, "Tracks");
  // A row opens to what a match means, and on a phone to what its passes said.
  await review.getByRole("button", { name: "Details of Track 2" }).click();
  await expect(review.getByText("1 rip in CTDB has this Track's audio, bit for bit")).toBeVisible();
  const differ = tracks.filter({ hasText: "Differ or errors" });
  await expect(differ).toHaveCount(1);
  // An Agent that connects elsewhere meanwhile has its Drives fetched (held
  // here) without the page making way for a skeleton, which closed this
  // dialog (#313).
  const other = await FakeAgent.register(page.request, "ripping-other", { canRip: true });
  let fetched = () => {};
  const drivesAsked = new Promise<void>((resolve) => (fetched = resolve));
  await page.route(`**/api/agents/${other.id}/drives`, async (route) => {
    fetched();
    await new Promise((resolve) => setTimeout(resolve, 1000));
    await route.continue();
  });
  await other.connect(page.request);
  await drivesAsked;
  await expect(differ).toHaveCount(1);
  await other.disconnect();
  await review.getByRole("button", { name: "Full log" }).click();
  await expect(review.getByRole("group", { name: "Full log" })).toContainText("smoke log");
  await review.getByText("Discard this Rip").click();
  await review.getByRole("button", { name: "Discard" }).click();
  await expect(review).toBeHidden();
  await expect(left.getByText(/^Discarding the staged files/)).toBeVisible();

  // The right one is stopped, which asks first.
  const ask = page.getByRole("alertdialog", { name: "Stop this Rip?" });
  await right.getByRole("button", { name: "Stop Rip" }).click();
  await expect(ask).toContainText("It has to start again from the first Track.");
  await ask.getByRole("button", { name: "Cancel" }).click();
  await right.getByRole("button", { name: "Stop Rip" }).click();
  await ask.getByRole("button", { name: "Stop Rip" }).click();
  await agent.next("command", (m) => (m.command as { type: string }).type === "cancel_rip");
  agent.send({ type: "rip_ended", drive: { device: "/dev/sr1" }, disc_id: rightStart.disc_id, outcome: { status: "cancelled" } });
  await expect(right.getByText("Stopped by User", { exact: true })).toBeVisible();
  await expect(right.getByText(/^Rip stopped/)).toBeVisible();
  await expect(right.getByRole("button", { name: "Rip again" })).toBeVisible();

  // Out with both discs.
  agent.reportDisc("/dev/sr1", null);
  await expect(right.getByText("Insert a disc")).toBeVisible();
  await agent.disconnect();
  // Its Drives stay, each saying so.
  for (const drive of [left, right]) await expect(drive.getByText(`${agent.name} is offline`)).toBeVisible();
});

test("a disc whose Release is here, linked to Discogs only, is ripped into its Copy", async ({ page }) => {
  const made = await setUp(page);
  const { agent } = made;
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  // Linked to Discogs only, as 0.11's migration left the catalogue: no
  // Medium has a disc ID, and no Release a MusicBrainz link.
  const barcode = `49${String(Math.floor(Math.random() * 1e11)).padStart(11, "0")}`;
  const collection = await post<{ id: number; name: string }>(page, "/api/collections", { name: `Shelf ${stamp}` });
  const { id: artistId } = await post<{ id: number }>(page, "/api/artists", {
    name: { original: `Migrated Artist ${stamp}`, variants: [] },
  });
  const fields = {
    title: { original: `Tide Tables ${stamp}`, variants: [] },
    artist_credit: { entries: [{ artist_id: artistId }] },
    date: "2014",
    label: "Smoke Records",
    catalogue_number: `SMK-${stamp}`,
    barcode,
    country: "JP",
    discogs_id: Math.floor(Math.random() * 1e9) + 1e9,
  };
  const release = await post<{ id: number }>(page, "/api/releases", {
    ...fields,
    media: [
      {
        position: 1,
        tracks: [1, 2, 3].map((position) => ({ position, title: { original: `Tide ${position}`, variants: [] } })),
      },
    ],
  });
  const copy = await post<{ id: number; discs: { id: number }[]; release: unknown }>(page, "/api/copies", {
    release_id: release.id,
    collection_id: collection.id,
  });
  const before = await (await page.request.get(`/api/releases/${release.id}`)).json();

  // MusicBrainz knows the disc, as the 2015 edition with the same barcode;
  // the server's suggestion of the Release is mocked with the rest of the
  // answer (tests/disc_suggestions.rs covers finding it).
  const unknown = discId();
  const musicbrainzId = crypto.randomUUID();
  await page.route(`**/api/musicbrainz/discids/${unknown}*`, (route) =>
    route.fulfill({
      json: {
        disc_id: unknown,
        matched_by: "disc_id",
        matches: [
          {
            medium_positions: [1],
            release: {
              id: musicbrainzId,
              title: `Tide Tables ${stamp}`,
              artist: `Migrated Artist ${stamp}`,
              artist_credit: [],
              labels: [{ name: "Smoke Records", catalogue_number: `SMK-${stamp}` }],
              media: [{ position: 1, track_count: 3, format: "CD" }],
              date: "2015-06-01",
              country: "JP",
              barcode,
              release_id: null,
            },
            suggestions: [{ release: copy.release, evidence: ["barcode", "catalogue_number"], copies: [copy] }],
          },
        ],
      },
    }),
  );

  await page.goto("/ripping");
  const right = driveCard(page, made.right);
  await expect(right.getByText("Insert a disc")).toBeVisible();
  agent.reportDisc("/dev/sr1", { musicbrainz_id: unknown, toc, tracks: [1, 2, 3] });
  await expect(right.getByText(/^In Discurator already\?/)).toBeVisible();
  await expect(right.getByText(/1 Release here may be it/)).toBeVisible();
  await right.getByRole("button", { name: "Pick the Copy" }).click();

  const dialog = page.getByRole("dialog");
  await expect(dialog.getByText("Same barcode")).toBeVisible();
  await expect(dialog.getByText("Same catalogue number")).toBeVisible();
  // Both years, side by side, MusicBrainz's marked as differing.
  const compared = dialog.getByRole("table", { name: `Tide Tables ${stamp} and MusicBrainz` });
  await expect(compared).toContainText("2014");
  await expect(compared).toContainText("2015 (differs)");
  // A second copy of it could be a new Copy of it, without a second Release.
  const copiesOf = dialog.getByRole("group", { name: `Tide Tables ${stamp}`, exact: true });
  await expect(copiesOf.getByRole("radio", { name: "A new Copy of this Release" })).toBeEnabled();
  // Strong evidence and one Copy: picked already.
  await expect(dialog.getByRole("radio", { name: `${collection.name} · Disc 1` })).toBeChecked();
  await expect(dialog.getByText(/linked to this MusicBrainz release, and nothing else about it changes/)).toBeVisible();
  await dialog.getByRole("button", { name: "Start Rip" }).click();
  const start = (await agent.next("command", (m) => (m.command as { type: string }).type === "start_rip"))
    .command as StartRip;
  expect(start.drive.device).toBe("/dev/sr1");
  expect(start.disc_id).toBe(copy.discs[0].id);
  await expect(dialog).toBeHidden();

  // No Release or Copy was made: the Release has the link, and the rest
  // as it was.
  const after = await (await page.request.get(`/api/releases/${release.id}`)).json();
  expect(after.musicbrainz_id).toBe(musicbrainzId);
  for (const key of ["title", "artist_credit", "date", "label", "catalogue_number", "barcode", "country", "discogs_id"])
    expect(after[key], key).toEqual(before[key]);
  const copies = await (await page.request.get(`/api/releases/${release.id}/copies`)).json();
  expect(copies).toHaveLength(1);

  agent.send({ type: "rip_ended", drive: { device: "/dev/sr1" }, disc_id: start.disc_id, outcome: { status: "cancelled" } });
  agent.reportDisc("/dev/sr1", null);
  await expect(right.getByText("Insert a disc")).toBeVisible();
  await agent.disconnect();
});

test("a lookup MusicBrainz was too busy for is retried with the disc in, and a release is picked by its text", async ({
  page,
}) => {
  const made = await setUp(page);
  const { agent } = made;
  const unknown = discId();
  const release = (country: string) => ({
    medium_positions: [1],
    release: {
      id: crypto.randomUUID(),
      title: "Busy Signals",
      artist: "The Retries",
      artist_credit: [],
      labels: [],
      media: [{ position: 1, track_count: 3, format: "CD" }],
      date: "1998",
      country,
      release_id: null,
    },
    suggestions: [],
  });
  let asked = 0;
  let answers = false;
  // Other workers' unknown discs are on the page too. Asking the real
  // MusicBrainz for several takes all the browser's connections for a while.
  await page.route("**/api/musicbrainz/discids/*", (route) =>
    route.fulfill({ json: { disc_id: discId(), matched_by: "disc_id", matches: [] } }),
  );
  await page.route(`**/api/musicbrainz/discids/${unknown}*`, (route) => {
    asked++;
    return answers
      ? route.fulfill({ json: { disc_id: unknown, matched_by: "disc_id", matches: [release("US"), release("AU")] } })
      : route.fulfill({
          status: 502,
          json: { code: "upstream", message: "MusicBrainz is busy: try again in a minute" },
        });
  });

  await page.clock.install();
  await page.goto("/ripping");
  const right = driveCard(page, made.right);
  await expect(right.getByText("Insert a disc")).toBeVisible();
  agent.reportDisc("/dev/sr1", { musicbrainz_id: unknown, toc, tracks: [1, 2, 3] });
  await expect(right.getByText(/^MusicBrainz didn't answer: MusicBrainz is busy/)).toBeVisible();
  await expect(right.getByRole("button", { name: "New Release and Copy" })).toBeHidden();

  // Asked again when told to, and by itself a minute later.
  const before = asked;
  await right.getByRole("button", { name: "Retry" }).click();
  await expect.poll(() => asked).toBe(before + 1);
  await expect(right.getByText(/^MusicBrainz didn't answer/)).toBeVisible();
  answers = true;
  await page.clock.runFor(61_000);
  await right.getByRole("button", { name: "New Release and Copy" }).click();

  // With text selected, such as a disc ID just copied, Chromium would ignore
  // a click on a label (#1355): pressing a release's text picks it all the same.
  const dialog = page.getByRole("dialog");
  const australian = dialog.getByRole("radio", { name: /Busy Signals/ }).nth(1);
  await expect(australian).not.toBeChecked();
  // On a phone the dialog slides up. Playwright waits for what it clicks to
  // stop moving, but not reliably on the fake clock, which has its frames.
  await dialog.evaluate((el) => Promise.all(el.getAnimations().map((animation: { finished: Promise<unknown> }) => animation.finished)));
  await dialog.getByText(unknown).selectText();
  await dialog.getByText(/1998 · AU/).click();
  await expect(australian).toBeChecked();

  await dialog.getByRole("button", { name: "Cancel" }).click();
  agent.reportDisc("/dev/sr1", null);
  await expect(right.getByText("Insert a disc")).toBeVisible();
  await agent.disconnect();
});

test("a Release found in the dialog with no Copy gets a new Copy, and the Rip goes into it", async ({ page, smoker }) => {
  const made = await setUp(page);
  const { agent } = made;
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  // Here, but with no Copy and no links (#440): nothing suggests it, so the
  // User finds it, and it gets a new Copy rather than a second Release.
  const { id: artistId } = await post<{ id: number }>(page, "/api/artists", {
    name: { original: `Found Artist ${stamp}`, variants: [] },
  });
  const title = `Lantern Hours ${stamp}`;
  const release = await post<{ id: number }>(page, "/api/releases", {
    title: { original: title, variants: [] },
    artist_credit: { entries: [{ artist_id: artistId }] },
    date: "2003",
    media: [
      {
        position: 1,
        tracks: [1, 2, 3].map((position) => ({ position, title: { original: `Lantern ${position}`, variants: [] } })),
      },
    ],
  });
  const unknown = discId();
  const musicbrainzId = crypto.randomUUID();
  await page.route(`**/api/musicbrainz/discids/${unknown}*`, (route) =>
    route.fulfill({
      json: {
        disc_id: unknown,
        matched_by: "disc_id",
        matches: [
          {
            medium_positions: [1],
            release: {
              id: musicbrainzId,
              title,
              artist: `Found Artist ${stamp}`,
              artist_credit: [],
              labels: [],
              media: [{ position: 1, track_count: 3, format: "CD" }],
              date: "2003",
              release_id: null,
            },
            suggestions: [],
          },
        ],
      },
    }),
  );

  await page.goto("/ripping");
  const right = driveCard(page, made.right);
  await expect(right.getByText("Insert a disc")).toBeVisible();
  agent.reportDisc("/dev/sr1", { musicbrainz_id: unknown, toc, tracks: [1, 2, 3] });
  await right.getByRole("button", { name: "New Release and Copy" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Find it in Discurator" }).click();
  await page.getByPlaceholder("Title, artist, catalogue number…").fill(title);
  await page.getByRole("option", { name: new RegExp(title) }).click();

  const found = dialog.getByRole("group", { name: title, exact: true });
  await expect(dialog.getByText("Found by you")).toBeVisible();
  await expect(dialog.getByText("No Copy of it that you may change has a Disc 1.")).toBeVisible();
  // It has no Copy, so a new one of it is picked, with a new Copy's fields.
  await expect(found.getByRole("radio", { name: "A new Copy of this Release" })).toBeChecked();
  await expect(dialog.getByRole("radio", { name: "None of these: a new Release and Copy" })).not.toBeChecked();
  await expect(dialog.getByText(/A new Copy of the Release is made/)).toBeVisible();
  await expect(dialog.getByText("Sleeve", { exact: true })).toBeVisible();
  await dialog.getByRole("button", { name: "Create and start Rip" }).click();
  const start = (await agent.next("command", (m) => (m.command as { type: string }).type === "start_rip"))
    .command as StartRip;
  expect(start.drive.device).toBe("/dev/sr1");
  await expect(dialog).toBeHidden();

  // One Copy of it now, in the worker's Collection, holding the Disc being
  // ripped; the Release is linked to the MusicBrainz release, and no
  // second Release has its title.
  const copies = await (await page.request.get(`/api/releases/${release.id}/copies`)).json();
  expect(copies).toHaveLength(1);
  expect(copies[0].collection_id).toBe(smoker.collection.id);
  expect(copies[0].discs[0].id).toBe(start.disc_id);
  const after = await (await page.request.get(`/api/releases/${release.id}`)).json();
  expect(after.musicbrainz_id).toBe(musicbrainzId);
  const same = await (await page.request.get(`/api/releases?q=${encodeURIComponent(title)}`)).json();
  const titled = (same.releases as { id: number; title: { original: string } }[]).filter((r) => r.title.original === title);
  expect(titled.map((r) => r.id)).toEqual([release.id]);

  agent.send({ type: "rip_ended", drive: { device: "/dev/sr1" }, disc_id: start.disc_id, outcome: { status: "cancelled" } });
  agent.reportDisc("/dev/sr1", null);
  await expect(right.getByText("Insert a disc")).toBeVisible();
  await agent.disconnect();
});

test("an unknown disc's CD-TEXT is shown, and fills in the search on Add", async ({ page }) => {
  const made = await setUp(page);
  const unknown = discId();
  await page.route(`**/api/musicbrainz/discids/${unknown}*`, (route) =>
    route.fulfill({ json: { disc_id: unknown, matched_by: "disc_id", matches: [] } }),
  );
  await page.route("**/api/musicbrainz/releases*", (route) => route.fulfill({ json: { releases: [], total: 0 } }));
  await page.route("**/api/discogs/releases*", (route) => route.fulfill({ json: { releases: [], total: 0 } }));
  // Made-up text only (#820).
  made.agent.reportDisc("/dev/sr1", {
    musicbrainz_id: unknown,
    toc,
    tracks: [1, 2, 3],
    cd_text: {
      album: { title: "Made-up Tones", performer: "Nobody In Particular" },
      tracks: [{ track: 1, title: "Tone 1" }],
    },
  });
  await page.goto("/ripping");
  const right = driveCard(page, made.right);
  await expect(right.getByRole("heading", { name: "CD-TEXT" })).toBeVisible();
  await expect(right).toContainText("Made-up Tones");
  await expect(right).toContainText("Nobody In Particular");
  await expect(right).toContainText("“Tone 1”");
  await expect(right).toContainText("it has CD-TEXT");
  await right.getByRole("link", { name: "Search for “Nobody In Particular Made-up Tones”" }).click();
  await expect(page).toHaveURL(/\/add\?q=Nobody/);
  // The search ran with it (the sources are mocked to know nothing).
  await expect(page.getByRole("heading", { name: "No match for Nobody In Particular Made-up Tones" })).toBeVisible();
  await expect(
    page.getByRole("form", { name: "Search Discurator, MusicBrainz and Discogs" }).first().getByRole("textbox"),
  ).toHaveValue("Nobody In Particular Made-up Tones");
  made.agent.reportDisc("/dev/sr1", null);
});

test("an empty Drive offers the tray button that does something", async ({ page }) => {
  const agent = await FakeAgent.register(page.request, "tray", { canRip: true });
  await agent.connect(page.request);
  const serial = `${Date.now()}${Math.floor(Math.random() * 1e6)}`;
  agent.reportDrives([{ device: "/dev/sr0", vendor: "SMOKE", model: "Tray", serial: `T${serial}` }]);
  let drives: { id: number }[] = [];
  await expect
    .poll(async () => {
      drives = await (await page.request.get(`/api/agents/${agent.id}/drives`)).json();
      return drives.length;
    })
    .toBe(1);
  const name = `Tray ${serial}`;
  const named = await page.request.patch(`/api/drives/${drives[0].id}`, { data: { name } });
  expect(named.ok()).toBe(true);

  await page.goto("/ripping");
  const card = driveCard(page, name);
  const eject = card.getByRole("button", { name: "Eject" });
  const close = card.getByRole("button", { name: "Close tray" });

  // An Agent that doesn't say (one from before #438): both.
  agent.reportTray("/dev/sr0", undefined);
  await expect(card.getByText("Insert a disc")).toBeVisible();
  await expect(eject).toBeVisible();
  await expect(close).toBeVisible();

  // Closed: Eject, which the Agent is asked to do.
  agent.reportTray("/dev/sr0", "closed");
  await expect(close).toHaveCount(0);
  await eject.click();
  await agent.next("command", (m) => (m.command as { type: string }).type === "eject");

  // Open: Close tray, and says so.
  agent.reportTray("/dev/sr0", "open");
  await expect(card.getByText("Tray open")).toBeVisible();
  await expect(eject).toHaveCount(0);
  await close.click();
  await agent.next("command", (m) => (m.command as { type: string }).type === "load");

  // The drive can't tell: both again.
  agent.reportTray("/dev/sr0", "unknown");
  await expect(card.getByText("Insert a disc")).toBeVisible();
  await expect(eject).toBeVisible();
  await expect(close).toBeVisible();
  await agent.disconnect();
});
