// The User's preferences for how the app reads (#1156): the theme, the
// accent, how Users are named, how times read, the time zone, the formats of
// dates, numbers and times of day, and rows per page. They are kept on the server
// (`preferences` of `GET /api/me`), so they follow the User to every
// browser. Kumimono's `ThemeProvider` applies them (`PreferredTheme`,
// components/preferred-theme.tsx) and keeps a copy in this browser, which the
// `kumimono()` Vite plugin's script reads before the first paint and which
// shows until `me` has loaded.
//
// Until 1.9 the theme and the times were kept in the browser only. A choice
// left there from before shows, and is saved to the account
// (`useKeepBrowserChoices`), unless the account has one of its own.

import { MutationObserver, type QueryClient, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  type AppearancePreferences,
  type AppearanceStorage,
  localStorageAdapter,
  type Preferences,
  type SavedPreferences,
  toast,
} from "kumimono";
import { useCallback, useEffect, useSyncExternalStore } from "react";

import type { Accent, User, UserNames, UserPreferences, UserPreferencesUpdate } from "@/client";
import { meOptions, meQueryKey, updatePreferencesMutation } from "@/client/@tanstack/react-query.gen";
import { appearanceStorageKey } from "@/lib/appearance-key";

/** The fields of the server's preferences that the Kit's are saved in. */
type Change = Pick<
  UserPreferencesUpdate,
  "theme" | "accent" | "user_names" | "time_display" | "time_zone" | "format_locale" | "time_locale" | "page_size"
>;

/** The browser's copy. `account`: it is of what the account says, not a choice from before 1.9. */
type Copy = Partial<AppearancePreferences> & { account?: boolean };

const local = localStorageAdapter(appearanceStorageKey);

/**
 * What this browser chose before 1.9 and no account has yet. The defaults
 * are left out: the old copy held them beside any choice, chosen or not.
 */
function fromBefore(): Change {
  const copy = local.load() as Copy | undefined;
  if (!copy || copy.account) return {};
  return {
    ...((copy.mode === "light" || copy.mode === "system") && { theme: copy.mode }),
    ...(copy.timeDisplay === "absolute" && { time_display: copy.timeDisplay }),
  };
}

// Read before anything renders, since `ThemeProvider` writes the copy again.
let unkept: Change = fromBefore();

/** The part of `unkept` that the account has no choice of its own for. */
function missingFrom(preferences: UserPreferences): Change {
  return Object.fromEntries(
    Object.entries(unkept).filter(([field]) => preferences[field as keyof UserPreferences] == null),
  );
}

function saveCopy(preferences: Partial<AppearancePreferences>) {
  const copy: Copy = { ...preferences, account: Object.keys(unkept).length === 0 };
  // The adapter writes the whole value, `account` too.
  local.save(copy as AppearancePreferences);
}

/** Where `ThemeProvider` keeps its copy: in this browser. */
export const browserCopy: AppearanceStorage = { ...local, save: saveCopy };

/** The Kit's words for how Users are named, and the server's. */
const userNames = { full: "full_name", username: "username", both: "both" } as const satisfies Record<
  Preferences["names"],
  UserNames
>;

/** The server's preferences, in the Kit's terms. */
export function savedPreferences(preferences: UserPreferences): SavedPreferences {
  const saved = { ...preferences, ...missingFrom(preferences) };
  return {
    mode: saved.theme,
    accent: saved.accent,
    names: saved.user_names === "full_name" ? "full" : saved.user_names,
    timeDisplay: saved.time_display,
    timeZone: saved.time_zone,
    formatLocale: saved.format_locale,
    timeLocale: saved.time_locale,
    rowsPerPage: saved.page_size,
  };
}

/** A change the User made in the Kit's terms, in the server's: `null` is a value to save. */
function changeOf(change: Partial<Preferences>): Change {
  const out: Change = {};
  if (change.mode !== undefined) out.theme = change.mode;
  if (change.accent !== undefined) out.accent = change.accent as Accent;
  if (change.names !== undefined) out.user_names = userNames[change.names];
  if (change.timeDisplay !== undefined) out.time_display = change.timeDisplay;
  if (change.timeZone !== undefined) out.time_zone = change.timeZone;
  if (change.formatLocale !== undefined) out.format_locale = change.formatLocale;
  if (change.timeLocale !== undefined) out.time_locale = change.timeLocale;
  if (change.rowsPerPage !== undefined) out.page_size = change.rowsPerPage;
  return out;
}

function put(queryClient: QueryClient, next: (preferences: UserPreferences) => UserPreferences) {
  queryClient.setQueryData<User>(meQueryKey(), (me) => me && { ...me, preferences: next(me.preferences) });
}

/** Saves made and not yet answered. */
let unanswered = 0;

/** Save `change`, after the saves made before it. */
async function save(queryClient: QueryClient, change: Change) {
  unanswered += 1;
  try {
    // Through the MutationCache, so a 401 still ends the session.
    const saved = await new MutationObserver(queryClient, {
      ...updatePreferencesMutation(),
      // One at a time, in the order they were made.
      scope: { id: "preferences" },
      // `keepalive`: one made just before leaving the page still lands.
    }).mutate({ body: change, keepalive: true });
    // Only the last one's answer has every choice made since. How the lists
    // look is saved apart (lib/list-views.ts), so its answer isn't this one.
    if (unanswered === 1) {
      put(queryClient, ({ list_views }) => ({ ...saved, list_views }));
      // A `me` still on its way may be from before the save, and would bring
      // back what was there then (#1397): ask again in its place.
      void queryClient.refetchQueries({ queryKey: meQueryKey(), fetchStatus: "fetching" });
    }
  } finally {
    unanswered -= 1;
  }
}

/** Show the User's choice at once, and save it; put it back if that fails. */
export function choose(queryClient: QueryClient, chosen: Partial<Preferences>) {
  const before = queryClient.getQueryData<User>(meQueryKey())?.preferences;
  const change = changeOf(chosen);
  const fields = Object.keys(change) as (keyof Change)[];
  if (!before || fields.length === 0) return;
  // A `me` already on its way would bring back what was chosen before.
  void queryClient.cancelQueries({ queryKey: meQueryKey() });
  put(queryClient, (now) => ({ ...now, ...change }) as UserPreferences);
  save(queryClient, change).catch(() => {
    // Not a field chosen again since.
    put(queryClient, (now) => ({
      ...now,
      ...Object.fromEntries(fields.filter((field) => now[field] === change[field]).map((field) => [field, before[field]])),
    }));
    toast.danger("Couldn't save your preferences");
    if (unanswered === 0) void queryClient.invalidateQueries({ queryKey: meQueryKey() });
  });
}

/**
 * The signed-in User's preferences in the Kit's terms, now and whenever they
 * change; `undefined` before sign-in and while `me` loads. It loads nothing
 * itself, and follows the cache rather than a query, which wouldn't hear of
 * the next sign-in once the cache is cleared.
 */
export function useSavedPreferences(): SavedPreferences | undefined {
  const queryClient = useQueryClient();
  const me = useSyncExternalStore(
    useCallback((changed: () => void) => queryClient.getQueryCache().subscribe(changed), [queryClient]),
    () => queryClient.getQueryData<User>(meQueryKey()),
  );
  return me && savedPreferences(me.preferences);
}

/**
 * Once signed in: save to the account what this browser chose before 1.9, for
 * what the account has no choice of. If it doesn't get through, the choice
 * still shows, and the next page load tries again.
 */
export function useKeepBrowserChoices() {
  const queryClient = useQueryClient();
  const preferences = useQuery(meOptions()).data?.preferences;
  useEffect(() => {
    if (!preferences || keeping || Object.keys(unkept).length === 0) return;
    const kept = () => {
      unkept = {};
      saveCopy(local.load() ?? {});
    };
    const missing = missingFrom(preferences);
    if (Object.keys(missing).length === 0) return kept();
    keeping = true;
    save(queryClient, missing).then(kept, () => undefined);
  }, [preferences, queryClient]);
}

/** Whether this page has tried to save what the browser chose. */
let keeping = false;

/**
 * Leave nothing of the User in this browser for whoever is next. Before
 * `queryClient.clear()`: from then on the browser's copy applies.
 */
export function forgetPreferences() {
  unkept = {};
  localStorage.removeItem(appearanceStorageKey);
}
