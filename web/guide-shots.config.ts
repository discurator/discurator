import { defineConfig } from "@playwright/test";

// The user guide's screenshots (docs/guide/images/), taken by
// web/guide-shots/take.sh against a server with the demo
// (docs/agents/rewrite/docs-site.md). Like the smoke test, it loads the built
// app from `vite preview`, which proxies the API to that server. At one
// window size, one test at a time so the pictures don't depend on each
// other's timing.
const port = Number(process.env.DISCURATOR_WEB_PORT ?? 4190);

export default defineConfig({
  workers: 1,
  reporter: "line",
  timeout: 60_000,
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    viewport: { width: 1280, height: 800 },
    deviceScaleFactor: 1,
    locale: "en-GB",
    timezoneId: "Europe/London",
  },
  projects: [
    { name: "demo", testDir: "demo", testMatch: "load.setup.ts" },
    { name: "guide", testDir: "guide-shots", testMatch: "guide.spec.ts", dependencies: ["demo"] },
    // On a server of its own, without the demo.
    { name: "new-server", testDir: "guide-shots", testMatch: "new-server.spec.ts" },
  ],
  webServer: {
    command: `npm run preview -- --host 127.0.0.1 --port ${port} --strictPort`,
    url: `http://127.0.0.1:${port}`,
    reuseExistingServer: false,
  },
});
