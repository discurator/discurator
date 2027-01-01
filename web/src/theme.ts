// Discurator's Theme config (Kumimono ADR 0003): the Kit's warm Neutral
// scale, the three Accents a User may choose with orange first, Dark until
// they choose a Mode, and Lucide for the Kit's own icons. The `kumimono()`
// Vite plugin builds it into `kumimono/theme.css` and the pre-paint script,
// and `ThemeProvider` (main.tsx) applies it.

import { defineTheme } from "kumimono/theme";
import { lucide } from "kumimono/icons/lucide";

export default defineTheme({
  accents: ["orange", "teal", "violet"],
  defaultMode: "dark",
  icons: lucide,
});
