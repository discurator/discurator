// What the catalogue's lists (Copies, Releases, Artists) share in Kumimono's
// `ListView` and `MediaGrid`: the pager in the page footer, the sorts as the
// Kit takes them, a failed load's words, and the covers' Verdict marks.

import { Button, EmptyState, type ListError, type ListSort, type MediaImage, type MediaLegend, type MediaStatus, PageFooter, Pager } from "kumimono";
import { SearchX } from "lucide-react";

import type { FrontImage } from "@/client";
import { verdictSign } from "@/components/catalogue/verdicts";
import { pageSizes } from "@/lib/list-views";

import type { RipState, Verdict } from "./rips";
import type { SortChoice, SortOptions } from "./sort";

/** The page footer's pager, offering the current page size among the usual ones. */
export function Paging({
  page,
  total,
  limit,
  onPage,
  onPageSize,
  noun,
}: {
  /** 1-based. */
  page: number;
  total: number;
  /** Items per page. */
  limit: number;
  /** Go to a page; `undefined` is the first, which the URL leaves out. */
  onPage: (page: number | undefined) => void;
  onPageSize?: (size: number) => void;
  /** What a page holds, in the table and the covers alike: "Copies 1–50 of 3,234". */
  noun?: string;
}) {
  const sizes = [...new Set<number>([...pageSizes, limit])].sort((a, b) => a - b);
  return (
    <PageFooter>
      <Pager
        page={page}
        pageSize={limit}
        total={total}
        onPageChange={(to) => onPage(to > 1 ? to : undefined)}
        onPageSizeChange={onPageSize}
        pageSizes={sizes}
        noun={noun}
      />
    </PageFooter>
  );
}

/** A filtered list with nothing in it: "No Jobs match", with the way back. */
export function NoneMatch({ what, onReset }: { what: string; onReset: () => void }) {
  return (
    <EmptyState
      icon={SearchX}
      title={`No ${what} match`}
      actions={
        <Button icon="reset" onClick={onReset}>
          Reset filters
        </Button>
      }
    />
  );
}

/** A failed load of `what` ("the Copies"), as the Kit's error notice with Retry. */
export function loadError(what: string, error: unknown, onRetry: () => void): ListError & { onRetry: () => void } {
  // The client throws the server's `{code, message}`; anything else means
  // no answer.
  const answered = !!error && typeof error === "object" && "message" in error && "code" in error;
  return {
    title: `Couldn't load ${what}`,
    description: answered
      ? String((error as { message: string }).message)
      : "The server didn't answer. Check that it's running, then try again.",
    onRetry,
  };
}

/** A sort's id in the Kit's lists: `artist.asc`. */
export function sortId<S extends string>(choice: SortChoice<S>): string {
  return `${choice.sort}.${choice.order}`;
}

/** The sort a `sortId` names. */
export function sortOf<S extends string>(id: string): SortChoice<S> {
  const [sort, order] = id.split(".");
  return { sort: sort as S, order: order as SortChoice<S>["order"] };
}

/**
 * Every sort of `sorts` as the Kit's, with Best match first while
 * searching. `columns` names the column whose header offers each.
 */
export function kitSorts<S extends string>(
  sorts: SortOptions<S>,
  columns: Partial<Record<S, string>>,
  searching: boolean,
): ListSort[] {
  const all: ListSort[] = sorts.options.map((option) => ({
    id: sortId(option),
    label: option.label,
    column: columns[option.sort],
    direction: option.order === "asc" ? "ascending" : "descending",
  }));
  if (searching && sorts.relevance) {
    all.unshift({ id: sortId({ sort: sorts.relevance, order: "asc" }), label: "Best match", direction: "ascending" });
  }
  return all;
}

/** A Release's front cover, as the Kit's cells and tiles take it. */
export function coverImage(image: FrontImage | null | undefined): MediaImage | undefined {
  if (!image) return undefined;
  return {
    src: image.thumbnails.small,
    srcSet: `${image.thumbnails.small} 256w, ${image.thumbnails.large} 512w`,
  };
}

/** A Verdict as a mark: its sign in the Kit's badge, the shape its icon has beside a word. */
function badgeMark(verdict: Verdict): MediaStatus {
  return { ...verdictSign(verdict), shape: "badge" };
}

/** A cover's Verdict mark; one not ripped, or that has no rip state, has none. */
export function verdictMark(state: RipState | null | undefined): MediaStatus | undefined {
  return state && state !== "not_ripped" ? badgeMark(state) : undefined;
}

/** Under the covers while the marks show: what they mean. */
export const verdictLegend: MediaLegend = {
  items: (["accurate", "secure", "suspect"] as const).map(badgeMark),
  note: "No mark: not ripped",
};
