import { accentText, expect, listRows, pickFilter, sortBy, test } from "./support";

// Browse › Artists (#263): the Artists the worker's Collection's Releases
// credit (the scope its pages open with), with their counts there, the
// summary line, the filter on names, "Include Artists credited only on
// Tracks", and a row opening its Artist.

test("the Artist list counts in the scope, and takes in Track credits on request", async ({ page, isMobile, smoker }) => {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const lead = await post("/api/artists", { name: { original: `Lead ${stamp}`, variants: [] } });
  const guest = await post("/api/artists", { name: { original: `Guest ${stamp}`, variants: [] } });
  const release = await post("/api/releases", {
    title: { original: `Artist List ${stamp}`, variants: [] },
    artist_credit: { entries: [{ artist_id: lead.id }] },
    media: [
      {
        position: 1,
        tracks: [
          { position: 1, title: { original: "Opening", variants: [] } },
          {
            position: 2,
            title: { original: "Duet", variants: [] },
            artist_credit: { entries: [{ artist_id: guest.id }] },
          },
        ],
      },
    ],
  });
  await post("/api/copies", { release_id: release.id, collection_id: smoker.collection.id });
  const summary = await (
    await page.request.get(`/api/artists/summary?collection_id=${smoker.collection.id}`)
  ).json();

  await page.goto("/artists");
  await expect(page.getByRole("heading", { level: 1, name: "Artists" })).toBeVisible();
  // Beside the title, or above the toolbar on phones (#406). Then the link
  // to the Suggested merges (#400), whose count isn't this worker's.
  const line =
    `${summary.artists.toLocaleString("en-US")} ${summary.artists === 1 ? "Artist" : "Artists"} in ${smoker.collection.name} · ` +
      `${summary.without_musicbrainz.toLocaleString("en-US")} not linked to MusicBrainz · `;
  // Its own, not an ancestor's: the last match is the innermost.
  await expect(page.locator("span, p, div").filter({ hasText: line }).last()).toBeVisible();
  const merges = page.getByRole("link", { name: /^(\d+ Suggested merges?|Suggested merges)$/ });
  await expect(merges).toHaveCSS("color", await accentText(page));

  // The lead's row: one Release, one Copy here, not ripped; the guest,
  // credited on a Track only, isn't listed until asked for.
  await page.getByLabel("Filter Artists").fill(stamp);
  const artists = listRows(page, isMobile, "Artists");
  const leadRow = artists.filter({ hasText: `Lead ${stamp}` });
  await expect(leadRow).toContainText(`Lead ${stamp}`);
  if (isMobile) await expect(leadRow).toContainText("1 Release · 1 Copy");
  // The first cell is the row's checkbox (#700).
  else {
    const unlinked = "DG, Not linked to DiscogsMB, Not linked to MusicBrainz";
    await expect(leadRow.getByRole("cell")).toHaveText(["", `Lead ${stamp}`, "1", "—None", "1", "0%", unlinked]);
  }
  const guestRow = artists.filter({ hasText: `Guest ${stamp}` });
  await expect(guestRow).toHaveCount(0);
  await pickFilter(page, "Include Artists credited only on Tracks");
  await expect(page).toHaveURL(/[?&]tracks=true\b/);
  if (isMobile) await expect(guestRow).toContainText("0 Releases · appears on 1");
  else await expect(guestRow.getByRole("cell").nth(3)).toHaveText("1");

  // A name opens its Artist.
  await leadRow.getByRole("link").first().click();
  await expect(page).toHaveURL(new RegExp(`/artists/${lead.id}$`));
});

test("the Artist list sorts by name, sort name and Releases", async ({ page, isMobile, smoker }) => {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  // Name and sort name in opposite orders, and different Release counts.
  const one = await post("/api/artists", { name: { original: `Aster ${stamp}`, variants: [] }, sort_name: `Zinnia ${stamp}` });
  const two = await post("/api/artists", { name: { original: `Zinnia ${stamp}`, variants: [] }, sort_name: `Aster ${stamp}` });
  for (const [artist, count] of [
    [one, 2],
    [two, 1],
  ] as const) {
    for (let i = 0; i < count; i++) {
      const release = await post("/api/releases", {
        title: { original: `Sorted ${stamp} ${i}`, variants: [] },
        artist_credit: { entries: [{ artist_id: artist.id }] },
      });
      await post("/api/copies", { release_id: release.id, collection_id: smoker.collection.id });
    }
  }
  const rows = listRows(page, isMobile, "Artists");
  const pick = (header: string, option: string) => sortBy(page, isMobile, header, option);

  await page.goto(`/artists?q=${stamp}`);
  await expect(rows).toHaveCount(2);
  await pick("Name", "Name, A–Z");
  await expect(page).toHaveURL(/[?&]sort=name\b/);
  await expect(rows.first()).toContainText(`Aster ${stamp}`);
  await pick("Name", "Sort name, A–Z");
  await expect(page).toHaveURL(/[?&]sort=sort_name\b/);
  await expect(rows.first()).toContainText(`Zinnia ${stamp}`);
  await pick("Releases", "Releases, most first");
  await expect(page).toHaveURL(/[?&]sort=releases\b/);
  await expect(page).toHaveURL(/[?&]order=desc\b/);
  await expect(rows.first()).toContainText(`Aster ${stamp}`);

  // The sort is in the URL: a reload keeps it.
  await page.reload();
  await expect(rows.first()).toContainText(`Aster ${stamp}`);
});

test("the Artist list sorts by Appears on, Copies and Ripped", async ({ page, isMobile, smoker }) => {
  // #1232.
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const artist = (name: string) => post("/api/artists", { name: { original: `${name} ${stamp}`, variants: [] } });
  const [few, many] = [await artist("Few"), await artist("Many")];
  const own = async (by: { id: number }, copies: number, guest?: { id: number }) => {
    const release = await post("/api/releases", {
      title: { original: `Counted ${stamp}`, variants: [] },
      artist_credit: { entries: [{ artist_id: by.id }] },
      media: [
        {
          position: 1,
          tracks: [
            {
              position: 1,
              title: { original: "Guest", variants: [] },
              ...(guest && { artist_credit: { entries: [{ artist_id: guest.id }] } }),
            },
          ],
        },
      ],
    });
    for (let i = 0; i < copies; i++) await post("/api/copies", { release_id: release.id, collection_id: smoker.collection.id });
  };
  await own(many, 3, few);
  await own(few, 1);

  await page.goto(`/artists?q=${stamp}`);
  const rows = listRows(page, isMobile, "Artists");
  await expect(rows).toHaveCount(2);
  const sorted = async (header: string, option: string, names: string[]) => {
    await sortBy(page, isMobile, header, option);
    await expect(rows).toContainText(names.map((name) => `${name} ${stamp}`));
  };
  await sorted("Appears on", "Appears on, most first", ["Few", "Many"]);
  await expect(page).toHaveURL(/[?&]sort=appears_on\b/);
  await sorted("Appears on", "Appears on, fewest first", ["Many", "Few"]);
  await sorted("Copies", "Copies, fewest first", ["Few", "Many"]);
  await sorted("Copies", "Copies, most first", ["Many", "Few"]);
  await sortBy(page, isMobile, "Ripped", "Ripped, most first");
  await expect(page).toHaveURL(/[?&]sort=ripped\b/);
  await expect(rows).toHaveCount(2);
});

test("Artists nothing credits are listed in any scope, and deleted a few at once", async ({ page, isMobile }) => {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const post = async (path: string, data: unknown) => {
    const response = await page.request.post(path, { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const spares = [];
  for (const name of ["Spare A", "Spare B", "Spare C"]) {
    spares.push(await post("/api/artists", { name: { original: `${name} ${stamp}`, variants: [] } }));
  }
  const credited = await post("/api/artists", { name: { original: `Credited ${stamp}`, variants: [] } });
  await post("/api/releases", {
    title: { original: `Uncredited List ${stamp}`, variants: [] },
    artist_credit: { entries: [{ artist_id: credited.id }] },
  });

  // In the worker's Collection scope, which none of them is in.
  await page.goto("/artists");
  await pickFilter(page, "Only Artists nothing credits");
  await expect(page).toHaveURL(/[?&]uncredited=true\b/);
  await page.getByLabel("Filter Artists").fill(stamp);
  const row = (name: string) => listRows(page, isMobile, "Artists").filter({ hasText: `${name} ${stamp}` });
  for (const name of ["Spare A", "Spare B", "Spare C"]) await expect(row(name)).toBeVisible();
  await expect(row("Credited")).toHaveCount(0);
  if (!isMobile) await expect(row("Spare A").getByRole("cell").nth(2)).toHaveText("0");

  // Pick two, confirm the count, and they're gone; the third stays.
  await page.getByRole("checkbox", { name: `Pick Spare A ${stamp}` }).click();
  await page.getByRole("checkbox", { name: `Pick Spare B ${stamp}` }).click();
  const picks = page.getByRole("region", { name: "Picks" });
  await expect(picks).toContainText("2 picked");
  await picks.getByRole("button", { name: "Delete 2 Artists" }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog.getByRole("heading", { name: "Delete 2 Artists?" })).toBeVisible();
  // The History can bring them back (#1219).
  await expect(dialog).not.toContainText("can't be undone");
  await dialog.getByRole("button", { name: "Delete 2 Artists" }).click();
  await expect(page.getByText("Deleted 2 Artists")).toBeVisible();
  await expect(row("Spare A")).toHaveCount(0);
  await expect(row("Spare B")).toHaveCount(0);
  await expect(row("Spare C")).toBeVisible();
  expect((await page.request.get(`/api/artists/${spares[0].id}`)).status()).toBe(404);
});

test("New Artist makes an Artist by hand, and its page says where it is listed", async ({ page, isMobile }) => {
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const response = await page.request.post("/api/artists", {
    data: { name: { original: `手 ${stamp}`, variants: [{ tag: "ja-Latn", value: `Té ${stamp}` }] } },
  });
  const here = (await response.json()) as { id: number };
  await page.goto("/artists");
  await page.getByRole("button", { name: "New Artist" }).click();
  const dialog = page.getByRole("dialog", { name: "New Artist" });

  // One here goes by the same name in a Variant, whatever its case and accents.
  const name = dialog.getByRole("textbox", { name: "Name", exact: true });
  await name.fill(`te ${stamp}`);
  const notice = dialog.getByRole("status").filter({ hasText: "An Artist here has the same name" });
  await expect(notice.getByRole("link")).toHaveAttribute("href", `/artists/${here.id}`);
  await name.fill(`The Hand Made ${stamp}`);
  await expect(notice).toHaveCount(0);

  // The server takes 500 characters: the field says so.
  const sortName = dialog.getByRole("textbox", { name: "Sort name" });
  await sortName.fill("x".repeat(501));
  await dialog.getByRole("button", { name: "Add Artist" }).click();
  await expect(dialog.getByText("A sort name is at most 500 characters.")).toBeVisible();
  await sortName.fill(`Hand Made ${stamp}, The`);
  await dialog.getByRole("button", { name: "Add Artist" }).click();

  await expect(page).toHaveURL(/\/artists\/\d+$/);
  await expect(page.getByRole("heading", { level: 1, name: `The Hand Made ${stamp}` })).toBeVisible();
  const id = Number(new URL(page.url()).pathname.split("/").pop());
  const saved = await (await page.request.get(`/api/artists/${id}`)).json();
  expect(saved.sort_name).toBe(`Hand Made ${stamp}, The`);

  // Nothing credits it, so its page links to the list that has it.
  await expect(page.getByText("so it isn't in the Artists list")).toBeVisible();
  await page.getByRole("link", { name: "Artists nothing credits" }).click();
  await expect(page).toHaveURL(/[?&]uncredited=true\b/);
  await page.getByLabel("Filter Artists").fill(stamp);
  await expect(listRows(page, isMobile, "Artists").filter({ hasText: `The Hand Made ${stamp}` })).toBeVisible();
});

test.describe("in every Collection", () => {
  // The seed's Artists, whatever other tests have made.
  test.use({ scope: "all" });

  test("a count of 0 is left out of the summary line, and 100% ripped is shown whole", async ({ page, isMobile }) => {
    await page.route("**/api/artists/summary*", async (route) => {
      const response = await route.fetch();
      await route.fulfill({ response, json: { ...(await response.json()), artists: 7, without_musicbrainz: 0 } });
    });
    await page.route("**/api/artists?*", async (route) => {
      const response = await route.fetch();
      const list = await response.json();
      for (const counts of list.counts as object[]) Object.assign(counts, { copies: 3, ripped: 3 });
      await route.fulfill({ response, json: list });
    });
    await page.goto("/artists");
    await expect(page.getByText(/^7 Artists/).last()).toBeVisible();
    await expect(page.getByRole("link", { name: /suggested merges?$/i }).last()).toBeVisible();
    await expect(page.getByRole("link", { name: /not linked to MusicBrainz/ })).toHaveCount(0);

    const share = listRows(page, isMobile, "Artists").first().getByText("100%", { exact: true });
    await expect(share).toBeVisible();
    // The box around it doesn't cut it off.
    expect(
      await share.evaluate((text) => {
        const box = text.parentElement!;
        return text.getBoundingClientRect().right <= box.getBoundingClientRect().right + 0.5;
      }),
    ).toBe(true);
  });
});
