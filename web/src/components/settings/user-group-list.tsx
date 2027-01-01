// The User groups list's state in its URL, and what of the User groups it
// shows (#1340). The server sends them all at once, as it does the Users
// (`user-list.tsx`), so the filter and the sorts are here.

import { Link } from "@tanstack/react-router";
import { type ColumnChoice, EmptyValue, type ListColumn, NumberCell, TextCell, TitleCell } from "kumimono";

import type { SortOrder, UserGroup } from "@/client";
import { kitSorts } from "@/components/browse/list-parts";
import type { SortChoice, SortOptions } from "@/components/browse/sort";
import { count, someNames } from "@/components/settings/user-groups";

const sortNames = ["name", "members", "collections", "provider_group"] as const;
export type UserGroupSort = (typeof sortNames)[number];

export type UserGroupsSearch = {
  /** Text in the name, a member's, a Collection's or the provider's group's. */
  q?: string;
  sort?: UserGroupSort;
  order?: SortOrder;
};

export function validateUserGroupsSearch(raw: Record<string, unknown>): UserGroupsSearch {
  return {
    q: typeof raw.q === "string" && raw.q ? raw.q : undefined,
    sort: sortNames.find((one) => one === raw.sort),
    order: raw.order === "asc" || raw.order === "desc" ? raw.order : undefined,
  };
}

/** `provider` is its name, on a server that has one: only there is there a column for its groups. */
export const userGroupSorts = (provider: string | undefined): SortOptions<UserGroupSort> => ({
  options: [
    { sort: "name", order: "asc", label: "Name, A–Z" },
    { sort: "name", order: "desc", label: "Name, Z–A" },
    { sort: "members", order: "desc", label: "Members, most first" },
    { sort: "members", order: "asc", label: "Members, fewest first" },
    { sort: "collections", order: "desc", label: "Collections, most first" },
    { sort: "collections", order: "asc", label: "Collections, fewest first" },
    ...(provider
      ? ([
          { sort: "provider_group", order: "asc", label: `Group at ${provider}, A–Z` },
          { sort: "provider_group", order: "desc", label: `Group at ${provider}, Z–A` },
        ] as const)
      : []),
  ],
  initial: { sort: "name", order: "asc" },
});

/** The same, as the Kit takes them. */
export const userGroupListSorts = (provider: string | undefined) =>
  kitSorts(
    userGroupSorts(provider),
    { name: "user_group", members: "members", collections: "collections", provider_group: "provider_group" },
    false,
  );

export const userGroupColumnChoices = (provider: string | undefined): ColumnChoice[] => [
  { id: "user_group", label: "User group", alwaysShown: true },
  { id: "members", label: "Members" },
  { id: "collections", label: "Collections" },
  ...(provider ? [{ id: "provider_group", label: `Group at ${provider}` }] : []),
];

/** The User groups a search shows, in its order. */
export function userGroupsShown(
  groups: UserGroup[],
  search: UserGroupsSearch,
  { sort, order }: SortChoice<UserGroupSort>,
): UserGroup[] {
  const text = search.q?.trim().toLowerCase();
  const shown = groups.filter(
    ({ name, members, collections, provider_group }) =>
      !text ||
      [name, provider_group, ...[...members, ...collections].map((one) => one.name)].some((one) =>
        one?.toLowerCase().includes(text),
      ),
  );
  const way = order === "asc" ? 1 : -1;
  return shown.sort((a, b) => {
    const byName = a.name.localeCompare(b.name);
    if (sort === "name") return way * byName;
    if (sort !== "provider_group") return way * (a[sort].length - b[sort].length) || byName;
    const [x, y] = [a.provider_group, b.provider_group];
    // Those without one come last, whichever way it sorts.
    if (!x || !y) return x ? -1 : y ? 1 : byName;
    return way * x.localeCompare(y) || byName;
  });
}

/** `phone` for a phone's rows, which have no headers to say what a value is. */
export function userGroupColumns(provider: string | undefined, phone: boolean): ListColumn<UserGroup>[] {
  const columns: ListColumn<UserGroup>[] = [
    {
      id: "user_group",
      header: "User group",
      phone: "title",
      cell: ({ id, name, provider_group }) => (
        <TitleCell
          // A phone's line of the other values has a dot for one that's empty too.
          detail={phone && provider && provider_group ? `Group at ${provider}: ${provider_group}` : undefined}
          link={<Link to="/settings/user-groups/$id" params={{ id: String(id) }} />}
        >
          {name}
        </TitleCell>
      ),
    },
    {
      id: "members",
      header: "Members",
      width: "fit",
      align: "end",
      phone: "meta",
      cell: ({ members }) =>
        phone ? <TextCell>{count(members.length, "member")}</TextCell> : <NumberCell value={members.length} />,
    },
    {
      id: "collections",
      header: "Collections",
      width: "main",
      phone: "meta",
      cell: ({ collections }) => (
        <TextCell>
          {collections.length ? (
            someNames(collections.map(({ name }) => name))
          ) : phone ? (
            "No Collections"
          ) : (
            <EmptyValue>None</EmptyValue>
          )}
        </TextCell>
      ),
    },
  ];
  if (provider) {
    columns.push({
      id: "provider_group",
      header: `Group at ${provider}`,
      cell: ({ provider_group }) => <TextCell>{provider_group ?? <EmptyValue>None</EmptyValue>}</TextCell>,
    });
  }
  return columns;
}
