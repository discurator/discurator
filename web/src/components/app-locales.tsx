// The locales and time zone the app's own text is written in (#1155): the
// Kit's, handed to `lib/format.ts`, whose functions are called outside
// components too.

import { useLocales } from "kumimono";
import type { ReactNode } from "react";

import { setLocales } from "@/lib/format";

/** Around the whole app, inside `ThemeProvider`. */
export function AppLocales({ children }: { children: ReactNode }) {
  // While rendering, not in an effect: what is inside renders after this, and
  // must already find the new ones. Setting the same ones again does nothing.
  setLocales(useLocales());
  return children;
}
