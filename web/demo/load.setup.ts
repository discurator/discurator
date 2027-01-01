// What the demo's seed (`crates/server/tests/fixtures/demo/`) can't hold
// itself, added through a running server by `take.sh` before the screenshots
// (#989): the covers, a Media library on the demo's Agent, a Rip of most of
// the CDs with its Verdict and Holding, and a Scan.

import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

import { expect, test } from "@playwright/test";

import { DemoAgent, json, post, type Verdict } from "./agent";

const demo = new URL("../../crates/server/tests/fixtures/demo/", import.meta.url).pathname;

type Credit = { cover: string; musicbrainz_id: string };
type Track = {
  position: number;
  length_ms?: number | null;
  title: { original: string };
};
type Medium = { id: number; position: number; tracks: Track[] };
type Release = {
  id: number;
  musicbrainz_id: string;
  title: { original: string };
  media: Medium[];
};
type Copy = {
  id: number;
  kind: string;
  release: { id: number };
  discs: { id: number; medium_id: number }[];
};

/** The Verdicts that aren't Accurate, and the CDs nobody has ripped, by cover. */
const others: Record<string, Verdict | "not ripped"> = {
  "early-dreams": "secure",
  "like-a-secret-dream": "secure",
  "dont-break-into-our-dreams": "secure",
  "hosi-ya-kumo": "secure",
  microcosm: "secure",
  mesoplanet: "suspect",
  "syoka-no-detail": "suspect",
  "waves-fields-and-particles": "not ripped",
  broadway: "not ripped",
  "kiiroi-en-ennaino-zou": "not ripped",
};

test("load the demo", async ({ page: { request } }) => {
  test.setTimeout(240_000);
  await post(request, "/api/auth/dev-login", {
    subject: "aino",
    name: "Aino",
    is_admin: true,
  });
  const credits = JSON.parse(readFileSync(`${demo}credits.json`, "utf8")) as Credit[];
  const { releases } = await json<{ releases: Release[] }>(request, "/api/releases?limit=200");
  const named = new Map(releases.map((release) => [release.musicbrainz_id, release.id]));

  // The covers come first, so the Holdings get them as they are made.
  for (const { cover, musicbrainz_id } of credits) {
    const uploaded = await request.post(`/api/releases/${named.get(musicbrainz_id)}/images`, {
      multipart: {
        kind: "front",
        file: {
          name: cover,
          mimeType: "image/jpeg",
          buffer: readFileSync(`${demo}covers/${cover}`),
        },
      },
    });
    expect(uploaded.ok(), `${cover}: ${await uploaded.text()}`).toBe(true);
  }

  const { agent, library } = await DemoAgent.register(request);
  try {
    // The oldest first. A second Copy of a Release isn't ripped.
    for (const { cover, musicbrainz_id } of credits.toReversed()) {
      const id = named.get(musicbrainz_id)!;
      const release = await json<Release>(request, `/api/releases/${id}`);
      const copies = await json<Copy[]>(request, `/api/releases/${id}/copies`);
      const copy = copies.reduce((first, next) => (next.id < first.id ? next : first));
      const slug = cover.replace(".jpg", "");
      if (copy.kind === "digital") {
        // Bought as files: the Scan finds them.
        for (const track of release.media[0].tracks) {
          const name = `${String(track.position).padStart(2, "0")} ${track.title.original}.flac`;
          agent.addFile(`Downloads/${release.title.original}/${name}`, track.length_ms ?? 0, [
            { name: "ALBUM", value: release.title.original },
            { name: "TITLE", value: track.title.original },
            { name: "TRACKNUMBER", value: String(track.position) },
            { name: "MUSICBRAINZ_ALBUMID", value: musicbrainz_id },
          ]);
        }
        continue;
      }
      const verdict = others[slug] ?? "accurate";
      if (verdict === "not ripped") continue;
      for (const medium of release.media) {
        const disc = copy.discs.find((d) => d.medium_id === medium.id)!;
        const rip = await agent.rip(library, disc.id, medium.tracks, verdict);
        // Aino listened to the Suspect ones, and kept them.
        if (verdict === "suspect") await post(request, `/api/rips/${rip}/finish`, { outcome: "new" });
        await expect
          .poll(async () => (await json<{ staged: unknown }>(request, `/api/rips/${rip}`)).staged, `finishing ${slug}`)
          .toBeNull();
      }
    }
    await idle();

    // The Digital Copies' files: one found and confirmed, one waiting for a review.
    await post(request, `/api/media-libraries/${library}/scans`, {
      look_up: false,
    });
    type Album = { id: number; folder: string; state: string };
    const waiting = () =>
      json<{ found_albums: Album[] }>(request, `/api/media-libraries/${library}/found-albums?state=pending&limit=10`);
    await expect
      .poll(async () => (await waiting()).found_albums.length, {
        timeout: 30_000,
      })
      .toBe(2);
    await idle();
    const found = (await waiting()).found_albums.find((album) => album.folder.endsWith("Dispersal"))!;
    await post(request, `/api/media-libraries/${library}/found-albums/confirm`, { ids: [found.id] });
    await expect.poll(async () => (await waiting()).found_albums.length).toBe(1);
    await idle();
  } finally {
    await agent.disconnect();
  }

  // All of it happened just now: give the Rips and Holdings the days their Copies were added.
  const database = process.env.DEMO_DATABASE_URL;
  expect(database, "DEMO_DATABASE_URL names the server's database").toBeTruthy();
  execFileSync("psql", [database!, "-q", "-v", "ON_ERROR_STOP=1", "-f", `${demo}dates.sql`]);

  /** Until the Agent has done every job. */
  async function idle() {
    type Jobs = {
      jobs: { id: number; state: string; error?: string | null }[];
    };
    await expect
      .poll(async () => {
        const { jobs } = await json<Jobs>(request, "/api/jobs?limit=200");
        expect(jobs.filter((job) => job.state === "failed")).toEqual([]);
        return jobs.filter((job) => job.state === "queued" || job.state === "running").length;
      })
      .toBe(0);
  }
});
