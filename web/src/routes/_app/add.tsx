import { createFileRoute } from "@tanstack/react-router";

import { AddFlow } from "@/components/add/flow";

export const Route = createFileRoute("/_app/add")({
  staticData: { title: "Add Copy" },
  // `?q=` opens a text search for it, as a disc's CD-TEXT seeds one (#820).
  validateSearch: (search: Record<string, unknown>): { q?: string } =>
    typeof search.q === "string" && search.q.trim() ? { q: search.q.trim() } : {},
  component: AddFlow,
});
