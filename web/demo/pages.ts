// What the scripts that take screenshots of the demo share: its Administrator,
// the theme, finding a Release and starting a Rip.

import { type APIRequestContext, expect, type Page } from "@playwright/test";

import { type DemoAgent, json, post } from "./agent";

type Track = { position: number; length_ms?: number | null };
export type Release = {
  id: number;
  title: { original: string };
  media: { tracks: Track[] }[];
};
export type Copy = { id: number; discs: { id: number }[] };

/** Sign in as the household's Administrator. */
export async function signIn(request: APIRequestContext) {
  await post(request, "/api/auth/dev-login", { subject: "aino", name: "Aino", is_admin: true });
}

/** The theme is the User's, kept on the server (#1156). */
export async function prefer(page: Page, theme: "dark" | "light") {
  await page.emulateMedia({ colorScheme: theme });
  const saved = await page.request.patch("/api/me/preferences", {
    data: { theme, time_zone: "Europe/London" },
  });
  expect(saved.ok(), await saved.text()).toBe(true);
}

/** The Release titled `title`, with its Tracks. */
export async function release(request: APIRequestContext, title: string): Promise<Release> {
  const query = new URLSearchParams({ q: title, limit: "5" });
  const { releases } = await json<{ releases: Release[] }>(request, `/api/releases?${query}`);
  const found = releases.find((r) => r.title.original === title);
  expect(found, title).toBeDefined();
  return json<Release>(request, `/api/releases/${found!.id}`);
}

/** Put the CD titled `title` in the Agent's Drive `nth`, and rip it as far as `at`. */
export async function startRip(
  request: APIRequestContext,
  agent: DemoAgent,
  nth: number,
  title: string,
  at: { finished: number; pass: "test" | "copy"; part: number },
) {
  type Session = { id: number; state: string };
  const [{ id: library }] = await json<{ id: number }[]>(request, "/api/media-libraries");
  const { id, media } = await release(request, title);
  const [copy] = await json<Copy[]>(request, `/api/releases/${id}/copies`);
  const inserted = async () =>
    (await json<Session[]>(request, "/api/rip-sessions")).filter((session) => session.state === "inserted");
  agent.insert(nth, media[0].tracks);
  await expect.poll(async () => (await inserted()).length, `${title} in the Drive`).toBe(1);
  const [session] = await inserted();
  await post(request, `/api/rip-sessions/${session.id}/start`, {
    disc_id: copy.discs[0].id,
    media_library_id: library,
  });
  agent.progress(nth, copy.discs[0].id, media[0].tracks, at);
}
