// Which Artists were merged into which (#398), for this browser session: so
// a merged Artist's page, opened or still open, says where it went instead
// of only "No such Artist". Filled by the merge dialog and by the live
// `artist_merged` event, kept in sessionStorage. The server keeps no record
// of merges, so another session, or a link opened later, only finds the
// Artist gone.

import { useSyncExternalStore } from "react";

const key = "discurator.mergedArtists";

let merged: Record<string, number> = load();
const listeners = new Set<() => void>();

function load(): Record<string, number> {
  try {
    const raw = sessionStorage.getItem(key);
    return raw ? (JSON.parse(raw) as Record<string, number>) : {};
  } catch {
    return {};
  }
}

/** The Artist `id` was merged into `into`. */
export function rememberMerge(id: number, into: number) {
  // An Artist merged into one that is later merged on: follow it there.
  const next: Record<string, number> = { ...merged, [id]: into };
  for (const from of Object.keys(next)) if (next[from] === id) next[from] = into;
  merged = next;
  try {
    sessionStorage.setItem(key, JSON.stringify(merged));
  } catch {
    // Private mode or full: it lasts as long as the page, then.
  }
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** The Artist `id` was merged into, as far as this session knows. */
export function useMergedInto(id: number): number | undefined {
  return useSyncExternalStore(subscribe, () => merged[id]);
}
