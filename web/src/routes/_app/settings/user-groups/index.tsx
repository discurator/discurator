import { useQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { Button, ListToolbar, ListView, SectionHeading, useIsPhone } from "kumimono";
import { Plus, Users } from "lucide-react";
import { useCallback, useMemo, useState } from "react";

import type { UserGroup } from "@/client";
import { listUserGroupsOptions } from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { loadError, NoneMatch, sortId, sortOf } from "@/components/browse/list-parts";
import { effectiveSort } from "@/components/browse/sort";
import {
  userGroupColumnChoices,
  userGroupColumns,
  userGroupListSorts,
  type UserGroupSort,
  userGroupSorts,
  type UserGroupsSearch,
  userGroupsShown,
  validateUserGroupsSearch,
} from "@/components/settings/user-group-list";
import { NameDialog, useProvider, useUserGroupActions, UserGroupMenuItems } from "@/components/settings/user-groups";
import { EmptyState } from "@/components/states";
import { useIsAdmin } from "@/lib/admin";
import { restoreListView, useListView, useRememberSearch } from "@/lib/list-views";

// The User groups, for an Administrator (#1340): who is in each and what is
// shared with it. Nothing leads anyone else here, as with the Users.
export const Route = createFileRoute("/_app/settings/user-groups/")({
  validateSearch: validateUserGroupsSearch,
  // Opened with no parameters: the User's saved sort (#384).
  beforeLoad: (load) => restoreListView(load, "user_groups", "/settings/user-groups", validateUserGroupsSearch),
  component: Page,
});

const about = "Users to share Collections with together. A User group gives access to Collections and nothing else.";

function Page() {
  return useIsAdmin() ? (
    <UserGroups />
  ) : (
    <>
      <SectionHeading title="User groups" description={about} />
      <AdminNotice>Only an Administrator can see and manage User groups.</AdminNotice>
    </>
  );
}

const none: UserGroup[] = [];

function UserGroups() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const phone = useIsPhone();
  const provider = useProvider();
  const list = useQuery(listUserGroupsOptions());
  const listView = useListView("user_groups");
  useRememberSearch(listView, search);
  const [adding, setAdding] = useState(false);
  const groups = list.data ?? none;
  const actions = useUserGroupActions(groups);
  const update = useCallback(
    (patch: Partial<UserGroupsSearch>) =>
      void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: "q" in patch }),
    [navigate],
  );
  const sorts = useMemo(() => userGroupListSorts(provider), [provider]);
  const columns = useMemo(() => userGroupColumns(provider, phone), [provider, phone]);
  const sort = effectiveSort(userGroupSorts(provider), search.sort, search.order, false);
  const onSort = (id: string) => update(sortOf<UserGroupSort>(id));
  const reset = () => update({ q: undefined });
  const add = (
    <Button icon={Plus} onClick={() => setAdding(true)}>
      New User group
    </Button>
  );
  const empty = list.data?.length === 0;
  return (
    <>
      <SectionHeading title="User groups" description={about} actions={list.data?.length ? add : undefined} />
      {empty ? (
        <EmptyState icon={Users} title="No User groups yet" actions={add}>
          Make one to share a Collection with several Users at once, such as your family.
        </EmptyState>
      ) : (
        <>
          <ListToolbar
            search={{
              value: search.q ?? "",
              onValueChange: (q) => update({ q: q || undefined }),
              label: "Filter User groups",
              placeholder: "Filter names, members, Collections…",
            }}
            columns={{
              choices: userGroupColumnChoices(provider),
              hidden: listView.hidden,
              onHiddenChange: listView.setHidden,
            }}
            sort={{ sorts, value: sortId(sort), onValueChange: onSort }}
          />
          <ListView<UserGroup>
            label="User groups"
            columns={columns}
            rows={userGroupsShown(groups, search, sort)}
            getRowId={(group) => String(group.id)}
            getRowLabel={(group) => group.name}
            // What the User hides is the table's columns.
            hiddenColumns={phone ? undefined : listView.hidden}
            sorts={sorts}
            sort={sortId(sort)}
            onSortChange={onSort}
            actions={(group) => ({ menu: <UserGroupMenuItems group={group} actions={actions} /> })}
            loading={list.isPending}
            error={list.isError ? loadError("the User groups", list.error, () => void list.refetch()) : undefined}
            empty={<NoneMatch what="User groups" onReset={reset} />}
          />
        </>
      )}
      {actions.dialogs}
      <NameDialog
        open={adding}
        onClose={() => setAdding(false)}
        onDone={({ id }) => void navigate({ to: "/settings/user-groups/$id", params: { id: String(id) } })}
      />
    </>
  );
}
