import { defineConfig, devices } from "@playwright/test";

// The smoke test loads the built app from `vite preview`, which proxies the
// API to a server that must already be running, with the dev sign-in on
// (see docs/agents/web.md). Every test runs at desktop and at phone width;
// `--project desktop` or `--project phone` picks one. In CI a branch's or
// dev's push runs desktop only; the nightly full suite, main and release/*
// run both (#1024).
// `DISCURATOR_WEB_PORT` moves the preview off 4173, so sessions sharing a
// machine don't test each other's builds.
const port = Number(process.env.DISCURATOR_WEB_PORT ?? 4173);

export default defineConfig({
  testDir: "e2e",
  forbidOnly: !!process.env.CI,
  // In CI only, a failed test runs once more (#290). One that then passes is
  // flaky: the run passes, and CI keeps it, with its first failure, from the
  // JSON report (scripts/ci_failure.py), to be reported and fixed. One that
  // fails again fails the run. Locally a failure is a failure.
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI
    ? [["list"], ["json", { outputFile: "test-results/report.json" }]]
    : "line",
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    trace: "retain-on-failure",
  },
  projects: [
    { name: "desktop", use: { ...devices["Desktop Chrome"] } },
    { name: "phone", use: { ...devices["Pixel 7"] } },
  ],
  webServer: {
    command: `npm run preview -- --host 127.0.0.1 --port ${port} --strictPort`,
    url: `http://127.0.0.1:${port}`,
    reuseExistingServer: !process.env.CI,
  },
});
