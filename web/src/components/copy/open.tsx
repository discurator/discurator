// Opening a Copy: its Sheet goes over whatever page is showing, and the
// page's URL gains `?copy=<id>`, so the Sheet has its own address (reload
// it, share it, Back closes it). The `_app` layout reads the parameter
// (`copySearch`) and the shell draws the Sheet. `/copies/$id` is the
// permanent address: it opens the Sheet over Browse.

import { type HistoryState, useLocation, useNavigate, useRouter, useSearch } from "@tanstack/react-router";
import { useCallback } from "react";

import { currentRow } from "@/lib/list-views";

declare module "@tanstack/history" {
  interface HistoryState {
    /** This entry opened a Copy's Sheet over the one before it. */
    copySheet?: true;
  }
}

export type CopySearch = { copy?: number };

/** The `_app` layout's search: the Copy whose Sheet is open, if any. */
export function copySearch(raw: Record<string, unknown>): CopySearch {
  const id = Number(raw.copy);
  return Number.isSafeInteger(id) && id > 0 ? { copy: id } : {};
}

/**
 * What a link that opens the Copy's Sheet over this page takes:
 * `link={<Link {...copyLink(copy.id)} />}`.
 */
export function copyLink(copyId: number) {
  return {
    to: "." as const,
    search: (prev: Record<string, unknown>) => ({ ...prev, copy: copyId }),
    state: (prev: HistoryState) => ({ ...prev, copySheet: true as const }),
  };
}

/**
 * Open a Copy's Sheet over this page, or close the one that's open. `current`
 * is the open one's Copy, as a list's row id: its `ListView` marks the row.
 */
export function useCopySheet() {
  const navigate = useNavigate();
  const router = useRouter();
  const location = useLocation();
  const opened = !!location.state.copySheet;
  const { copy } = useSearch({ from: "/_app" });

  const open = useCallback(
    (copyId: number) =>
      void navigate({
        to: ".",
        search: (prev: Record<string, unknown>) => ({ ...prev, copy: copyId }),
        state: (prev) => ({ ...prev, copySheet: true }),
      }),
    [navigate],
  );

  /** Back to the page underneath: back in history when the Sheet was opened here. */
  const close = useCallback(() => {
    if (opened) router.history.back();
    else {
      void navigate({
        to: ".",
        search: (prev: Record<string, unknown>) => ({ ...prev, copy: undefined }),
        replace: true,
      });
    }
  }, [opened, router, navigate]);

  return { open, close, current: currentRow(copy) };
}
