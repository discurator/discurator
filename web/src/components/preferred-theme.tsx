// The Kit's `ThemeProvider` with the User's own preferences (#1156): from the
// account once `me` has loaded, and until then from this browser's copy.

import { useQueryClient } from "@tanstack/react-query";
import { ThemeProvider } from "kumimono";
import type { ReactNode } from "react";

import { browserCopy, choose, useSavedPreferences } from "@/lib/preferences";
import theme from "@/theme";

/** Around the whole app, inside `QueryClientProvider`. */
export function PreferredTheme({ children }: { children: ReactNode }) {
  const queryClient = useQueryClient();
  return (
    <ThemeProvider
      theme={theme}
      storage={browserCopy}
      preferences={useSavedPreferences()}
      onPreferencesChange={(_all, change) => choose(queryClient, change)}
    >
      {children}
    </ThemeProvider>
  );
}
