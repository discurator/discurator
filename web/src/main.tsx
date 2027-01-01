import {
  MutationCache,
  QueryCache,
  QueryClient,
  QueryClientProvider,
} from "@tanstack/react-query";
import { createRouter, RouterProvider } from "@tanstack/react-router";
import { toast } from "kumimono";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import "kumimono/styles.css";
import "kumimono/theme.css";
import "kumimono/fonts/jp.css";
import { listAdminsOptions, meQueryKey } from "@/client/@tanstack/react-query.gen";
import { NoLongerAdmin } from "@/components/admin-notice";
import { AppLocales } from "@/components/app-locales";
import { PreferredTheme } from "@/components/preferred-theme";
import { isAdminOnly } from "@/lib/admin";
import { trackHistory } from "@/lib/back-to";
import { isUnauthenticated } from "@/lib/auth";
import { routeTree } from "./routeTree.gen";

// Any request answered 401 means the session has ended (it expired, or the
// User signed out elsewhere): back to sign-in, and then back here. The
// signed-in guard (`_app.tsx`) handles `me` itself.
const queryClient: QueryClient = new QueryClient({
  queryCache: new QueryCache({
    onError: (error, query) => {
      const id = (query.queryKey[0] as { _id?: string } | undefined)?._id;
      if (id !== "me" && isUnauthenticated(error)) void sessionEnded();
    },
  }),
  mutationCache: new MutationCache({
    onError: (error) => {
      if (isUnauthenticated(error)) void sessionEnded();
      else if (isAdminOnly(error)) void refusedAsNotAdmin();
    },
  }),
  defaultOptions: {
    queries: {
      // A 401 or 404 won't change on a retry; anything else gets one more go.
      retry: (failures, error) =>
        failures < 1 &&
        !isUnauthenticated(error) &&
        !(error && typeof error === "object" && "code" in error),
    },
  },
});

// Routes get the QueryClient through the router context, so loaders and
// beforeLoad guards (the signed-in check) can fetch through the cache.
const router = createRouter({
  routeTree,
  context: { queryClient, sessionEnded },
  defaultPreload: "intent",
  // Loaders hand their data to TanStack Query, which decides when it is stale.
  defaultPreloadStaleTime: 0,
});
// Where each page was last shown, so a breadcrumb can go back to it (#407).
trackHistory(router);

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}

/**
 * The server refused what only an Administrator may do. The page offered it, so
 * it was out of date or the User is no longer an Administrator: refetch who
 * they are, which hides those actions, and say whom to ask. Pages leave this
 * error to the toast rather than showing their own.
 */
async function refusedAsNotAdmin() {
  void queryClient.invalidateQueries({ queryKey: meQueryKey() });
  // Before the toast, so that it names them from the start.
  await queryClient.prefetchQuery(listAdminsOptions());
  toast.danger("Only an Administrator can do that", { id: "admin-only", description: <NoLongerAdmin /> });
}

let leaving = false;

/** Go to sign-in, coming back to where the User was, and forget the cache. */
async function sessionEnded() {
  if (leaving || router.state.location.pathname === "/sign-in") return;
  leaving = true;
  try {
    await router.navigate({
      to: "/sign-in",
      search: { redirect: router.state.location.href },
      replace: true,
    });
    // After leaving the shell, so nothing mounted refetches into another 401.
    queryClient.clear();
  } finally {
    leaving = false;
  }
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <PreferredTheme>
        <AppLocales>
          <RouterProvider router={router} />
        </AppLocales>
      </PreferredTheme>
    </QueryClientProvider>
  </StrictMode>,
);
