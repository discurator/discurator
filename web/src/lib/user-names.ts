// How Users are named (#1427): by full name, username or both, as the
// signed-in User chose in Settings › Preferences. The Kit's `UserName` and
// `useFormatUserName` write the name; this adds what our lists and sentences
// need around it. Every User the app shows is named through one of these,
// never by `name` alone.

import { type NamedUser, useFormatUserName } from "kumimono";
import { useMemo } from "react";

/** Writes a User as text, by the name the signed-in User chose to see. */
export type NameOf = (user: NamedUser) => string;

/** Something a User started, as the server names them: `started_by` is null once they're gone. */
type Started = { started_by?: string | null; started_by_username?: string | null };

export type UserNames = {
  nameOf: NameOf;
  /** The name that the choice leaves out, for the line under it. None with Both, or for a User with only one. */
  otherName: (user: NamedUser) => string | undefined;
  /** In the order of the names that show: the server's is by full name. */
  byName: <T extends NamedUser>(users: readonly T[]) => T[];
  /** Who started it. */
  startedBy: (run: Started) => string | undefined;
};

export function useUserNames(): UserNames {
  const nameOf = useFormatUserName();
  return useMemo(
    () => ({
      nameOf,
      otherName: (user) => {
        const shown = nameOf(user);
        if (shown === user.name) return user.username && user.username !== shown ? user.username : undefined;
        return shown === user.username ? (user.name ?? undefined) : undefined;
      },
      byName: (users) => [...users].sort((a, b) => nameOf(a).localeCompare(nameOf(b))),
      startedBy: ({ started_by: name, started_by_username: username }) =>
        name ? nameOf({ name, username }) : undefined,
    }),
    [nameOf],
  );
}

/** Both names of a User, so that a picker finds them by either, whichever shows. */
export const nameKeywords = ({ name, username }: NamedUser): string[] =>
  [name, username].filter((one): one is string => !!one);
