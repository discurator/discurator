import { execFileSync } from "node:child_process";
import path from "node:path";
import { tanstackRouter } from "@tanstack/router-plugin/vite";
import react from "@vitejs/plugin-react";
import { kumimono } from "kumimono/vite";
import { defineConfig } from "vite";

import { appearanceStorageKey } from "./src/lib/appearance-key.ts";
import theme from "./src/theme.ts";

// The API server. `vite` and `vite preview` both proxy the API to it, so the
// app and the API share an origin, as they will in production (and the
// session cookie works without CORS).
const api = process.env.DISCURATOR_API ?? "http://127.0.0.1:8080";
const proxy = Object.fromEntries(
  ["/api", "/healthz", "/openapi.json"].map((prefix) => [prefix, api]),
);

// The web app's own version, which About shows when it isn't the server's
// (#728): DISCURATOR_VERSION, as the image's build passes it, or else
// packaging/version.sh where there's a git checkout. Neither, and it's null.
function webVersion(): string | null {
  if (process.env.DISCURATOR_VERSION) return process.env.DISCURATOR_VERSION;
  try {
    const script = path.resolve(import.meta.dirname, "../packaging/version.sh");
    return execFileSync("sh", [script, "semver"], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim() || null;
  } catch {
    return null;
  }
}

export default defineConfig({
  define: {
    __DISCURATOR_WEB_VERSION__: JSON.stringify(webVersion()),
    __DISCURATOR_BUILD_YEAR__: String(new Date().getUTCFullYear()),
  },
  plugins: [
    // Generates src/routeTree.gen.ts from src/routes/; must come before react().
    tanstackRouter({ target: "react", autoCodeSplitting: true }),
    react(),
    // The Theme config's Tokens as `kumimono/theme.css`, and the script that
    // paints the stored Mode and Accent before React loads (#1055).
    kumimono({ theme, storageKey: appearanceStorageKey }),
  ],
  resolve: {
    alias: { "@": path.resolve(import.meta.dirname, "src") },
  },
  server: { proxy },
  preview: { proxy },
});
