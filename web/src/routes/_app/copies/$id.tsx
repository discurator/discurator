// A Copy's permanent address. Copies are edited in a Sheet over the page
// they were opened from (`?copy=<id>`, see `components/copy/open.tsx`); a
// link straight to a Copy opens its Sheet over Browse.

import { createFileRoute, redirect } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/copies/$id")({
  staticData: { title: "Copy" },
  params: {
    parse: ({ id }) => ({ id: Number(id) }),
    stringify: ({ id }) => ({ id: String(id) }),
  },
  beforeLoad: ({ params }) => {
    throw redirect({ to: "/browse", search: { copy: params.id }, replace: true });
  },
});
