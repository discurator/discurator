// The Users list's state in its URL, and what of the Users it shows (#1338).
// The server sends every User at once, so the filters and sorts are here.

import {
  type ColumnChoice,
  type ListColumn,
  type ListFilter,
  StatusCell,
  TextCell,
  Time,
  TimeCell,
  TitleCell,
  ToneText,
} from "kumimono";
import { Link } from "@tanstack/react-router";
import { UserCheck, UserX } from "lucide-react";

import type { ManagedUser, SignInOptions, SortOrder } from "@/client";
import { kitSorts } from "@/components/browse/list-parts";
import type { SortChoice, SortOptions } from "@/components/browse/sort";
import { hasExpired, waysIn } from "@/components/settings/users";
import type { UserNames } from "@/lib/user-names";

const sources = ["password", "provider"] as const;
const roles = ["administrator", "user"] as const;
const states = ["active", "disabled"] as const;
const sortNames = ["name", "username", "source", "role", "state", "last_sign_in"] as const;

type Source = (typeof sources)[number];
type Role = (typeof roles)[number];
type State = (typeof states)[number];
export type UserSort = (typeof sortNames)[number];

export type UsersSearch = {
  /** Text in the name, the username or the email address. */
  q?: string;
  source?: Source[];
  role?: Role[];
  state?: State[];
  sort?: UserSort;
  order?: SortOrder;
};

/** The values of `known` a URL's parameter names, or nothing when that's none of them. */
function among<T extends string>(raw: unknown, known: readonly T[]): T[] | undefined {
  const given: unknown[] = Array.isArray(raw) ? raw : [raw];
  const kept = known.filter((one) => given.includes(one));
  return kept.length ? kept : undefined;
}

export function validateUsersSearch(raw: Record<string, unknown>): UsersSearch {
  return {
    q: typeof raw.q === "string" && raw.q ? raw.q : undefined,
    source: among(raw.source, sources),
    role: among(raw.role, roles),
    state: among(raw.state, states),
    sort: among(raw.sort, sortNames)?.[0],
    order: raw.order === "asc" || raw.order === "desc" ? raw.order : undefined,
  };
}

export const userSorts: SortOptions<UserSort> = {
  options: [
    { sort: "name", order: "asc", label: "Name, A–Z" },
    { sort: "name", order: "desc", label: "Name, Z–A" },
    { sort: "username", order: "asc", label: "Username, A–Z" },
    { sort: "username", order: "desc", label: "Username, Z–A" },
    { sort: "source", order: "asc", label: "Source, A–Z" },
    { sort: "source", order: "desc", label: "Source, Z–A" },
    { sort: "role", order: "asc", label: "Role, Administrators first" },
    { sort: "role", order: "desc", label: "Role, Administrators last" },
    { sort: "state", order: "asc", label: "State, active first" },
    { sort: "state", order: "desc", label: "State, disabled first" },
    { sort: "last_sign_in", order: "desc", label: "Last sign-in, newest first" },
    { sort: "last_sign_in", order: "asc", label: "Last sign-in, oldest first" },
  ],
  initial: { sort: "name", order: "asc" },
};

/** The same, as the Kit takes them. */
export const userListSorts = kitSorts(
  userSorts,
  { name: "user", username: "user", source: "source", role: "role", state: "state", last_sign_in: "last_sign_in" },
  false,
);

export const userColumnChoices: ColumnChoice[] = [
  { id: "user", label: "User", alwaysShown: true },
  { id: "source", label: "Source" },
  { id: "role", label: "Role" },
  { id: "state", label: "State" },
  { id: "last_sign_in", label: "Last sign-in" },
];

const sourcesOf = (user: ManagedUser): Source[] => [
  ...(user.password ? (["password"] as const) : []),
  ...(user.identity_provider ? (["provider"] as const) : []),
];
const roleOf = (user: ManagedUser): Role => (user.is_admin ? "administrator" : "user");
const stateOf = (user: ManagedUser): State => (user.disabled_at ? "disabled" : "active");

/** The Users a search shows, in its order. */
export function usersShown(
  users: ManagedUser[],
  search: UsersSearch,
  { sort, order }: SortChoice<UserSort>,
  options: SignInOptions | undefined,
): ManagedUser[] {
  const text = search.q?.trim().toLowerCase();
  const shown = users.filter(
    (user) =>
      (!text || [user.name, user.username, user.email].some((one) => one?.toLowerCase().includes(text))) &&
      (!search.source || sourcesOf(user).some((one) => search.source?.includes(one))) &&
      (!search.role || search.role.includes(roleOf(user))) &&
      (!search.state || search.state.includes(stateOf(user))),
  );
  const keys: Record<UserSort, (user: ManagedUser) => string | null> = {
    name: (user) => user.name,
    username: (user) => user.username ?? null,
    source: (user) => waysIn(user, options),
    role: roleOf,
    state: stateOf,
    last_sign_in: (user) => user.last_sign_in_at ?? null,
  };
  const key = keys[sort];
  const way = order === "asc" ? 1 : -1;
  return shown.sort((a, b) => {
    const [x, y] = [key(a), key(b)];
    // What there is none of comes last, whichever way it sorts.
    if (x === null || y === null) return x === y ? a.name.localeCompare(b.name) : x === null ? 1 : -1;
    return way * x.localeCompare(y) || a.name.localeCompare(b.name);
  });
}

/** The Filters button's sections, each choice with how many Users it has. */
export function userFilters(
  users: ManagedUser[],
  search: UsersSearch,
  provider: string,
  update: (patch: Partial<UsersSearch>) => void,
): ListFilter[] {
  const count = (which: (user: ManagedUser) => boolean) => users.filter(which).length;
  return [
    {
      id: "source",
      type: "multiple",
      label: "Source",
      options: [
        { value: "password", label: "Password", count: count((user) => !!user.password) },
        { value: "provider", label: provider, count: count((user) => user.identity_provider) },
      ],
      value: search.source ?? [],
      onValueChange: (picked) => update({ source: among(picked, sources) }),
    },
    {
      id: "role",
      type: "multiple",
      label: "Role",
      options: [
        { value: "administrator", label: "Administrator", count: count((user) => user.is_admin) },
        { value: "user", label: "User", count: count((user) => !user.is_admin) },
      ],
      value: search.role ?? [],
      onValueChange: (picked) => update({ role: among(picked, roles) }),
    },
    {
      id: "state",
      type: "multiple",
      label: "State",
      options: [
        { value: "active", label: "Active", count: count((user) => !user.disabled_at) },
        { value: "disabled", label: "Disabled", count: count((user) => !!user.disabled_at) },
      ],
      value: search.state ?? [],
      onValueChange: (picked) => update({ state: among(picked, states) }),
    },
  ];
}

/** `phone` for a phone's rows, which have no headers to say what a value is. */
export function userColumns(
  me: number | undefined,
  options: SignInOptions | undefined,
  phone: boolean,
  { nameOf, otherName }: UserNames,
): ListColumn<ManagedUser>[] {
  return [
    {
      id: "user",
      header: "User",
      phone: "title",
      cell: (user) => (
        <TitleCell
          detail={[otherName(user), user.id === me && "you"].filter(Boolean).join(" · ") || undefined}
          link={<Link to="/settings/users/$id" params={{ id: String(user.id) }} />}
        >
          {nameOf(user)}
        </TitleCell>
      ),
    },
    {
      id: "source",
      header: "Source",
      phone: "meta",
      cell: (user) => (
        <TextCell
          detail={
            hasExpired(user) && !user.disabled_at ? <ToneText tone="warning">Password expired</ToneText> : undefined
          }
        >
          {waysIn(user, options)}
        </TextCell>
      ),
    },
    {
      id: "role",
      header: "Role",
      width: "fit",
      phone: "status",
      cell: (user) => (user.is_admin ? <TextCell>Administrator</TextCell> : phone ? null : <TextCell>User</TextCell>),
    },
    {
      id: "state",
      header: "State",
      width: "fit",
      phone: "status",
      cell: (user) =>
        user.disabled_at ? (
          <StatusCell tone="warning" icon={UserX}>
            Disabled
          </StatusCell>
        ) : (
          <StatusCell tone="success" icon={UserCheck}>
            Active
          </StatusCell>
        ),
    },
    {
      id: "last_sign_in",
      header: "Last sign-in",
      width: "fit",
      phone: "meta",
      cell: (user) =>
        !phone ? (
          <TimeCell value={user.last_sign_in_at} display="relative" empty="Never" />
        ) : user.last_sign_in_at ? (
          <TextCell>
            Signed in <Time value={user.last_sign_in_at} display="relative" />
          </TextCell>
        ) : (
          <TextCell>Never signed in</TextCell>
        ),
    },
  ];
}
