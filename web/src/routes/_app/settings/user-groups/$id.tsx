import { useMutation, useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, notFound, useNavigate } from "@tanstack/react-router";
import {
  Badge,
  Button,
  Card,
  EditCard,
  EditCards,
  EditForm,
  EmptyLine,
  EmptyValue,
  Fact,
  Facts,
  ItemRow,
  ItemRows,
  Notice,
  ObjectHeader,
  ObjectHeaderSkeleton,
  SearchMenu,
  toast,
} from "kumimono";
import { Layers, LogIn, Pencil, Plus, Trash2, User, Users } from "lucide-react";
import { useState } from "react";

import type { UserGroup, UserGroupMember } from "@/client";
import {
  addUserGroupMemberMutation,
  getUserGroupOptions,
  listUsersOptions,
  meOptions,
  updateUserGroupMutation,
} from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { LeaveGuard } from "@/components/leave-guard";
import {
  count,
  ProviderGroupField,
  RemoveMemberDialog,
  useProvider,
  useRefreshUserGroups,
  useUserGroupActions,
} from "@/components/settings/user-groups";
import { usePageName } from "@/components/shell/page-slots";
import { ErrorAlert } from "@/components/states";
import { useIsAdmin } from "@/lib/admin";
import { errorCode, errorMessage } from "@/lib/format";
import { nameKeywords, useUserNames } from "@/lib/user-names";

// A User group, for an Administrator (#1340): who is in it, where they come
// from and what is shared with it.
export const Route = createFileRoute("/_app/settings/user-groups/$id")({
  staticData: {
    title: "User group",
    parent: { title: "User groups", to: "/settings/user-groups", parent: { title: "Settings", to: "/settings" } },
  },
  params: {
    parse: ({ id }) => {
      if (!/^\d+$/.test(id)) throw notFound();
      return { id };
    },
  },
  component: Page,
});

function Page() {
  const { id } = Route.useParams();
  const admin = useIsAdmin();
  const group = useQuery({ ...getUserGroupOptions({ path: { id: Number(id) } }), enabled: admin });
  usePageName(group.data?.name);
  if (!admin) return <AdminNotice>Only an Administrator can see and manage User groups.</AdminNotice>;
  if (group.isPending) return <ObjectHeaderSkeleton />;
  if (group.isError) {
    return errorCode(group.error) === "not_found" ? (
      <ErrorAlert title="There's no such User group">It may have been deleted.</ErrorAlert>
    ) : (
      <ErrorAlert title="Couldn't load the User group" onRetry={() => void group.refetch()}>
        {errorMessage(group.error)}
      </ErrorAlert>
    );
  }
  return <GroupPage key={id} group={group.data} />;
}

function GroupPage({ group }: { group: UserGroup }) {
  const { nameOf } = useUserNames();
  const provider = useProvider();
  return (
    <>
      <GroupHeader group={group} />
      <MembersCard group={group} />
      {provider && <ProviderCard group={group} provider={provider} />}
      <Card
        title="Collections"
        icon={Layers}
        description="Shared with everyone in it."
        flush={group.collections.length > 0}
      >
        {group.collections.length ? (
          <ItemRows label="Collections">
            {group.collections.map(({ id, name, owner }) => (
              <ItemRow
                key={id}
                title={name}
                description={`Owned by ${nameOf(owner)}`}
                link={<Link to="/collections/$id" params={{ id }} />}
              />
            ))}
          </ItemRows>
        ) : (
          <EmptyLine>None yet. A Collection&apos;s owner shares it in its settings.</EmptyLine>
        )}
      </Card>
    </>
  );
}

function GroupHeader({ group }: { group: UserGroup }) {
  const navigate = useNavigate();
  const actions = useUserGroupActions([group], () => void navigate({ to: "/settings/user-groups" }));
  return (
    <>
      <ObjectHeader
        eyebrow="User group"
        title={group.name}
        summary={[count(group.members.length, "member"), count(group.collections.length, "Collection")]}
        actions={
          <>
            <Button icon={Pencil} onClick={() => actions.ask("rename", group)}>
              Rename
            </Button>
            <Button variant="danger-subtle" icon={Trash2} onClick={() => actions.ask("delete", group)}>
              Delete
            </Button>
          </>
        }
      />
      {actions.dialogs}
    </>
  );
}

function MembersCard({ group }: { group: UserGroup }) {
  const me = useQuery(meOptions()).data;
  const provider = useProvider() ?? "single sign-on";
  const { nameOf, otherName, byName } = useUserNames();
  const [removing, setRemoving] = useState<UserGroupMember>();
  const how = ({ by_hand, from_provider }: UserGroupMember) => {
    if (!from_provider) return undefined;
    return by_hand ? `Added here, and from ${provider}` : `From ${provider}`;
  };
  return (
    <>
      <Card
        title="Members"
        icon={Users}
        flush={group.members.length > 0}
        actions={<AddUser group={group} provider={provider} />}
      >
        {group.members.length ? (
          <ItemRows label="Members">
            {byName(group.members).map((member) => (
              <ItemRow
                key={member.id}
                icon={User}
                title={nameOf(member)}
                badges={member.id === me?.id ? <Badge>You</Badge> : undefined}
                description={[otherName(member), how(member)].filter(Boolean).join(" · ") || undefined}
                onRemove={member.by_hand ? () => setRemoving(member) : undefined}
              />
            ))}
          </ItemRows>
        ) : (
          <EmptyLine>No Users in it yet.</EmptyLine>
        )}
      </Card>
      <RemoveMemberDialog
        group={group}
        member={removing}
        self={removing?.id === me?.id}
        onClose={() => setRemoving(undefined)}
      />
    </>
  );
}

function AddUser({ group, provider }: { group: UserGroup; provider: string }) {
  const [open, setOpen] = useState(false);
  const users = useQuery({ ...listUsersOptions(), enabled: open });
  const { nameOf, byName } = useUserNames();
  const refresh = useRefreshUserGroups();
  const add = useMutation({
    ...addUserGroupMemberMutation(),
    onError: (error) => toast.danger("Couldn't add them", { description: errorMessage(error) }),
    onSettled: refresh,
  });
  const members = new Map(group.members.map((member) => [member.id, member]));
  return (
    <SearchMenu
      trigger={
        <Button size="sm" icon={Plus} busy={add.isPending}>
          Add User
        </Button>
      }
      label={`Add a User to ${group.name}`}
      placeholder="Find a User"
      align="end"
      open={open}
      onOpenChange={setOpen}
      loading={users.isPending}
      error={users.isError ? "Couldn't load the Users." : undefined}
      onRetry={() => void users.refetch()}
      groups={[
        {
          items: byName(users.data ?? []).map((user) => {
            const { id } = user;
            const name = nameOf(user);
            const member = members.get(id);
            return {
              value: String(id),
              label: name,
              keywords: nameKeywords(user),
              icon: User,
              detail: member?.by_hand ? "A member" : member ? `A member through ${provider}` : undefined,
              disabled: member?.by_hand,
              onSelect: () =>
                add.mutate(
                  { path: { id: group.id, user_id: id } },
                  { onSuccess: () => toast.success(`Added ${name} to ${group.name}`) },
                ),
            };
          }),
        },
      ]}
    />
  );
}

/** Which of the provider's groups its members come from, beside those added here. */
function ProviderCard({ group, provider }: { group: UserGroup; provider: string }) {
  const [dirty, setDirty] = useState(false);
  return (
    <EditCards back={group.name} onEditingChange={(editing) => setDirty(!!editing?.dirty)}>
      <LeaveGuard dirty={dirty} name={group.name} />
      <EditCard
        title="From single sign-on"
        icon={LogIn}
        description={`Everyone in one of ${provider}'s groups is a member too. A change there counts from a User's next sign-in.`}
        editor={(close) => <ProviderEditor group={group} provider={provider} done={close} />}
      >
        <Facts layout="above">
          <Fact label={`Group at ${provider}`}>{group.provider_group ?? <EmptyValue>None</EmptyValue>}</Fact>
        </Facts>
      </EditCard>
    </EditCards>
  );
}

function ProviderEditor({ group, provider, done }: { group: UserGroup; provider: string; done: () => void }) {
  const [typed, setTyped] = useState(group.provider_group ?? "");
  const refresh = useRefreshUserGroups();
  const save = useMutation({
    ...updateUserGroupMutation(),
    onSuccess: ({ provider_group }) => {
      toast.success(provider_group ? `Members now come from ${provider_group} too` : "Members are only those added here");
      done();
    },
    onSettled: refresh,
  });
  const name = typed.trim();
  return (
    <EditForm
      dirty={name !== (group.provider_group ?? "")}
      busy={save.isPending}
      notice={save.isError ? <Notice tone="danger">{errorMessage(save.error)}</Notice> : undefined}
      onSubmit={() => save.mutate({ path: { id: group.id }, body: { provider_group: name || null } })}
    >
      <ProviderGroupField provider={provider} group={group} value={typed} onValueChange={setTyped} />
    </EditForm>
  );
}
