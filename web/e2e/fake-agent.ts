// A stand-in Agent for the smoke tests: it registers, connects over the
// Agent WebSocket (`GET /api/agent/ws`) and speaks just enough of the
// protocol (`crates/protocol`) for a test to run a job one operation at a
// time, to see the commands the server sends it, and to report Drives, the
// discs in them and their Rips.

import { type APIRequestContext, expect } from "@playwright/test";

/** The API server itself: the Agent WebSocket isn't proxied by `vite preview`. */
const server = process.env.DISCURATOR_API ?? "http://127.0.0.1:8080";

type Message = { type: string; [field: string]: unknown };

export type JobMessage = { job_id: number; operations: unknown[] };

export class FakeAgent {
  readonly id: number;
  readonly name: string;
  readonly root: string;
  private readonly token: string;
  private socket?: WebSocket;
  private readonly received: Message[] = [];
  private readonly waiters = new Set<() => void>();

  private constructor(id: number, name: string, token: string, root: string) {
    this.id = id;
    this.name = name;
    this.token = token;
    this.root = root;
  }

  /** Register an Agent that can host Media libraries (and rip, if `canRip`), under a name of its own. */
  static async register(
    request: APIRequestContext,
    prefix: string,
    { canRip = false }: { canRip?: boolean } = {},
  ): Promise<FakeAgent> {
    const suffix = `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
    const name = `${prefix}-${suffix}`;
    const response = await request.post("/api/agents", {
      data: { name, can_host_media_libraries: true, can_rip: canRip },
    });
    expect(response.ok(), await response.text()).toBe(true);
    const { agent, token } = await response.json();
    return new FakeAgent(agent.id, name, token, `/srv/smoke/${suffix}`);
  }

  /**
   * An Agent registered elsewhere (in the web app), connecting with the
   * token it was given there.
   */
  static async withToken(request: APIRequestContext, name: string, token: string): Promise<FakeAgent> {
    const response = await request.get("/api/agents");
    expect(response.ok()).toBe(true);
    const agent = ((await response.json()) as { id: number; name: string }[]).find((a) => a.name === name);
    expect(agent, `no Agent named ${name}`).toBeDefined();
    return new FakeAgent(agent!.id, name, token, `/srv/smoke/${name}`);
  }

  /**
   * Connect, say hello as `version` (not one, by default) with `features`
   * (`crates/protocol`), and report the root it allows libraries under.
   */
  async connect(
    request: APIRequestContext,
    { version = "smoke", features = [] }: { version?: string; features?: string[] } = {},
  ) {
    const url = `${server.replace(/^http/, "ws")}/api/agent/ws`;
    const socket = new WebSocket(url, { headers: { Authorization: `Bearer ${this.token}` } });
    this.socket = socket;
    socket.onmessage = (event) => {
      const message = JSON.parse(String(event.data)) as Message;
      this.received.push(message);
      if (message.type === "command") {
        this.send({ type: "command_result", command: message.id, outcome: { status: "succeeded" } });
      }
      for (const wake of this.waiters) wake();
    };
    await new Promise<void>((resolve, reject) => {
      socket.onopen = () => resolve();
      socket.onerror = () => reject(new Error(`couldn't connect to ${url}`));
    });
    this.send({ type: "hello", protocol_version: 1, agent_version: version, features });
    await this.next("welcome");
    this.send({ type: "status", allowed_library_roots: [this.root] });
    await expect
      .poll(async () => (await (await request.get(`/api/agents/${this.id}`)).json()).allowed_library_roots)
      .toEqual([this.root]);
  }

  /** Close the connection: the Agent goes offline. */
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

  /** Wait for the first message of `type` (or any of several) not waited for yet, and take it. */
  async next(type: string | string[], predicate: (m: Message) => boolean = () => true): Promise<Message> {
    const deadline = Date.now() + 10_000;
    for (;;) {
      const index = this.received.findIndex((m) => [type].flat().includes(m.type) && predicate(m));
      if (index >= 0) return this.received.splice(index, 1)[0];
      if (Date.now() > deadline) throw new Error(`no ${[type].flat().join(" or ")} message from the server`);
      await new Promise<void>((resolve) => {
        const wake = () => {
          this.waiters.delete(wake);
          resolve();
        };
        this.waiters.add(wake);
        setTimeout(wake, 250);
      });
    }
  }

  /** Report the Drives it has (`status`), each `{device, vendor, model, serial?}`. */
  reportDrives(drives: { device: string; vendor: string; model: string; serial?: string }[]) {
    this.send({ type: "status", drives });
  }

  /** Say what is in the Drive at `device`: a disc, or nothing (`null`). */
  reportDisc(
    device: string,
    disc: { musicbrainz_id: string; toc: string; tracks: number[]; cd_text?: unknown } | null,
  ) {
    this.send({ type: "disc", drive: { device }, disc: disc && { isrcs: [], ...disc } });
  }

  /** Say the Drive at `device` is empty with its tray `tray` (#438), or without saying, as an older Agent. */
  reportTray(device: string, tray: "open" | "closed" | "unknown" | undefined) {
    this.send({ type: "disc", drive: { device }, disc: null, ...(tray ? { tray } : {}) });
  }

  /** Ask for the next job, as an idle Agent does, until there is one, and take it. */
  async takeJob(): Promise<JobMessage> {
    const deadline = Date.now() + 10_000;
    for (;;) {
      this.send({ type: "take_job" });
      const answer = await this.next(["job", "no_job"]);
      if (answer.type === "job") return answer as unknown as JobMessage;
      if (Date.now() > deadline) throw new Error("the server has no job for this Agent");
      await new Promise((resolve) => setTimeout(resolve, 250));
    }
  }

  /**
   * Answer the look a folder gets before its library becomes a Mirror
   * (#1176): how much is in it, and then what, if there is anything.
   */
  async answerDryRun(files: string[] = []) {
    await this.answerListing(files.length);
    if (files.length === 0) return;
    const size = 1_000_000;
    const read = await this.takeJob();
    this.send({
      type: "scan_files",
      job_id: read.job_id,
      operation: 0,
      files: files.map((path, i) => ({ path, hashes: { size, sha256: String(i % 10).repeat(64) } })),
    });
    this.scanned(read, { files: files.length, bytes: files.length * size });
  }

  /** Answer how much is in that folder: `files` files, the same ones each time. */
  async answerListing(files: number) {
    this.scanned(await this.takeJob(), { files, bytes: files * 1_000_000, listing: "ab".repeat(32) });
  }

  private scanned(job: JobMessage, scanned: object) {
    this.send({ type: "job_progress", job_id: job.job_id, operation: 0, outcome: { status: "done", scanned } });
    this.finish(job.job_id, "succeeded");
  }

  /** Report that operation `operation` of the job is done. */
  done(jobId: number, operation: number) {
    this.send({ type: "job_progress", job_id: jobId, operation, outcome: { status: "done" } });
  }

  finish(jobId: number, outcome: "succeeded" | "cancelled") {
    this.send({ type: "job_finished", job_id: jobId, outcome: { status: outcome } });
  }

  /** Report that the job failed, and why. */
  fail(jobId: number, message: string) {
    this.send({ type: "job_finished", job_id: jobId, outcome: { status: "failed", message } });
  }

  /** Make a Media library at its root, and plan a job of `folders` mkdirs in it. */
  async planJob(request: APIRequestContext, folders: number): Promise<number> {
    const library = await request.post("/api/media-libraries", {
      data: { name: `Smoke ${this.name}`, agent_id: this.id, root_path: this.root },
    });
    expect(library.ok(), await library.text()).toBe(true);
    const { id: media_library_id } = await library.json();
    const steps = Array.from({ length: folders }, (_, i) => ({ op: "mkdir", path: `Smoke/${i + 1}` }));
    const job = await request.post("/api/jobs", { data: { media_library_id, steps } });
    expect(job.ok(), await job.text()).toBe(true);
    return (await job.json()).id;
  }
}
