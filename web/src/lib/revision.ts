// Revisions (#200, #256): Releases, Copies, Artists, Locations, Collections
// and Media libraries each have a `revision`. A save sends the one its editor
// opened with as `If-Match`, and the server refuses it (412
// `precondition_failed`) if anyone changed the object meanwhile, instead of
// this save quietly undoing theirs. The editor then offers Reload, which
// fetches the object again and keeps the draft, so the next save goes
// through.

/** The `If-Match` header naming `revision`. */
export function ifMatch(revision: number): { "If-Match": string } {
  return { "If-Match": `"${revision}"` };
}

/** Whether `error` is a save refused because the object changed meanwhile. */
export function isStale(error: unknown): boolean {
  return !!error && typeof error === "object" && "code" in error && error.code === "precondition_failed";
}

/** What a refused save says, for a "Release", a "Copy" and so on. */
export function staleMessage(what: string): string {
  return `This ${what} was saved elsewhere while you were editing. Reload to see what changed. Your draft stays.`;
}
