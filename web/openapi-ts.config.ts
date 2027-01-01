import { defineConfig } from "@hey-api/openapi-ts";

// `npm run generate` writes the API client to src/client/ from the spec the
// server checks in (ADR 0002). CI regenerates it and fails when it differs.
export default defineConfig({
  input: "../crates/server/openapi.json",
  output: { path: "src/client", postProcess: [] },
  plugins: ["@hey-api/client-fetch", "@tanstack/react-query"],
});
