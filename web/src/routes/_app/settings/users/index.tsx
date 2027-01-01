import { useQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { Button, ListToolbar, ListView, SectionHeading, useIsPhone } from "kumimono";
import { Plus } from "lucide-react";
import { useCallback, useMemo, useState } from "react";

import type { ManagedUser, SignInOptions } from "@/client";
import { listManagedUsersOptions, meOptions } from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { loadError, NoneMatch, sortId, sortOf } from "@/components/browse/list-parts";
import { effectiveSort } from "@/components/browse/sort";
import { useUserActions, UserMenuItems } from "@/components/settings/user-actions";
import { NewUserDialog } from "@/components/settings/user-dialogs";
import {
  userColumnChoices,
  userColumns,
  userFilters,
  userListSorts,
  type UserSort,
  userSorts,
  type UsersSearch,
  usersShown,
  validateUsersSearch,
} from "@/components/settings/user-list";
import { providerName, refusalsOf, useSignInOptions } from "@/components/settings/users";
import { useIsAdmin } from "@/lib/admin";
import { restoreListView, useListView, useRememberSearch } from "@/lib/list-views";
import { useUserNames } from "@/lib/user-names";

// The Users, for an Administrator (#1338): who can sign in, how, and who is an
// Administrator. Nothing leads anyone else here.
export const Route = createFileRoute("/_app/settings/users/")({
  validateSearch: validateUsersSearch,
  // Opened with no parameters: the User's saved sort and filters (#384).
  beforeLoad: (load) => restoreListView(load, "users", "/settings/users", validateUsersSearch),
  component: Page,
});

function Page() {
  return useIsAdmin() ? (
    <Users />
  ) : (
    <>
      <SectionHeading title="Users" description="The Users of this server." />
      <AdminNotice>Only an Administrator can see and manage Users.</AdminNotice>
    </>
  );
}

const nobody: ManagedUser[] = [];

function Users() {
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const phone = useIsPhone();
  const list = useQuery(listManagedUsersOptions());
  const me = useQuery(meOptions()).data?.id;
  const options = useSignInOptions();
  const listView = useListView("users");
  useRememberSearch(listView, search);
  const [adding, setAdding] = useState(false);
  const users = list.data ?? nobody;
  const actions = useUserActions(users);
  const update = useCallback(
    (patch: Partial<UsersSearch>) =>
      void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: "q" in patch }),
    [navigate],
  );
  const sort = effectiveSort(userSorts, search.sort, search.order, false);
  const onSort = (id: string) => update(sortOf<UserSort>(id));
  const reset = () => update({ q: undefined, source: undefined, role: undefined, state: undefined });
  const names = useUserNames();
  const columns = useMemo(() => userColumns(me, options, phone, names), [me, options, phone, names]);
  return (
    <>
      <SectionHeading
        title="Users"
        description={howTheyCome(options)}
        actions={
          options?.password ? (
            <Button icon={Plus} onClick={() => setAdding(true)}>
              New User
            </Button>
          ) : undefined
        }
      />
      <ListToolbar
        search={{
          value: search.q ?? "",
          onValueChange: (q) => update({ q: q || undefined }),
          label: "Filter Users",
          placeholder: "Filter names, email addresses…",
        }}
        filters={userFilters(users, search, options?.identity_provider?.name || "Single sign-on", update)}
        onReset={reset}
        columns={{ choices: userColumnChoices, hidden: listView.hidden, onHiddenChange: listView.setHidden }}
        sort={{ sorts: userListSorts, value: sortId(sort), onValueChange: onSort }}
      />
      <ListView<ManagedUser>
        label="Users"
        columns={columns}
        rows={usersShown(users, search, sort, options)}
        getRowId={(user) => String(user.id)}
        getRowLabel={names.nameOf}
        // What the User hides is the table's columns.
        hiddenColumns={phone ? undefined : listView.hidden}
        sorts={userListSorts}
        sort={sortId(sort)}
        onSortChange={onSort}
        actions={(user) => ({
          menu: <UserMenuItems user={user} refusals={refusalsOf(user, me, options, list.data)} actions={actions} />,
        })}
        loading={list.isPending}
        error={list.isError ? loadError("the Users", list.error, () => void list.refetch()) : undefined}
        empty={<NoneMatch what="Users" onReset={reset} />}
      />
      {actions.dialogs}
      <NewUserDialog
        open={adding}
        onOpenChange={setAdding}
        onAdded={(user) => void navigate({ to: "/settings/users/$id", params: { id: String(user.id) } })}
      />
    </>
  );
}

/** Where Users come from on this server. */
function howTheyCome(options: SignInOptions | undefined): string {
  const everyone = "The Users of this server.";
  if (!options) return everyone;
  const byProvider = `the first time they sign in through ${providerName(options)}`;
  if (!options.password) return `${everyone} A new User is added ${byProvider}.`;
  if (!options.identity_provider) return `${everyone} Add each User here, and give them their first password.`;
  return `${everyone} Add a User here to give them a password. Others are added ${byProvider}.`;
}
