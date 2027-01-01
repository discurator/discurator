// Settings › MCP server (#465): an Administrator turns the MCP server on and
// sees how to connect, the page follows a change made elsewhere, and a User who
// isn't an Administrator sees the switches as facts.

import type { APIRequestContext } from "@playwright/test";

import { expect, signIn, test } from "./support";

/** Put the server's settings back as the tests found them: both off. */
async function reset(request: APIRequestContext) {
  const response = await request.put("/api/settings", { data: { mcp_enabled: false, mcp_raw_api: false } });
  expect(response.ok()).toBe(true);
}

// The settings are the whole server's: one test at a time changes them, in
// one project, so the phone's run can't turn them off under the desktop's.
test.describe.configure({ mode: "serial" });
test.skip(({ isMobile }) => isMobile, "the server's settings are changed from one project only");

test("an Administrator turns the MCP server on, sees how to connect, and the page follows changes", async ({ page }) => {
  await reset(page.request);
  try {
    await page.goto("/settings/mcp");
    await expect(page.getByRole("heading", { level: 2, name: "MCP server", exact: true })).toBeVisible();
    await expect(page.getByRole("heading", { level: 3, name: "Settings", exact: true })).toBeVisible();
    const server = page.getByRole("switch", { name: "MCP server" });
    await expect(server).not.toBeChecked();
    const saved = page.waitForResponse((r) => r.request().method() === "PUT" && r.url().endsWith("/api/settings"));
    await server.click();
    expect((await saved).ok()).toBe(true);
    await expect(server).toBeChecked();
    await expect(page.getByRole("switch", { name: "Allow raw API calls" })).not.toBeChecked();

    const origin = new URL(page.url()).origin;
    const shown = (label: string) => page.getByRole("group", { name: label });
    await expect(shown("MCP server URL")).toContainText(`${origin}/api/mcp`);
    await expect(shown("Claude Code")).toContainText(
      `claude mcp add --transport http discurator ${origin}/api/mcp --header "Authorization: Bearer <your token>"`,
    );
    const config = JSON.parse((await shown("Other clients (JSON configuration)").locator("code").textContent()) ?? "");
    expect(config.mcpServers.discurator).toEqual({
      type: "http",
      url: `${origin}/api/mcp`,
      headers: { Authorization: "Bearer <your token>" },
    });

    // Turned off elsewhere: the page follows the live event.
    await reset(page.request);
    await expect(server).not.toBeChecked();

    await page.getByRole("link", { name: "API tokens" }).last().click();
    await expect(page).toHaveURL(/\/settings\/tokens$/);
  } finally {
    await reset(page.request);
  }
});

test("a User who isn't an Administrator sees the switches as facts", async ({ page, smoker }) => {
  await reset(page.request);
  await page.request.put("/api/settings", { data: { mcp_enabled: true, mcp_raw_api: false } });
  try {
    await signIn(page, `${smoker.name} member`, { admin: false });
    await page.goto("/settings/mcp");
    const notice = page.getByTestId("admin-notice");
    await expect(notice).toContainText("Only an Administrator can turn the MCP server on or off.");
    await expect(notice).toContainText(smoker.name);
    await expect(page.getByRole("switch")).toHaveCount(0);
    await expect(page.getByText("MCP server: On", { exact: true })).toBeVisible();
    await expect(page.getByText("Allow raw API calls: Off", { exact: true })).toBeVisible();
    // How to connect is for everyone.
    await expect(page.getByRole("group", { name: "MCP server URL" })).toBeVisible();
  } finally {
    await signIn(page, smoker.name);
    await reset(page.request);
  }
});
