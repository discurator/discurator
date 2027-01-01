// Recent Changes' URL state (#541): its filters, page and open Change set,
// and the feed's query they make.

import type { ChangeVia, HistoryObject, ListChangeSetsData, SortOrder } from "@/client";
import { dayStart, today } from "@/lib/format";
import { pageSizeOf } from "@/lib/list-views";

import { objects } from "./words";

export type When = "today" | "week" | "month";

export type RecentSearch = {
  /** Text in the name or title of what changed. */
  q?: string;
  user?: number;
  via?: ChangeVia;
  token?: number;
  object?: HistoryObject;
  when?: When;
  /** A day, "2026-11-01": from its start. */
  since?: string;
  /** A day: up to its end. */
  until?: string;
  /** By time. The newest first if left out. */
  order?: SortOrder;
  page?: number;
  size?: number;
  /** The Change set whose Sheet is open. */
  set?: number;
};

const vias: readonly ChangeVia[] = ["web", "token", "mcp", "device", "system"];
export const whens: readonly When[] = ["today", "week", "month"];
export const whenNames: Record<When, string> = { today: "Today", week: "Last 7 days", month: "Last 30 days" };

function isId(v: unknown): v is number {
  return typeof v === "number" && Number.isInteger(v) && v > 0;
}

const isDay = (v: unknown): v is string => typeof v === "string" && /^\d{4}-\d{2}-\d{2}$/.test(v);

export function validateSearch(raw: Record<string, unknown>): RecentSearch {
  const search: RecentSearch = {};
  // A text of digits alone comes out of a URL as a number: "1999".
  if (typeof raw.q === "string" || typeof raw.q === "number") search.q = String(raw.q).slice(0, longestText) || undefined;
  if (raw.order === "asc") search.order = "asc";
  if (isId(raw.user)) search.user = raw.user;
  if (vias.includes(raw.via as ChangeVia)) search.via = raw.via as ChangeVia;
  if (isId(raw.token)) search.token = raw.token;
  if (objects.includes(raw.object as HistoryObject)) search.object = raw.object as HistoryObject;
  if (whens.includes(raw.when as When)) search.when = raw.when as When;
  else {
    if (isDay(raw.since)) search.since = raw.since;
    if (isDay(raw.until)) search.until = raw.until;
  }
  if (isId(raw.page) && raw.page > 1) search.page = raw.page;
  const size = pageSizeOf(raw.size);
  if (size) search.size = size;
  if (isId(raw.set)) search.set = raw.set;
  return search;
}

/** The longest text the API takes. */
const longestText = 200;

type FeedQuery = NonNullable<ListChangeSetsData["query"]>;

export function feedQuery(search: RecentSearch, limit: number, now = new Date()): FeedQuery {
  const query: FeedQuery = { limit };
  const page = search.page ?? 1;
  if (page > 1) query.offset = (page - 1) * limit;
  if (search.q) query.q = search.q;
  if (search.order) query.order = search.order;
  if (search.user) query.user_id = search.user;
  if (search.via) query.via = search.via;
  if (search.token) query.token_id = search.token;
  if (search.object) query.object = search.object;
  if (search.when) {
    query.since = dayStart(today(now), -{ today: 0, week: 6, month: 29 }[search.when]).toISOString();
  } else {
    if (search.since) query.since = dayStart(search.since).toISOString();
    if (search.until) query.until = dayStart(search.until, 1).toISOString();
  }
  return query;
}

/** Whether any filter is set. */
export function filtered(search: RecentSearch): boolean {
  return !!(search.q || search.user || search.via || search.token || search.object || search.when || search.since || search.until);
}

export const noFilters: Partial<RecentSearch> = {
  q: undefined,
  user: undefined,
  via: undefined,
  token: undefined,
  object: undefined,
  when: undefined,
  since: undefined,
  until: undefined,
};
