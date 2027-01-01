import type { QueryClient } from "@tanstack/react-query";
import { createRootRouteWithContext, Outlet } from "@tanstack/react-router";
import { Toaster } from "kumimono";

import { NotFound, RouteError } from "@/components/states";

export interface RouterContext {
  queryClient: QueryClient;
  /** Back to sign-in after a 401, returning here afterwards. */
  sessionEnded: () => Promise<void>;
}

declare module "@tanstack/react-router" {
  interface StaticDataRouteOption {
    /** The page's name, for the header and the window title. */
    title?: string;
    /**
     * The page it sits under, for a page with a heading of its own (a
     * Release): the header shows a breadcrumb back to it instead of the
     * title, and phones a back button. The page names itself with
     * `usePageName` (`components/shell/page-slots.tsx`). A parent may sit
     * under a page of its own, for a longer breadcrumb ("Settings › Media
     * libraries › Lossless"); the back button goes to the nearest.
     */
    parent?: Crumb;
  }
}

/** A page above this one, in the breadcrumb. */
export type Crumb = {
  title: string;
  to:
    | "/browse"
    | "/releases"
    | "/artists"
    | "/collections"
    | "/jobs"
    | "/jobs/bulk"
    | "/media-libraries"
    | "/settings"
    | "/settings/agents"
    | "/settings/users"
    | "/settings/media-libraries"
    | "/settings/user-groups"
    // Its `$id` is the current page's (the Pull page under its Release, #874,
    // or its Artist, #876; What would go under its Mirror, #1201).
    | "/releases/$id"
    | "/artists/$id"
    | "/media-libraries/$id";
  parent?: Crumb;
};

export const Route = createRootRouteWithContext<RouterContext>()({
  component: Root,
  errorComponent: RouteError,
  notFoundComponent: NotFound,
});

function Root() {
  return (
    <>
      <Outlet />
      {/* Top centre, never over a Sheet's buttons (#848). */}
      <Toaster />
    </>
  );
}
