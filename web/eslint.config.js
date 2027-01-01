import { defineConfig, globalIgnores } from "eslint/config";
import { boundary } from "kumimono/eslint";
import tseslint from "typescript-eslint";

import icons from "./eslint.icons.js";

// The Kumimono Boundary rule (Kumimono's docs/boundary-rule.md). It has no
// exceptions: what the Kit has no part for is a Kit gap to report there.
export default defineConfig([
  globalIgnores(["dist", "src/client", "src/routeTree.gen.ts", "playwright-report", "test-results"]),
  { files: ["**/*.{ts,tsx}"], languageOptions: { parser: tseslint.parser } },
  boundary({
    // Rendering code: routes and every component that renders.
    files: ["src/routes/**/*.tsx", "src/components/**/*.tsx", "src/live/**/*.tsx"],
    entry: "src/main.tsx",
    iconSet: "lucide",
  }),
  // One icon, one meaning: docs/agents/web-design.md, "Icons" (#1415).
  {
    files: ["src/**/*.{ts,tsx}"],
    plugins: { icons },
    rules: { "icons/in-the-table": "error" },
  },
  // Dates, times and numbers are written in the User's locales and time zone,
  // which only src/lib/format.ts knows (#1155).
  {
    files: ["src/**/*.{ts,tsx}"],
    ignores: ["src/lib/format.ts"],
    rules: {
      "no-restricted-syntax": [
        "error",
        {
          selector: "MemberExpression[property.name=/^toLocale(Date|Time)?String$/]",
          message: "Use lib/format.ts, which writes in the User's locales and time zone.",
        },
        {
          // Names of languages and regions stay in English, as the app's words are.
          selector: "MemberExpression[object.name='Intl'][property.name!='DisplayNames']",
          message: "Use lib/format.ts, which writes in the User's locales and time zone.",
        },
      ],
    },
  },
]);
