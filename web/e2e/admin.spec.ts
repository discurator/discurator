// A User who isn't an Administrator (#193): Agents, Drives, Media libraries and
// jobs stay readable with their actions hidden, one notice names the
// Administrators, and an action the server refuses anyway shows "Only an
// Administrator can do that".

import type { Page } from "@playwright/test";

import { expect, signIn, test } from "./support";

const unique = () => `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

/** Register an Agent as the page's User, an Administrator, and return its name. */
async function registerAgent(page: Page): Promise<string> {
  const name = `shelf-${unique()}`;
  const response = await page.request.post("/api/agents", { data: { name, can_rip: true } });
  expect(response.status()).toBe(201);
  return name;
}

test("a User who isn't an Administrator sees Agents and jobs, without their actions", async ({ page, isMobile, smoker }) => {
  const agent = await registerAgent(page);
  // The worker's User is an Administrator; this one is the worker's member.
  await signIn(page, `${smoker.name} member`, { admin: false });

  await page.goto("/settings/agents");
  const notice = page.getByTestId("admin-notice");
  await expect(notice).toContainText("Only an Administrator can change Agents, Drives and Media libraries.");
  await expect(notice).toContainText(smoker.name);
  await expect(page.getByRole("button", { name: "Register Agent" })).toHaveCount(0);
  // The drive offset list's state, without fetching it.
  const offsets = page.locator("section").filter({ has: page.getByRole("heading", { name: "Drive read offsets" }) });
  await expect(offsets.getByText(/drive offset/).first()).toBeVisible();
  await expect(offsets.getByRole("button")).toHaveCount(0);

  // The Agent's page: its settings in words, and nothing to change.
  await page.getByRole("list", { name: "Agents", exact: true }).getByRole("link", { name: agent }).click();
  await expect(page.getByRole("heading", { level: 1, name: agent })).toBeVisible();
  await expect(page.getByTestId("admin-notice")).toBeVisible();
  const settings = page.locator("section").filter({ has: page.getByRole("heading", { name: "Settings", exact: true }) });
  await expect(settings).toContainText(/Rip discs.*On/);
  await expect(settings).toContainText(/Host Media libraries.*Off/);
  await expect(page.getByRole("switch")).toHaveCount(0);
  await expect(page.getByRole("button", { name: /^(Rename|New token|Delete|More actions)/ })).toHaveCount(0);

  await page.goto("/settings/media-libraries");
  await expect(page.getByTestId("admin-notice")).toBeVisible();
  await expect(page.getByRole("link", { name: "New Media library" })).toHaveCount(0);

  await page.goto("/jobs");
  await expect(page.getByText("Only an Administrator can start, stop or retry a Job.")).toBeVisible();

  if (!isMobile) await expect(page.getByRole("complementary", { name: "Sidebar" }).getByRole("button", { name: "user menu" })).not.toContainText("Administrator");
});

test("an Administrator's User menu says so", async ({ page, isMobile }) => {
  test.skip(isMobile, "the sidebar is off-canvas on phones");
  await page.goto("/settings/agents");
  await expect(page.getByRole("complementary", { name: "Sidebar" }).getByRole("button", { name: "user menu" })).toContainText("Administrator");
  await expect(page.getByTestId("admin-notice")).toHaveCount(0);
});

test("a new token for an Agent asks first, and says what the old one's end does (#1226)", async ({ page, isMobile }) => {
  await signIn(page, `Tokens ${unique()}`);
  const agent = await registerAgent(page);
  await page.goto("/settings/agents");
  await page.getByRole("list", { name: "Agents", exact: true }).getByRole("link", { name: agent }).click();
  if (isMobile) await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole(isMobile ? "menuitem" : "button", { name: "New token" }).click();
  const asked = page.getByRole("alertdialog");
  await expect(asked).toContainText("Its current token stops working at once");
  await expect(asked).toContainText("This can't be undone");
  await asked.getByRole("button", { name: "Cancel" }).click();
  await expect(asked).toHaveCount(0);
});

test("an action refused for not being an Administrator says so, and hides the actions", async ({ page, playwright }) => {
  // A User of its own, since it is demoted.
  const demoted = `Demoted ${unique()}`;
  await signIn(page, demoted);
  const agent = await registerAgent(page);
  await page.goto("/settings/agents");
  await page.getByRole("list", { name: "Agents", exact: true }).getByRole("link", { name: agent }).click();
  await page.getByRole("button", { name: "Rename" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill(`${agent}-renamed`);

  // Demoted elsewhere just as the save goes out, so the page still offered
  // it. (Demoted any earlier, the page may notice first and hide it.)
  const origin = new URL(page.url()).origin;
  await page.route(/\/api\/agents\/\d+$/, async (route) => {
    if (route.request().method() !== "PATCH") return route.fallback();
    const elsewhere = await playwright.request.newContext({ baseURL: origin });
    const demotion = await elsewhere.post("/api/auth/dev-login", {
      data: { subject: demoted.toLowerCase(), name: demoted, is_admin: false },
    });
    expect(demotion.ok()).toBe(true);
    await elsewhere.dispose();
    await route.continue();
  });
  await dialog.getByRole("button", { name: "Rename", exact: true }).click();

  await expect(page.getByText("Only an Administrator can do that", { exact: true })).toBeVisible();
  await expect(page.getByText(/You're no longer an Administrator, or the page was out of date/)).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("admin-notice")).toBeVisible();
  await expect(page.getByRole("button", { name: /^(Rename|More actions)/ })).toHaveCount(0);
});
