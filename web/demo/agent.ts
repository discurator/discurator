// The demo's Agent (#989): "Study PC", with its Drives and the disk its Media
// library is on, played over the Agent WebSocket (`GET /api/agent/ws`) for
// the demo's screenshots. Unlike the smoke test's FakeAgent it answers as a
// real one does: it rips a whole Disc, carries out every job the server
// plans, and is scanned. Its disk is a list of files with made-up hashes, so
// what the server records (Rips, Holdings, tags, covers) is its own work.

import { createHash } from "node:crypto";

import { type APIRequestContext, expect } from "@playwright/test";

/** The API server itself: the Agent WebSocket isn't proxied by `vite preview`. */
const server = process.env.DISCURATOR_API ?? "http://127.0.0.1:8080";

export const LIBRARY_ROOT = "/srv/music";

export const DRIVES = [
  {
    device: "/dev/sr0",
    vendor: "PLEXTOR",
    model: "DVDR   PX-716A",
    name: "Plextor",
    offset: 30,
  },
  {
    device: "/dev/sr1",
    vendor: "PIONEER",
    model: "BD-RW   BDR-209D",
    name: "Pioneer",
    offset: 667,
  },
] as const;

export type Verdict = "accurate" | "secure" | "suspect";
type Message = { type: string; [field: string]: unknown };
type Hashes = {
  size: number;
  sha256: string;
  audio_sha256?: string;
  format?: "flac";
};
type Tag = { name: string; value: string };
type File = Hashes & { tags?: Tag[]; duration_ms?: number };
type Operation = {
  op: string;
  path?: string;
  from?: string;
  to?: string;
  set?: Tag[];
  content?: { base64?: string };
};
type Track = { position: number; length_ms?: number | null };

const sha256 = (text: string) => createHash("sha256").update(text).digest("hex");
/** Eight hex digits made from `text`, as a number: a checksum. */
const checksum = (text: string) => parseInt(sha256(text).slice(0, 8), 16);
const hex8 = (n: number) => n.toString(16).toUpperCase().padStart(8, "0");
const two = (n: number) => String(n).padStart(2, "0");

export async function json<T>(request: APIRequestContext, url: string): Promise<T> {
  const response = await request.get(url);
  expect(response.ok(), `${url}: ${response.status()}`).toBe(true);
  return (await response.json()) as T;
}

export async function post<T>(request: APIRequestContext, url: string, data: unknown): Promise<T> {
  const response = await request.post(url, { data });
  expect(response.ok(), `${url}: ${await response.text()}`).toBe(true);
  return (await response.json()) as T;
}

/** The table of contents of a CD with these Tracks, and its MusicBrainz disc ID. */
export function toc(tracks: Track[]) {
  const starts: number[] = [];
  let end = 150;
  for (const track of tracks) {
    starts.push(end);
    end += Math.round(((track.length_ms ?? 0) * 75) / 1000);
  }
  const hash = createHash("sha1").update(`01${tracks.length.toString(16).toUpperCase().padStart(2, "0")}`);
  for (let i = 0; i < 100; i++) hash.update(hex8(i === 0 ? end : (starts[i - 1] ?? 0)));
  const id = hash.digest("base64").replaceAll("+", ".").replaceAll("/", "_").replaceAll("=", "-");
  return {
    id,
    starts,
    end,
    text: `1+${tracks.length}+${end}+${starts.join("+")}`,
  };
}

export class DemoAgent {
  readonly id: number;
  private readonly token: string;
  private socket?: WebSocket;
  private readonly received: Message[] = [];
  private readonly disk = new Map<string, File>();
  private written = 0;
  /** Whether it asked for a job and has no answer yet, or is at one. */
  private asked = false;
  /** Whether the server said there's more since it asked. */
  private more = false;

  private constructor(id: number, token: string) {
    this.id = id;
    this.token = token;
  }

  /** Register "Study PC" and its Media library, with its Drives named. */
  static async register(request: APIRequestContext) {
    const { agent, token } = await post<{
      agent: { id: number };
      token: string;
    }>(request, "/api/agents", {
      name: "Study PC",
      can_rip: true,
      can_host_media_libraries: true,
    });
    const it = new DemoAgent(agent.id, token);
    await it.connect(request);
    for (const [i, drive] of (await it.drives(request)).entries()) {
      const { name, offset } = DRIVES[i];
      const named = await request.patch(`/api/drives/${drive.id}`, {
        data: { name, offset_override: offset },
      });
      expect(named.ok(), await named.text()).toBe(true);
    }
    const library = await post<{ id: number }>(request, "/api/media-libraries", {
      name: "Music",
      agent_id: agent.id,
      root_path: LIBRARY_ROOT,
    });
    return { agent: it, library: library.id };
  }

  /** "Study PC" again, in another test: connected with a new token, its disk forgotten. */
  static async again(request: APIRequestContext) {
    const [{ id }] = (await json<{ id: number; name: string }[]>(request, "/api/agents")).filter(
      (agent) => agent.name === "Study PC",
    );
    const { token } = await post<{ token: string }>(request, `/api/agents/${id}/token`, {});
    const it = new DemoAgent(id, token);
    await it.connect(request);
    return it;
  }

  async drives(request: APIRequestContext) {
    return json<{ id: number; device: string }[]>(request, `/api/agents/${this.id}/drives`);
  }

  private async connect(request: APIRequestContext) {
    const socket = new WebSocket(`${server.replace(/^http/, "ws")}/api/agent/ws`, {
      headers: { Authorization: `Bearer ${this.token}` },
    } as never);
    this.socket = socket;
    socket.onmessage = (event) => this.answer(JSON.parse(String(event.data)) as Message);
    await new Promise<void>((resolve, reject) => {
      socket.onopen = () => resolve();
      socket.onerror = () => reject(new Error(`couldn't connect to ${server}`));
    });
    this.send({
      type: "hello",
      protocol_version: 1,
      agent_version: "1.9.0",
      features: ["picard_extra_tags"],
    });
    await this.next("welcome");
    this.send({
      type: "status",
      allowed_library_roots: [LIBRARY_ROOT],
      drives: DRIVES.map(({ device, vendor, model }) => ({
        device,
        vendor,
        model,
      })),
    });
    for (const { device } of DRIVES)
      this.send({
        type: "disc",
        drive: { device },
        disc: null,
        tray: "closed",
      });
    await expect.poll(async () => (await this.drives(request)).length).toBe(DRIVES.length);
  }

  async disconnect() {
    const socket = this.socket;
    if (!socket || socket.readyState === WebSocket.CLOSED) return;
    await new Promise<void>((resolve) => {
      socket.onclose = () => resolve();
      socket.close(1000);
    });
  }

  send(message: Message) {
    this.socket?.send(JSON.stringify(message));
  }

  private async next(type: string): Promise<Message> {
    let found: Message | undefined;
    await expect
      .poll(() => {
        const at = this.received.findIndex((message) => message.type === type);
        if (at >= 0) found = this.received.splice(at, 1)[0];
        return found !== undefined;
      }, `no ${type} message from the server`)
      .toBe(true);
    return found!;
  }

  private answer(message: Message) {
    if (message.type === "command") {
      this.send({
        type: "command_result",
        command: message.id,
        outcome: { status: "succeeded" },
      });
      if ((message.command as Message).type === "job_available") this.takeJob();
    } else if (message.type === "job") {
      this.work(message.job_id as number, message.operations as Operation[]);
      this.asked = false;
      this.takeJob();
    } else if (message.type === "no_job") {
      this.asked = false;
      if (this.more) this.takeJob();
    } else {
      this.received.push(message);
    }
  }

  // --- Jobs ---

  /** Ask for a job, once at a time: asking during a job ends it. */
  private takeJob() {
    this.more = this.asked;
    if (this.asked) return;
    this.asked = true;
    this.send({ type: "take_job" });
  }

  private work(job_id: number, operations: Operation[]) {
    for (const [operation, it] of operations.entries()) {
      const outcome = this.carryOut(it, job_id, operation);
      this.send({ type: "job_progress", job_id, operation, outcome });
      if (outcome.status !== "done") {
        this.send({
          type: "job_finished",
          job_id,
          outcome: { status: "failed", message: `can't ${it.op}` },
        });
        return;
      }
    }
    this.send({
      type: "job_finished",
      job_id,
      outcome: { status: "succeeded" },
    });
  }

  private carryOut(it: Operation, job_id: number, operation: number): { status: string; [field: string]: unknown } {
    const done = (file?: File) => ({
      status: "done",
      ...(file && { file: hashesOf(file) }),
    });
    switch (it.op) {
      case "mkdir":
      case "rmdir":
      case "remove":
        return done();
      case "move":
      case "trash": {
        const from = (it.from ?? it.path)!;
        const file = this.disk.get(from);
        if (!file) return { status: "refused", message: `${from} isn't there` };
        this.disk.delete(from);
        if (it.op === "move") this.disk.set(it.to!, file);
        return done(file);
      }
      case "write_tags":
      case "embed_cover": {
        const file = this.disk.get(it.path!);
        if (!file) return { status: "refused", message: `${it.path} isn't there` };
        const written = {
          ...file,
          sha256: sha256(`${it.path} ${++this.written}`),
          tags: it.set ?? file.tags,
        };
        this.disk.set(it.path!, written);
        return done(written);
      }
      case "write_sidecar": {
        const bytes = Buffer.from(it.content?.base64 ?? "", "base64");
        const file = {
          size: bytes.length,
          sha256: createHash("sha256").update(bytes).digest("hex"),
        };
        this.disk.set(it.path!, file);
        return done(file);
      }
      case "hash": {
        const file = this.disk.get(it.path!);
        return file ? done(file) : { status: "done", note: "nothing there" };
      }
      case "scan": {
        const files = [...this.disk].filter(([path]) => path.startsWith(`${it.path}/`) && !path.includes("/."));
        for (let i = 0; i < files.length; i += 100) {
          this.send({
            type: "scan_files",
            job_id,
            operation,
            files: files.slice(i, i + 100).map(([path, file]) => ({
              path: path.slice(it.path!.length + 1),
              hashes: hashesOf(file),
              tags: file.tags ?? [],
              ...(file.duration_ms && {
                audio: {
                  duration_ms: file.duration_ms,
                  sample_rate: 44100,
                  bits_per_sample: 16,
                  channels: 2,
                  lossless: true,
                },
              }),
            })),
          });
        }
        const bytes = files.reduce((sum, [, file]) => sum + file.size, 0);
        return { status: "done", scanned: { files: files.length, bytes } };
      }
      case "check_rip":
        return { status: "done", note: "no rip log to check them against" };
      default:
        return {
          status: "refused",
          message: `the demo's Agent can't ${it.op}`,
        };
    }
  }

  /** Put a FLAC file on the disk, as one that was there before Discurator. */
  addFile(path: string, duration_ms: number, tags: Tag[]) {
    this.disk.set(`${LIBRARY_ROOT}/${path}`, {
      ...flac(path, duration_ms),
      tags,
    });
  }

  // --- Ripping ---

  /** Rip a Disc with these Tracks into `library`: its Rip's id. The server finishes an Accurate or Secure one. */
  async rip(library: number, disc: number, tracks: Track[], verdict: Verdict): Promise<number> {
    const drive = DRIVES[disc % DRIVES.length];
    const folder = `${LIBRARY_ROOT}/.discurator-staging/rip-${disc}`;
    const staged = tracks.map((track) => {
      const file = `${two(track.position)}.flac`;
      const hashes = flac(`${disc} ${file}`, track.length_ms ?? 0);
      this.disk.set(`${folder}/${file}`, hashes);
      return { number: track.position, file, hashes: hashesOf(hashes) };
    });
    const extras = ["rip.cue", "rip.log"].map((file) => {
      const hashes = { size: 4000, sha256: sha256(`${disc} ${file}`) };
      this.disk.set(`${folder}/${file}`, hashes);
      return { file, hashes };
    });
    const verification = verified(disc, tracks, verdict);
    this.send({
      type: "rip",
      disc_id: disc,
      drive: { device: drive.device },
      read_offset: drive.offset,
      verification,
      log: ripLog(drive, disc, tracks) + results(verification),
      staged: { media_library_id: library, folder, tracks: staged, extras },
    });
    const { outcome } = (await this.next("rip_receipt")) as unknown as {
      outcome: { status: string; rip_id: number };
    };
    expect(outcome, `the Rip of Disc ${disc}`).toMatchObject({
      status: "recorded",
    });
    return outcome.rip_id;
  }

  /** Put a disc with these Tracks in the Drive `nth`. */
  insert(nth: number, tracks: Track[]) {
    const { id, text } = toc(tracks);
    const disc = {
      musicbrainz_id: id,
      toc: text,
      tracks: tracks.map((track) => track.position),
      isrcs: [],
    };
    this.send({ type: "disc", drive: { device: DRIVES[nth].device }, disc });
  }

  /** Say how far the Rip in the Drive `nth` is: `finished` Tracks, and `part` of a pass of the next. */
  progress(
    nth: number,
    disc: number,
    tracks: Track[],
    { finished, pass, part }: { finished: number; pass: "test" | "copy"; part: number },
  ) {
    const drive = { device: DRIVES[nth].device };
    const total = Math.round(((tracks[finished].length_ms ?? 0) * 75) / 1000);
    this.send({
      type: "rip_log",
      drive,
      disc_id: disc,
      log: ripLog(DRIVES[nth], disc, tracks, finished),
    });
    this.send({
      type: "rip_progress",
      drive,
      disc_id: disc,
      track: tracks[finished].position,
      pass,
      done: Math.round(total * part),
      total,
      tracks_done: finished,
      tracks_total: tracks.length,
      read_errors: 0,
      reread_sectors: 0,
    });
  }
}

const hashesOf = ({ size, sha256, audio_sha256, format }: File): Hashes => ({
  size,
  sha256,
  audio_sha256,
  format,
});

/** A FLAC file of about 850 kbit/s. */
const flac = (seed: string, duration_ms: number): File => ({
  size: Math.round(duration_ms * (95 + (checksum(seed) % 25))),
  sha256: sha256(`file ${seed}`),
  audio_sha256: sha256(`audio ${seed}`),
  format: "flac",
  duration_ms,
});

type Match =
  { status: "matched"; confidence: number; offset: number } | { status: "mismatched" } | { status: "absent" };
type Verified = ReturnType<typeof verified>;

/** Evidence that comes to `verdict` by the rule the server applies (`Verdict::of`). */
function verified(disc: number, tracks: Track[], verdict: Verdict) {
  const known = verdict !== "secure";
  // A Suspect Rip's bad Track: one the databases have another checksum for.
  const bad = verdict === "suspect" ? tracks[Math.floor(tracks.length / 2)].position : undefined;
  return {
    verdict,
    accuraterip: { status: known ? "found" : "not_found" },
    ctdb: { status: known ? "found" : "not_found" },
    tracks: tracks.map(({ position }) => {
      const match = (database: string): Match =>
        !known
          ? { status: "absent" }
          : position === bad
            ? { status: "mismatched" }
            : {
                status: "matched",
                confidence: 4 + (checksum(`${database} ${disc}`) % 40),
                offset: 0,
              };
      const of = (what: string) => checksum(`${what} ${disc} ${position}`);
      return {
        number: position,
        checksums: {
          accuraterip_v1: of("v1"),
          accuraterip_v2: of("v2"),
          ctdb: of("ctdb"),
        },
        clean: position !== bad,
        accuraterip: match("accuraterip"),
        ctdb: match("ctdb"),
      };
    }),
  };
}

/** The rip log so far, as the Agent writes it (`crates/agent/src/rip_log.rs`): its head, and `finished` Tracks. */
function ripLog(
  drive: { device: string; vendor: string; model: string; offset: number },
  disc: number,
  tracks: Track[],
  finished = tracks.length,
): string {
  const { id, starts, end } = toc(tracks);
  const head = [
    "Discurator rip log",
    "",
    "Agent: discurator-agent 1.9.0",
    `Drive: ${drive.vendor} ${drive.model} (${drive.device})`,
    "Engine: native",
    `Disc: ${id}`,
    `Tracks: ${tracks.length}, lead-out at sector ${end - 150}`,
    ...tracks.map(
      ({ position }, i) =>
        `  track ${two(position)}: starts at ${starts[i] - 150}, ${(starts[i + 1] ?? end) - starts[i]} sectors`,
    ),
    "",
    `Read offset: +${drive.offset}`,
    "Read speed: full",
    "",
  ];
  const done = tracks.slice(0, finished).map(({ position }) => {
    const crc = hex8(checksum(`crc ${disc} ${position}`));
    const md5 = sha256(`md5 ${disc} ${position}`).slice(0, 32);
    return `track ${two(position)}: ${two(position)}.flac, MD5 ${md5}, test CRC ${crc}, copy CRC ${crc}, 0 rereads of 0 chunks`;
  });
  return [...head, ...done, ""].join("\n");
}

/** The log's end: what the databases said, and the Verdict. */
function results({ verdict, accuraterip, ctdb, tracks }: Verified): string {
  const words = (match: Match) =>
    match.status === "matched" ? `matched, confidence ${match.confidence}, pressing offset +0` : match.status;
  const lines = tracks.map(
    (track) => `track ${two(track.number)}: AccurateRip ${words(track.accuraterip)}; CTDB ${words(track.ctdb)}`,
  );
  const said = ({ status }: { status: string }) => status.replace("_", " ");
  return [...lines, `AccurateRip: ${said(accuraterip)}; CTDB: ${said(ctdb)}`, `verdict: ${verdict}`, ""].join("\n");
}
