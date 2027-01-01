// Reconnecting the live event stream (src/live/live-updates.tsx): resuming
// with `Last-Event-ID`, a `resync`, and backing off from a stream that keeps
// closing. Each test makes the app's first connection a canned one that ends
// straight away, so the app reconnects without the server going down.
//
// The in-page code is passed as strings: e2e/ is type-checked without the DOM.

import type { Page, Route } from "@playwright/test";

import { expect, listRows, test } from "./support";

const sse = { status: 200, contentType: "text/event-stream" };

/** A real id from the server's stream: the id-only event a connection opens with. */
async function currentId(page: Page): Promise<string> {
  return page.evaluate(`(async () => {
    const controller = new AbortController();
    const response = await fetch("/api/events", { signal: controller.signal });
    const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
    let text = "";
    while (!text.includes("\\n\\n")) text += (await reader.read()).value;
    controller.abort();
    return /^id:\\s*(.+)$/m.exec(text)[1];
  })()`);
}

/**
 * Answer the app's first connection with `body`, and let the rest through to
 * the server. Returns the `Last-Event-ID` each connection sent.
 */
async function firstStream(page: Page, body: string): Promise<(string | undefined)[]> {
  const sent: (string | undefined)[] = [];
  await page.route("**/api/events", async (route: Route) => {
    sent.push(route.request().headers()["last-event-id"]);
    if (sent.length === 1) await route.fulfill({ ...sse, body });
    else await route.continue();
  });
  return sent;
}

// Pings reach only their own User's pages: the worker's, here (support.ts).
test("reconnecting resumes from the last event", async ({ page }, testInfo) => {
  // A page on the app's origin, without the app, to read the stream from.
  await page.goto("/healthz");
  const id = await currentId(page);
  const missed = `missed ${testInfo.project.name} ${Date.now()}`;
  const ping = await page.request.post("/api/events/dev-ping", { data: { message: missed } });
  expect(ping.ok()).toBe(true);

  // The app saw `id` and nothing after it, then lost the stream.
  const sent = await firstStream(page, `id: ${id}\n\n`);
  await page.goto("/browse");

  await expect(page.getByText(`Test event: ${missed}`)).toBeVisible();
  // The first connection resumes from `GET /api/me`'s position.
  expect(sent[0]).toMatch(/^[0-9a-f]+-\d+$/);
  expect(sent[1]).toBe(id);
});

test("an event published before the stream opens still arrives", async ({ page }) => {
  // The page fetches what it shows while its first connection is being
  // made: here, made to take a while.
  let held = () => {};
  const connecting = new Promise<void>((resolve) => (held = resolve));
  await page.route("**/api/events", async (route: Route) => {
    await connecting;
    await route.continue();
  });
  await page.goto("/browse");
  await expect(page.getByRole("heading", { level: 1, name: "Copies" })).toBeVisible();
  await expect(page.locator("[data-live=open]")).toHaveCount(0);

  const message = `before the stream ${Date.now()}`;
  expect((await page.request.post("/api/events/dev-ping", { data: { message } })).ok()).toBe(true);
  held();
  await expect(page.getByText(`Test event: ${message}`)).toBeVisible();
  await expect(page.locator("[data-live=open]")).toBeVisible();
});

test("a resync refetches", async ({ page }) => {
  // An id from another server process: resuming from it gets a resync.
  const sent = await firstStream(page, "id: elsewhere-1\n\n");
  // The shell always shows the Collections; a resync fetches them again.
  const refetch = page.waitForRequest(
    (request) => sent.length >= 2 && new URL(request.url()).pathname === "/api/collections",
    { timeout: 10_000 },
  );
  await page.goto("/browse");

  await refetch;
  await expect(page.locator("[data-live=open]")).toBeVisible();
  expect(sent[1]).toBe("elsewhere-1");
});

test("a stream that keeps closing backs off to the cap", async ({ page }) => {
  // Each attempt opens (an id-only event) and ends straight away. The eighth
  // brings an event, which shows the connection works, so the backoff starts
  // again from 1 s.
  const gaps = [1, 2, 4, 8, 16, 30, 30, 1];
  const working = 8;

  await page.clock.install();
  // When each attempt was made, and when its reply had all arrived, by the
  // page's clock. That clock keeps moving while a reply is on its way, by
  // real time and by the loop below, and the canned reply takes as long as
  // the test runner does to send it (#215). So the wait is measured from the
  // end of one attempt to the start of the next: the backoff, and nothing
  // of how fast the runner is.
  await page.addInitScript({
    content: `
      window.__attempts = [];
      window.__ended = [];
      const fetch = window.fetch;
      window.fetch = async (input, init) => {
        const url = new URL(input instanceof Request ? input.url : String(input), location.href);
        if (url.pathname !== "/api/events") return fetch(input, init);
        window.__attempts.push(Date.now());
        const response = await fetch(input, init);
        const ended = new TransformStream({ flush: () => void window.__ended.push(Date.now()) });
        return new Response(response.body.pipeThrough(ended), response);
      };
    `,
  });
  let served = 0;
  await page.route("**/api/events", (route) => {
    served += 1;
    const event = served === working ? 'data: {"type":"ping","message":"working"}\n' : "";
    return route.fulfill({ ...sse, body: `id: canned-${served}\n${event}\n` });
  });
  await page.goto("/browse");
  await expect(page.getByRole("status").filter({ hasText: "Live updates paused" })).toBeVisible();

  const attempts = async () => page.evaluate<number[]>("window.__attempts");
  // Small steps, so each wait ends close to when it should.
  while ((await attempts()).length <= gaps.length) await page.clock.runFor(250);

  const at = await attempts();
  const ended = await page.evaluate<number[]>("window.__ended");
  for (const [i, seconds] of gaps.entries()) {
    const gap = at[i + 1] - ended[i];
    // ±20 % jitter, plus a step of the clock and the page's own work between
    // the reply ending and the wait starting (well under 50 ms when measured
    // under load).
    expect(gap, `wait before attempt ${i + 2}`).toBeGreaterThanOrEqual(seconds * 800 - 50);
    expect(gap, `wait before attempt ${i + 2}`).toBeLessThanOrEqual(seconds * 1200 + 500);
  }
});

test("a slow list keeps up while events come faster than it answers", async ({ page, isMobile }) => {
  // Every Artist event makes the Artist list stale. Here its requests take
  // longer than the gap between events, which a stream of other Users'
  // edits or an import can bring. Cancelling the list's fetch on each event
  // would keep it from ever landing, and the list from changing (#410).
  const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const artist = async (name: string, id?: number) => {
    const data = { name: { original: `${name} ${stamp}`, variants: [] } };
    const response = id ? await page.request.put(`/api/artists/${id}`, { data }) : await page.request.post("/api/artists", { data });
    expect(response.ok(), await response.text()).toBe(true);
    return (await response.json()) as { id: number };
  };
  const listed = await artist("Slow list");
  const noise = await artist("Noise");

  await page.goto(`/artists?uncredited=true&q=${stamp}`);
  // The only one of its stamp that isn't noise, whatever it's called.
  const row = listRows(page, isMobile, "Artists").filter({ hasNotText: "Noise" });
  await expect(row).toContainText(`Slow list ${stamp}`);

  await page.route(
    (url) => url.pathname === "/api/artists",
    async (route) => {
      await new Promise((resolve) => setTimeout(resolve, 800));
      // The page may have given up on it meanwhile.
      await route.continue().catch(() => {});
    },
  );
  await artist("Renamed", listed.id);
  let events = true;
  const editing = (async () => {
    for (let i = 0; events; i++) {
      await artist(`Noise ${i}`, noise.id);
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
  })();
  try {
    await expect(row).toContainText(`Renamed ${stamp}`, { timeout: 10_000 });
  } finally {
    events = false;
    await editing;
  }
});
