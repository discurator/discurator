// Small formatters shared by screens: the server's error message, dates,
// times, numbers and sizes. A relative time ("3 days ago") is the Kit's `Time`
// or `TimeCell`, which follows the User menu's Times choice (#1136).
//
// Every date, time and number the app words itself is written here (#1155), in
// the locales and time zone the Kit resolves (`useLocales`): what the User
// chose, or else the browser's. `AppLocales` (components/app-locales.tsx) hands
// them over before anything below it renders, so these are plain functions that
// work outside components too. ESLint refuses `toLocaleString()`, `Intl` and the
// like anywhere else (eslint.config.js).

import type { Locales } from "kumimono";

/** Its first letter in upper case: the server's messages and whys start lower. */
export function sentence(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** The server's `message` from an error the generated client threw, as it sent it, if it sent one. */
export function serverMessage(error: unknown): string | undefined {
  return error && typeof error === "object" && "message" in error && typeof error.message === "string"
    ? error.message || undefined
    : undefined;
}

/**
 * What to show for an error the generated client threw: the server's
 * `message`, starting with a capital (#1226), else `fallback`: no answer at
 * all (a network error, or the proxy's 502).
 */
export function errorMessage(error: unknown, fallback = "The server didn't answer. Try again."): string {
  const message = serverMessage(error);
  return message ? sentence(message) : fallback;
}

/** The server's error `code` (`conflict`, `bad_request`…), if it sent one. */
export function errorCode(error: unknown): string | undefined {
  return error && typeof error === "object" && "code" in error && typeof error.code === "string"
    ? error.code
    : undefined;
}

let locales: Locales | undefined;

/** Write everything below in these from now on. */
export function setLocales(next: Locales) {
  locales = next;
}

/** The locales and time zone in use; the browser's until the Kit's are known. */
function current(): Locales {
  if (locales) return locales;
  const { locale, timeZone } = new Intl.DateTimeFormat().resolvedOptions();
  return { formatLocale: locale, timeLocale: locale, timeZone };
}

// Making an `Intl` formatter costs far more than using one, and a list draws
// hundreds of cells, so each is made once.
const dateFormats = new Map<string, Intl.DateTimeFormat>();
const numberFormats = new Map<string, Intl.NumberFormat>();

function dateFormat(locale: string, options: Intl.DateTimeFormatOptions): Intl.DateTimeFormat {
  const key = `${locale} ${JSON.stringify(options)}`;
  let format = dateFormats.get(key);
  if (!format) dateFormats.set(key, (format = new Intl.DateTimeFormat(locale, options)));
  return format;
}

/** "12,345", with at most `digits` decimals. */
export function formatNumber(value: number, digits = 3): string {
  const { formatLocale } = current();
  const key = `${formatLocale} ${digits}`;
  let format = numberFormats.get(key);
  if (!format) {
    numberFormats.set(key, (format = new Intl.NumberFormat(formatLocale, { maximumFractionDigits: digits })));
  }
  return format.format(value);
}

const units = ["bytes", "kB", "MB", "GB", "TB"];

/** "0 bytes", "512 bytes", "12.3 MB", "140 GB": decimal units, as file managers show them. */
export function bytes(size: number): string {
  let value = size;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit += 1;
  }
  if (unit === 0) return `${formatNumber(size)} ${size === 1 ? "byte" : "bytes"}`;
  return `${formatNumber(value, value < 10 ? 1 : 0)} ${units[unit]}`;
}

/** A date alone, such as a purchase date: the same day in every time zone. */
const dateAlone = /^\d{4}-\d{2}-\d{2}$/;

/** "12 Nov 2026": the day of a timestamp in the User's time zone, or a date as it is. */
export function day(iso: string): string {
  const { formatLocale, timeZone } = current();
  return dateFormat(formatLocale, {
    day: "numeric",
    month: "short",
    year: "numeric",
    timeZone: dateAlone.test(iso) ? "UTC" : timeZone,
  }).format(new Date(iso));
}

/** "12 Nov" this year, else "12 Nov 2025"; with `weekday`, "Thu 12 Nov"; with `long`, "12 November". */
export function shortDay(iso: string, { now = new Date(), weekday = false, long = false } = {}): string {
  const at = new Date(iso);
  const { formatLocale, timeZone } = current();
  return dateFormat(formatLocale, {
    ...(weekday && { weekday: "short" }),
    day: "numeric",
    month: long ? "long" : "short",
    ...(dayIn(at).year !== dayIn(now).year && { year: "numeric" }),
    timeZone,
  }).format(at);
}

const timeOfDay = { hour: "2-digit", minute: "2-digit" } as const;

/** "21:02", or "09:02 PM" where the Time locale has it so. */
export function clock(at: string | Date): string {
  const { timeLocale, timeZone } = current();
  return dateFormat(timeLocale, { ...timeOfDay, timeZone }).format(new Date(at));
}

/** "03:00": a full hour that is in no time zone of the User's, such as one of the server's. */
export function hour(hour: number): string {
  return dateFormat(current().timeLocale, { ...timeOfDay, timeZone: "UTC" }).format(new Date(Date.UTC(2000, 0, 1, hour)));
}

/** The calendar day it is at `at` in the User's time zone. */
function dayIn(at: Date): { year: number; month: number; day: number } {
  const parts = dateFormat("en-US", {
    calendar: "gregory",
    numberingSystem: "latn",
    year: "numeric",
    month: "numeric",
    day: "numeric",
    timeZone: current().timeZone,
  }).formatToParts(at);
  const part = (type: Intl.DateTimeFormatPartTypes) => Number(parts.find((p) => p.type === type)?.value);
  return { year: part("year"), month: part("month"), day: part("day") };
}

/** A calendar day as a number that grows by one a day. */
const dayNumber = ({ year, month, day }: ReturnType<typeof dayIn>) => Date.UTC(year, month - 1, day) / 86_400_000;

/** How many midnights ago `iso` was, in the User's time zone: 0 today, 1 yesterday. */
export function daysSince(iso: string, now = new Date()): number {
  return dayNumber(dayIn(now)) - dayNumber(dayIn(new Date(iso)));
}

/** "Today, 14:05", "Yesterday, 18:20", else "20 December, 23:10", for a fact of its own. */
export function dayAndClock(iso: string, now = new Date()): string {
  const days = daysSince(iso, now);
  const day = days === 0 ? "Today" : days === 1 ? "Yesterday" : days === -1 ? "Tomorrow" : shortDay(iso, { now, long: true });
  return `${day}, ${clock(iso)}`;
}

/** "14:05 today", "18:20 yesterday", else "20 December", for after "since" or "until". */
export function clockAndDay(iso: string, now = new Date()): string {
  const days = daysSince(iso, now);
  if (days === 0) return `${clock(iso)} today`;
  if (days === 1) return `${clock(iso)} yesterday`;
  return shortDay(iso, { now, long: true });
}

/** How far the User's time zone is ahead of UTC at `at`, in ms. */
function offsetAt(at: number): number {
  const parts = dateFormat("en-US", {
    calendar: "gregory",
    numberingSystem: "latn",
    hourCycle: "h23",
    year: "numeric",
    month: "numeric",
    day: "numeric",
    hour: "numeric",
    minute: "numeric",
    second: "numeric",
    timeZone: current().timeZone,
  }).formatToParts(new Date(at));
  const part = (type: Intl.DateTimeFormatPartTypes) => Number(parts.find((p) => p.type === type)?.value);
  const wall = Date.UTC(part("year"), part("month") - 1, part("day"), part("hour"), part("minute"), part("second"));
  return wall - Math.floor(at / 1000) * 1000;
}

/** The moment a day starts in the User's time zone, `days` after "2026-11-01". */
export function dayStart(date: string, days = 0): Date {
  const [year, month, day] = date.split("-").map(Number);
  const midnight = Date.UTC(year, month - 1, day + days);
  const start = midnight - offsetAt(midnight - offsetAt(midnight));
  // Where the clocks go forward at midnight, the day starts at 01:00.
  const skipped = dayNumber(dayIn(new Date(start))) < midnight / 86_400_000;
  return new Date(skipped ? start + 3_600_000 : start);
}

/** The day it is now in the User's time zone: "2026-11-01". */
export function today(now = new Date()): string {
  return new Date(dayNumber(dayIn(now)) * 86_400_000).toISOString().slice(0, 10);
}
