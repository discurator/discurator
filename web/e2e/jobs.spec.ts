// Jobs (`/jobs`): a running job's row, log and results follow it live,
// without fetching its plan, Stop Job stops it, and Retry carries on from
// where it stopped; a job for an offline Agent waits for it and is
// stopped at once. A fake Agent (`fake-agent.ts`) runs the jobs, one
// operation at a time, so each step is the test's to take.

import type { Locator, Page } from "@playwright/test";

import { FakeAgent } from "./fake-agent";
import { expect, listRows, pickFilter, sortBy, test, waitFor } from "./support";

/**
 * The job's row, by what's only its own: the library of its Agent's. In the
 * table on desktops, the list on phones.
 */
function row(page: Page, isMobile: boolean, agent: FakeAgent): Locator {
  return listRows(page, isMobile, "Jobs").filter({ hasText: agent.name });
}

/** Opens the job's log Sheet: its row's Log on desktops, the row itself on phones. */
async function openLog(page: Page, isMobile: boolean, agent: FakeAgent) {
  await row(page, isMobile, agent)
    .getByRole("button", { name: isMobile ? /File operations/ : "Log" })
    .click();
}

/** Shows the jobs in one of the quick filter's states. */
async function show(page: Page, state: string) {
  await page.getByRole("radiogroup", { name: "Jobs to show" }).getByRole("radio", { name: state }).click();
}

test("a running job updates live, and Stop Job stops it", async ({ page, isMobile }) => {
  const agent = await FakeAgent.register(page.request, "jobs-live");
  await agent.connect(page.request);
  const id = await agent.planJob(page.request, 12);

  // Nothing fetches the plan (`GET /api/jobs/{id}`): it doesn't change.
  const plans: string[] = [];
  const followed: string[] = [];
  page.on("request", (request) => {
    const { pathname, search } = new URL(request.url());
    if (pathname === `/api/jobs/${id}`) plans.push(pathname);
    if (pathname === `/api/jobs/${id}/results`) followed.push(search);
  });

  // The page is open before the job is queued: it appears live.
  await page.goto("/jobs");
  await expect(page.getByRole("heading", { level: 1, name: "Jobs" })).toBeVisible();
  const execute = await page.request.post(`/api/jobs/${id}/execute`);
  expect(execute.ok()).toBe(true);
  const { total } = await execute.json();
  await expect(row(page, isMobile, agent)).toContainText("Queued");

  await agent.next("command", (m) => (m.command as { type: string }).type === "job_available");
  const job = await agent.takeJob();
  expect(job.job_id).toBe(id);
  await expect(row(page, isMobile, agent)).toContainText("Running");
  await expect(row(page, isMobile, agent)).toContainText(`0 of ${total}`);

  // Progress, one operation at a time.
  for (let operation = 0; operation < 5; operation++) agent.done(id, operation);
  await expect(row(page, isMobile, agent)).toContainText(`5 of ${total}`);

  // The log Sheet follows the job too.
  await openLog(page, isMobile, agent);
  const sheet = page.getByRole("dialog");
  await expect(sheet.getByRole("heading", { name: /File operations/ })).toBeVisible();
  await expect(sheet.getByRole("group", { name: "Job log" })).toContainText("handed to the Agent");
  agent.send({
    type: "job_progress",
    job_id: id,
    operation: 5,
    outcome: { status: "done", note: "it was there already" },
  });
  agent.send({
    type: "job_progress",
    job_id: id,
    operation: 6,
    outcome: { status: "refused", message: "Smoke/7 is a file" },
  });
  await expect(sheet.getByRole("group", { name: "Job log" })).toContainText("operation 6 wasn't done: Smoke/7 is a file");
  await expect(sheet.getByText("Error: ")).toHaveCount(1);
  await expect(sheet).toContainText(`6 of ${total}`);
  // Its results too: the note and the refusal, fetched after the last one.
  await expect(sheet.getByRole("heading", { name: "1 done with a note · 1 not done" })).toBeVisible();
  await expect(sheet.getByText("operation 5 it was there already")).toBeVisible();
  await expect(sheet.getByText("operation 6 Refused: Smoke/7 is a file")).toBeVisible();
  expect(followed.some((search) => /after=\d+/.test(search))).toBe(true);

  // Stop Job asks first, and Cancel leaves it running.
  const ask = page.getByRole("alertdialog", { name: "Stop this Job?" });
  await sheet.getByRole("button", { name: "Stop Job" }).click();
  await expect(ask).toContainText("What it has done to the files stays done");
  await ask.getByRole("button", { name: "Cancel" }).click();
  await expect(sheet.getByText("Running", { exact: true }).first()).toBeVisible();
  // The Agent is asked to stop, and the job is stopping until it has.
  await sheet.getByRole("button", { name: "Stop Job" }).click();
  await ask.getByRole("button", { name: "Stop Job" }).click();
  const cancel = await agent.next("command", (m) => (m.command as { type: string }).type === "cancel_job");
  expect((cancel.command as { job_id: number }).job_id).toBe(id);
  await expect(sheet.getByText("Stopping", { exact: true }).first()).toBeVisible();
  agent.finish(id, "cancelled");
  await expect(sheet.getByText(`Stopped by User after 6 of ${total} operations`, { exact: true })).toBeVisible();
  await expect(sheet.getByRole("group", { name: "Job log" })).toContainText(`stopped by User after 6 of ${total} operations`);

  // Retry carries on from the operation that wasn't done, in a job of its
  // own, whose Sheet opens and links back to it.
  await sheet.getByRole("button", { name: "Retry from operation 6" }).click();
  await agent.next("command", (m) => (m.command as { type: string }).type === "job_available");
  const retry = await agent.takeJob();
  expect(retry.job_id).not.toBe(id);
  expect(retry.operations).toHaveLength(total - 6);
  expect(retry.operations[0]).toMatchObject({ op: "mkdir", path: expect.stringMatching(/\/Smoke\/7$/) });
  await expect(sheet).toContainText(`Retries Job ${id}`);
  for (let operation = 0; operation < total - 6; operation++) agent.done(retry.job_id, operation);
  agent.finish(retry.job_id, "succeeded");
  await expect(sheet.getByText(`Done: ${total - 6} of ${total - 6} operations`)).toBeVisible();
  // Back to the job it retried, which can't be retried again.
  await sheet.getByRole("button", { name: `Job ${id}`, exact: true }).click();
  await expect(sheet).toContainText(`Retried as Job ${retry.job_id}`);
  await expect(sheet.getByRole("button", { name: /^Retry/ })).toHaveCount(0);

  // A finished job leaves Active, and is under Finished.
  await page.keyboard.press("Escape");
  await expect(row(page, isMobile, agent)).toHaveCount(0);
  await show(page, "Finished");
  await expect(row(page, isMobile, agent).filter({ hasText: "Stopped by User" })).toHaveCount(1);
  expect(plans).toEqual([]);

  await agent.disconnect();
});

test("a job that went on past what it couldn't do says so, and is retried from there", async ({ page, isMobile }) => {
  const agent = await FakeAgent.register(page.request, "jobs-went-on");
  await agent.connect(page.request);
  const id = await agent.planJob(page.request, 3);
  const execute = await page.request.post(`/api/jobs/${id}/execute`);
  expect(execute.ok()).toBe(true);
  const { total } = await execute.json();
  await agent.next("command", (m) => (m.command as { type: string }).type === "job_available");
  expect((await agent.takeJob()).job_id).toBe(id);

  // As a verify does at a file the disk can't read: it goes on to the last
  // one, and fails at its end (#1475). So as many are done as aren't the
  // first of them.
  const message = "1 of the files couldn't be checked: couldn't read Smoke/2: Input/output error";
  for (let operation = 0; operation < total; operation++) {
    if (operation !== 1) agent.done(id, operation);
    else agent.send({ type: "job_progress", job_id: id, operation, outcome: { status: "failed", message } });
  }
  agent.fail(id, message);

  await page.goto("/jobs");
  await show(page, "Failed");
  await openLog(page, isMobile, agent);
  const sheet = page.getByRole("dialog");
  await expect(sheet.getByText(`The Job did ${total - 1} of ${total} operations`)).toBeVisible();
  await expect(sheet).toContainText("It went on past what it couldn't do");
  await expect(sheet.getByRole("button", { name: "Retry from operation 1", exact: true })).toBeVisible();
  await agent.disconnect();
});

test("a job queued while the list is first fetched still appears", async ({ page, isMobile }) => {
  const agent = await FakeAgent.register(page.request, "jobs-first-fetch");
  await agent.connect(page.request);
  const id = await agent.planJob(page.request, 3);

  // The list's first answer is read before the job is queued, and arrives
  // after its `job_changed` has been applied (#286). The page applies job
  // events in batches, and a job it hasn't seen makes every job list stale:
  // the Failed tab's count is fetched again in the same batch that marks the
  // list (or once more, after a fetch under way), so its refetch is when the
  // answer may go. Not the Active tab's count: its first answer, sent before
  // the job was queued, may be read after, and already have the job, so the
  // event changes nothing there and it isn't fetched again (#545). A queued
  // job is never in Failed's.
  let read = () => {};
  const listRead = new Promise<void>((resolve) => (read = resolve));
  let applied = () => {};
  const isApplied = new Promise<void>((resolve) => (applied = resolve));
  const active = /\/api\/jobs\?limit=50&state=queued&state=running$/;
  const failedCount = /\/api\/jobs\?limit=1&state=failed$/;
  // Only the first fetch is held (`times`), and the route stays until its
  // handler has answered: removing a page's last route while a request is
  // held sends the request on at once, and the handler's own answer then
  // fails, "Route is already handled" (#343).
  await page.route(
    active,
    async (route) => {
      const response = await route.fetch();
      read();
      await isApplied;
      await route.fulfill({ response });
    },
    { times: 1 },
  );
  await page.goto("/jobs");
  await waitFor("the Active list's first fetch, held", listRead);
  const counted = page.waitForRequest(failedCount);
  expect((await page.request.post(`/api/jobs/${id}/execute`)).ok()).toBe(true);
  await waitFor("the Failed count's refetch, once the job's event is applied", counted);
  applied();

  await expect(row(page, isMobile, agent)).toContainText("Queued");
  await agent.disconnect();
});

test("a job queued between two lists' fetches still appears in both", async ({ page, isMobile }) => {
  const agent = await FakeAgent.register(page.request, "jobs-two-lists");
  await agent.connect(page.request);
  const id = await agent.planJob(page.request, 3);

  // The Active list is read before the job is queued, the queued count
  // after, and the `job_changed` comes after both: the count having the job
  // doesn't mean the list's answer was right without it (#313).
  let queued = () => {};
  const isQueued = new Promise<void>((resolve) => (queued = resolve));
  let counted = () => {};
  const isCounted = new Promise<void>((resolve) => (counted = resolve));
  const count = /\/api\/jobs\?state=queued&limit=1$/;
  await page.route(count, async (route) => {
    await isQueued;
    await route.continue();
  });
  await page.route("**/api/events", async (route) => {
    await isCounted;
    await route.continue();
  });
  await page.goto("/jobs");
  await page.waitForResponse((r) => /\/api\/jobs\?limit=50&state=queued&state=running$/.test(r.url()));
  expect((await page.request.post(`/api/jobs/${id}/execute`)).ok()).toBe(true);
  const countAnswered = page.waitForResponse((r) => count.test(r.url()));
  queued();
  await countAnswered;
  counted();

  await expect(row(page, isMobile, agent)).toContainText("Queued");
  await page.unroute(count);
  await page.unroute("**/api/events");
  await agent.disconnect();
});

test("a job for an offline Agent waits, and is stopped at once", async ({ page, isMobile }) => {
  const agent = await FakeAgent.register(page.request, "jobs-offline");
  await agent.connect(page.request);
  const id = await agent.planJob(page.request, 3);
  await agent.disconnect();
  expect((await page.request.post(`/api/jobs/${id}/execute`)).ok()).toBe(true);

  await page.goto("/jobs");
  await expect(row(page, isMobile, agent)).toContainText("Waiting for Agent");

  // In its row's More menu on desktops, in its Sheet on phones.
  const ask = page.getByRole("alertdialog", { name: "Stop this Job?" });
  if (isMobile) {
    await openLog(page, isMobile, agent);
    const sheet = page.getByRole("dialog");
    await sheet.getByRole("button", { name: "Stop Job" }).click();
    await expect(ask).toContainText("no file changes");
    await ask.getByRole("button", { name: "Stop Job" }).click();
    await expect(sheet.getByText("Stopped by User", { exact: true })).toBeVisible();
    await page.keyboard.press("Escape");
  } else {
    await row(page, isMobile, agent).getByRole("button", { name: "More actions" }).click();
    await page.getByRole("menuitem", { name: "Stop Job" }).click();
    await expect(ask).toContainText("no file changes");
    await ask.getByRole("button", { name: "Stop Job" }).click();
  }
  await expect(row(page, isMobile, agent)).toHaveCount(0);
  await show(page, "Finished");
  await expect(row(page, isMobile, agent)).toContainText("Stopped by User");
});

test("an Administrator hears of automatic jobs that failed until they open them, and Jobs filters to them", async ({ page, isMobile }) => {
  // The failures are mocked: a real one takes a folder the Agent can't
  // write (#1096, #1097). The job's Agent is real, so its row names it.
  const agent = await FakeAgent.register(page.request, "failures");
  const id = 9_300_000 + Math.floor(Math.random() * 1e5);
  const failure = {
    id,
    kind: "holding_retag",
    state: "failed",
    agent_id: agent.id,
    media_library_id: null,
    created_by: null,
    scheduled: false,
    cancel_requested: false,
    corrupted: false,
    done: 0,
    total: 2,
    error: "operation 0 (write_tags): couldn't copy 01 Dawn.flac to rewrite it: Permission denied (os error 13)",
    created_at: new Date().toISOString(),
    started_at: new Date().toISOString(),
    finished_at: new Date().toISOString(),
  };
  const asked: URL[] = [];
  await page.route("**/api/jobs?**", (route) => {
    const url = new URL(route.request().url());
    const params = url.searchParams;
    if (params.get("started_by") !== "server" || params.get("superseded") !== "false") return route.fallback();
    asked.push(url);
    const failed = params.getAll("state").join() === "failed";
    return route.fulfill({ json: failed ? { jobs: [failure], total: 3 } : { jobs: [], total: 0 } });
  });

  await page.goto("/jobs");
  // A drawer on phones, opened from its own button.
  if (isMobile) await page.getByRole("button", { name: /waiting for you/ }).click();
  else await page.getByRole("region", { name: "Status bar" }).getByRole("button", { name: /^Show \d/ }).click();
  const tasks = isMobile ? page.getByRole("dialog") : page.getByRole("region", { name: "Status bar" });
  const task = tasks.getByText("3 automatic Jobs failed");
  await expect(task).toBeVisible();
  await expect(tasks).toContainText("Latest: Rewrite tags");
  await task.locator("xpath=../..").getByRole("button", { name: "Open" }).click();
  // The phone's drawer stays open over the page until it is closed.
  if (isMobile) {
    await page.keyboard.press("Escape");
    await expect(tasks).toHaveCount(0);
  }

  // Open shows the failures that still matter, with the filters that say so.
  await expect(page).toHaveURL(/tab=failed/);
  await expect(page).toHaveURL(/started_by=.*server/);
  await expect(page).toHaveURL(/superseded=false/);
  await expect(page.getByRole("button", { name: "Remove Started by: Discurator" })).toBeVisible();
  await expect(page.getByRole("button", { name: "Remove Follow-up: None yet" })).toBeVisible();
  await expect(listRows(page, isMobile, "Jobs").filter({ hasText: agent.name })).toContainText("Rewrite tags");
  expect(asked.some((url) => url.searchParams.get("limit") !== "1")).toBe(true);

  // Opened: told, in this browser. It stays away until a later one fails.
  await expect.poll(() => page.evaluate(() => localStorage.getItem("discurator.automatic-failures-seen"))).toBe(
    String(id),
  );
  if (isMobile) return;
  const answered = page.waitForResponse((response) => response.url().includes("started_by=server"));
  await page.reload();
  await waitFor("the failures' count", answered);
  await page.getByRole("region", { name: "Status bar" }).getByRole("button", { name: /^Show \d/ }).click();
  await expect(page.getByRole("region", { name: "Status bar" }).getByText("3 automatic Jobs failed")).toHaveCount(0);
});

test("an Imported Rip check has its name, and the Type filter offers it", async ({ page, isMobile }) => {
  // Mocked, as above: a real one takes a confirmed Found album (#1116).
  const agent = await FakeAgent.register(page.request, "rip-check");
  const check = {
    id: 9_400_000 + Math.floor(Math.random() * 1e5),
    kind: "holding_rip_check",
    state: "failed",
    agent_id: agent.id,
    media_library_id: null,
    created_by: null,
    scheduled: false,
    cancel_requested: false,
    corrupted: false,
    done: 0,
    total: 1,
    error: "operation 0 (check_rip): Permission denied (os error 13)",
    created_at: new Date().toISOString(),
    started_at: new Date().toISOString(),
    finished_at: new Date().toISOString(),
  };
  const kinds: string[][] = [];
  await page.route("**/api/jobs?**", (route) => {
    const params = new URL(route.request().url()).searchParams;
    if (params.getAll("state").join() !== "failed" || params.get("limit") === "1") return route.fallback();
    kinds.push(params.getAll("kind"));
    return route.fulfill({ json: { jobs: [check], total: 1 } });
  });

  await page.goto("/jobs?tab=failed");
  await expect(listRows(page, isMobile, "Jobs").filter({ hasText: agent.name })).toContainText("Check imported Rips");
  await pickFilter(page, "Check imported Rips");
  await expect(page).toHaveURL(/kind=.*holding_rip_check/);
  await expect.poll(() => kinds.some((asked) => asked.includes("holding_rip_check"))).toBe(true);
});

test("Jobs are found by their Media library, filtered by who started them, and sorted by time", async ({ page, isMobile }) => {
  const agent = await FakeAgent.register(page.request, "found");
  await agent.connect(page.request);
  const first = await agent.planJob(page.request, 1);
  const { media_library_id } = (await (await page.request.get(`/api/jobs/${first}`)).json()) as { media_library_id: number };
  const planned = await page.request.post("/api/jobs", { data: { media_library_id, steps: [{ op: "mkdir", path: "Smoke/2" }] } });
  const second = ((await planned.json()) as { id: number }).id;
  for (const id of [first, second]) {
    expect((await page.request.post(`/api/jobs/${id}/execute`)).ok()).toBe(true);
  }
  await agent.disconnect();
  const other = await FakeAgent.register(page.request, "not-found");
  await other.connect(page.request);
  expect((await page.request.post(`/api/jobs/${await other.planJob(page.request, 1)}/execute`)).ok()).toBe(true);
  await other.disconnect();
  const library = `Smoke ${agent.name}`;

  const rows = listRows(page, isMobile, "Jobs");
  await page.goto("/jobs");
  const field = page.getByRole("searchbox", { name: "Filter Jobs" });
  await expect(field).toHaveAttribute("placeholder", "Filter folders, titles, Media libraries…");
  await field.fill(library);
  await expect(rows).toHaveCount(2);
  await expect(rows.first()).toContainText(library);

  // A User started both.
  await pickFilter(page, "Discurator");
  await expect(page.getByText("No Jobs match")).toBeVisible();
  await pickFilter(page, "A User");
  await expect(rows).toHaveCount(2);

  // The newest first, then the oldest.
  const order = async () => {
    const asked = page.waitForResponse((response) => /\/api\/jobs\?.*order=asc.*limit=50/.test(response.url()));
    await sortBy(page, isMobile, "Started", "Oldest first");
    return ((await (await waitFor("the oldest first", asked)).json()) as { jobs: { id: number }[] }).jobs.map((job) => job.id);
  };
  expect(await order()).toEqual([first, second]);
  await expect(page).toHaveURL(/order=asc/);

  // Reset clears the text too, and leaves the order.
  // On phones the sort button's tooltip is over it until it's dismissed.
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Reset filters" }).first().click();
  await expect(field).toHaveValue("");
  await expect(page).not.toHaveURL(/started_by|q=/);
  await expect(page).toHaveURL(/order=asc/);

  // A link from before there were three choices.
  await page.goto("/jobs?automatic=false");
  await expect(page.getByRole("button", { name: "Remove Started by: A User, A schedule" })).toBeVisible();
});

for (const [name, path, starters] of [
  ["Bulk jobs", "/jobs/bulk", ["A User", "A schedule", "Discurator"]],
  ["Transfers", "/jobs/transfers", ["A User", "Discurator"]],
] as const) {
  test(`${name} have Jobs' filter field, Filters and order`, async ({ page, isMobile }) => {
    const agent = await FakeAgent.register(page.request, "work");
    await agent.connect(page.request);
    await agent.planJob(page.request, 1);
    await agent.disconnect();
    const library = (
      (await (await page.request.get("/api/media-libraries")).json()) as { id: number; name: string; agent_id: number }[]
    ).find((one) => one.agent_id === agent.id)!;

    await page.goto(path);
    const field = page.getByRole("searchbox", { name: `Filter ${name}` });
    await expect(field).toHaveAttribute("placeholder", "Filter folders, titles, Media libraries…");
    await field.fill("Night Ferry");
    await expect(page).toHaveURL(/q=Night/);
    await pickFilter(page, library.name, "Media library");
    await pickFilter(page, agent.name, "Agent");

    await page.getByRole("button", { name: /^Filters/ }).click();
    const startedBy = page.getByRole("dialog").getByRole("group", { name: "Started by" });
    await expect(startedBy.getByRole("checkbox")).toHaveCount(starters.length);
    for (const by of starters) await expect(startedBy.getByRole("checkbox", { name: by })).toBeVisible();
    await startedBy.getByRole("checkbox", { name: "Discurator" }).click();
    await page.keyboard.press("Escape");

    // The server gets them all, and the order.
    const api = path === "/jobs/bulk" ? "/api/bulk-jobs" : "/api/transfers";
    const asked = page.waitForRequest((request) => {
      const url = new URL(request.url());
      return url.pathname === api && url.searchParams.get("order") === "asc";
    });
    if (isMobile) await sortBy(page, isMobile, "Started", "Oldest first");
    else await page.goto(`${page.url()}&order=asc`);
    const query = new URL((await waitFor("the oldest first", asked)).url()).searchParams;
    expect(query.get("q")).toBe("Night Ferry");
    expect(query.get("media_library_id")).toBe(String(library.id));
    expect(query.get("agent_id")).toBe(String(agent.id));
    expect(query.getAll("started_by")).toEqual(["server"]);

    await expect(page.getByText(`No ${name} match`)).toBeVisible();
    await page.getByRole("button", { name: "Reset filters" }).last().click();
    await expect(field).toHaveValue("");
    await expect(page.getByText(`No ${name} match`)).toHaveCount(0);
  });
}
