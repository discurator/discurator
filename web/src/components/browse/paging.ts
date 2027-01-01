// What every paged list does around its pages. The page lives in the URL, so
// a link keeps it; the page size is the User's (`useListView`), and the
// Kit's `Pager` draws the controls.

import { useEffect, useRef } from "react";

export function pageCount(total: number, pageSize: number): number {
  return Math.max(1, Math.ceil(total / pageSize));
}

/**
 * What every paged list does around its pages: another page starts at the
 * list's top, wherever the last one was scrolled to, and a page past the end
 * (the list shrank, or an old link) becomes the last one. `settled` is
 * whether the page's own answer is in, not the previous page's placeholder.
 * Put the returned ref on an element just above the list.
 */
export function usePaging({
  page,
  pages,
  settled,
  onPage,
}: {
  page: number;
  pages: number;
  settled: boolean;
  onPage: (page: number | undefined) => void;
}) {
  const top = useRef<HTMLDivElement>(null);
  const shownPage = useRef(page);
  useEffect(() => {
    if (shownPage.current !== page && settled) {
      shownPage.current = page;
      top.current?.scrollIntoView({ block: "nearest" });
    }
  }, [page, settled]);
  useEffect(() => {
    if (settled && page > pages) onPage(pages > 1 ? pages : undefined);
  }, [settled, page, pages, onPage]);
  return top;
}
