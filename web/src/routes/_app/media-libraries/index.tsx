// `/media-libraries` (#528): the list of libraries, which the layout draws
// (`route.tsx`). Where a library's page goes beside the list, the first one
// opens.

import { createFileRoute, redirect } from "@tanstack/react-router";

import { listMediaLibrariesOptions } from "@/client/@tanstack/react-query.gen";
import { withMirrors } from "@/components/media-libraries/mirrors";

/** The list and a library are side by side, as the Kit's `PickerLayout` has them. */
const sideBySide = () => window.matchMedia("(min-width: 1024px)").matches;

export const Route = createFileRoute("/_app/media-libraries/")({
  staticData: { title: "Media libraries" },
  beforeLoad: async ({ context }) => {
    if (!sideBySide()) return;
    // A failed load is the layout's to show; the list stays here meanwhile.
    const libraries = await context.queryClient.ensureQueryData(listMediaLibrariesOptions()).catch(() => undefined);
    const first = libraries && withMirrors(libraries)[0];
    if (first) throw redirect({ to: "/media-libraries/$id", params: { id: first.id }, replace: true });
  },
});
