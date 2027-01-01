// What Add has added since the app was opened: "3 added this session" on
// phones. Kept outside the page, since a Release entered by hand gets its
// Copy on its own page (#1017), away from Add.

import { useSyncExternalStore } from "react";

import type { Target } from "./new-copy";

declare module "@tanstack/history" {
  interface HistoryState {
    /** Open the Release page's Add Copy, for a Release just entered by hand: where Add's Copies go. */
    addCopy?: Target;
  }
}

/** How many Copies, and the title of the last one. */
export type AddSession = { added: number; last?: string };

let session: AddSession = { added: 0 };
const listeners = new Set<() => void>();

function set(next: AddSession) {
  session = next;
  for (const listener of listeners) listener();
}

export function useAddSession(): AddSession {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => session,
  );
}

/** A Copy of `title` was added. */
export function countAdded(title: string) {
  set({ added: session.added + 1, last: title });
}

/** One of them was taken back. */
export function countUndone() {
  set({ ...session, added: Math.max(0, session.added - 1) });
}

/** Leave no count for whoever signs in next. */
export function forgetAddSession() {
  set({ added: 0 });
}
