// What the User groups' pages share (#1340): their words, and what an
// Administrator does to one: making, renaming and deleting it, and who is in
// it.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Button, Confirm, Dialog, Field, Form, MenuItem, MenuSeparator, Notice, TextField, toast } from "kumimono";
import { Check, Pencil, Trash2 } from "lucide-react";
import { Fragment, type ReactNode, useId, useState } from "react";

import type { ProviderGroup, UserGroup, UserGroupMember } from "@/client";
import {
  createUserGroupMutation,
  deleteUserGroupMutation,
  getSignInOptionsOptions,
  listProviderGroupsOptions,
  removeUserGroupMemberMutation,
  updateUserGroupMutation,
} from "@/client/@tanstack/react-query.gen";
import { nameList } from "@/lib/admin";
import { errorCode, errorMessage } from "@/lib/format";
import { type NameOf, useUserNames } from "@/lib/user-names";

/** "1 member", "3 members". */
export const count = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;

/** "Kim, Noor and Pat", or the first five and how many more. */
export const someNames = (names: string[]) =>
  names.length > 6 ? `${names.slice(0, 5).join(", ")} and ${names.length - 5} more` : nameList(names);

/** The identity provider this server has: its name, or as something a sentence can call it. */
export function useProvider(): string | undefined {
  const provider = useQuery(getSignInOptionsOptions()).data?.identity_provider;
  return provider ? provider.name || "single sign-on" : undefined;
}

/** Ask again for what shows a User group, or what one gives access to. */
export function useRefreshUserGroups() {
  const queryClient = useQueryClient();
  return () => {
    for (const _id of ["listUserGroups", "getUserGroup", "getCollectionSharing"]) {
      void queryClient.invalidateQueries({ queryKey: [{ _id }] });
    }
  };
}

/** Which of the provider's groups a User group's members come from. `group` is the one that has it now, if there is one yet. */
export function ProviderGroupField({
  provider,
  group,
  value,
  onValueChange,
}: {
  provider: string;
  group?: UserGroup;
  value: string;
  onValueChange: (value: string) => void;
}) {
  const seen = useQuery(listProviderGroupsOptions()).data;
  const { nameOf } = useUserNames();
  return (
    <Field label={`Group at ${provider}`} optional hint={outcome(value.trim(), group, seen, nameOf)}>
      <TextField
        value={value}
        maxLength={1000}
        autoComplete="off"
        suggestions={(seen ?? []).map(({ name, users }) => ({ value: name, detail: count(users.length, "User") }))}
        suggestOnFocus
        onValueChange={onValueChange}
      />
    </Field>
  );
}

/** Who naming the provider's group `name` makes a member, or no longer one. */
function outcome(
  name: string,
  group: UserGroup | undefined,
  seen: ProviderGroup[] | undefined,
  nameOf: NameOf,
): string | undefined {
  if (!name) {
    const leaving = group?.members.filter((member) => !member.by_hand).map(nameOf) ?? [];
    if (leaving.length) return `Without one, ${someNames(leaving)} ${leaving.length === 1 ? "stops" : "stop"} being a member.`;
    // The page's card says the first of it itself.
    return `${group ? "" : "Everyone in it is a member too. "}Pick one that sign-ins have named, or type its name.`;
  }
  if (!seen) return undefined;
  const users = seen.find((one) => one.name === name)?.users.map(nameOf) ?? [];
  return users.length
    ? `${someNames(users)} ${users.length === 1 ? "was" : "were"} in it at their last sign-in.`
    : "No User was in it at their last sign-in. One who is now joins at their next.";
}

/** Asks for a User group's name: another for `group`, or a new one's, with the provider's group it takes its members from. */
export function NameDialog({
  group,
  open,
  onClose,
  onDone,
}: {
  group?: UserGroup;
  open: boolean;
  onClose: () => void;
  onDone?: (group: UserGroup) => void;
}) {
  const form = useId();
  const [typed, setTyped] = useState<string>();
  const [providerGroup, setProviderGroup] = useState("");
  const provider = useProvider();
  const refresh = useRefreshUserGroups();
  const done = (saved: UserGroup) => {
    if (group) toast.success(`Renamed to ${saved.name}`);
    close();
    onDone?.(saved);
  };
  const create = useMutation({ ...createUserGroupMutation(), onSuccess: done, onSettled: refresh });
  const rename = useMutation({ ...updateUserGroupMutation(), onSuccess: done, onSettled: refresh });
  const saving = group ? rename : create;
  const close = () => {
    onClose();
    setTimeout(() => {
      setTyped(undefined);
      setProviderGroup("");
      create.reset();
      rename.reset();
    }, 200);
  };
  const name = typed ?? group?.name ?? "";
  const dirty = name !== (group?.name ?? "") || !!providerGroup;
  const taken = errorCode(saving.error) === "conflict";
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && close()}
      title={group ? `Rename ${group.name}` : "New User group"}
      description={group ? undefined : "Users to share Collections with together. You add them next."}
      dirty={dirty}
      discardName={group ? "the new name" : "the new User group"}
      notice={saving.isError && !taken ? <Notice tone="danger">{errorMessage(saving.error)}</Notice> : undefined}
      action={
        <Button
          icon={group ? Check : "add"}
          variant="primary"
          type="submit"
          form={form}
          busy={saving.isPending}
          disabled={!!group && !dirty}
        >
          {group ? "Rename" : "Create User group"}
        </Button>
      }
    >
      <Form
        id={form}
        dirty={dirty}
        onSubmit={() => {
          const body = { name: name.trim() };
          if (group) rename.mutate({ path: { id: group.id }, body });
          else create.mutate({ body: { ...body, provider_group: providerGroup.trim() || null } });
        }}
      >
        <Field
          label="Name"
          error={taken ? errorMessage(saving.error) : name.trim() ? undefined : "Give it a name."}
          live={taken}
        >
          <TextField
            value={name}
            maxLength={200}
            placeholder={group ? undefined : "Family"}
            autoComplete="off"
            onValueChange={(value) => {
              create.reset();
              rename.reset();
              setTyped(value);
            }}
          />
        </Field>
        {!group && provider && (
          <ProviderGroupField
            provider={provider}
            value={providerGroup}
            onValueChange={(value) => {
              create.reset();
              setProviderGroup(value);
            }}
          />
        )}
      </Form>
    </Dialog>
  );
}

/** Asks before taking someone out by hand, and says when the provider keeps them in. */
export function RemoveMemberDialog({
  group,
  member,
  self,
  onClose,
}: {
  group: UserGroup;
  member: UserGroupMember | undefined;
  self: boolean;
  onClose: () => void;
}) {
  // Kept while it closes.
  const [shown, setShown] = useState(member);
  if (member && member !== shown) setShown(member);
  const provider = useProvider() ?? "single sign-on";
  const { nameOf } = useUserNames();
  const refresh = useRefreshUserGroups();
  const remove = useMutation({
    ...removeUserGroupMemberMutation(),
    onSuccess: () => {
      toast.success(
        shown?.from_provider
          ? `${nameOf(shown)} is now a member through ${provider} alone`
          : `Removed ${shown && nameOf(shown)} from ${group.name}`,
      );
      close();
    },
    onSettled: refresh,
  });
  const close = () => {
    onClose();
    setTimeout(remove.reset, 200);
  };
  if (!shown) return null;
  const They = self ? "You" : "They";
  return (
    <Confirm
      open={!!member}
      onOpenChange={(next) => !next && close()}
      title={`Remove ${nameOf(shown)} from ${group.name}?`}
      description={
        shown.from_provider
          ? `${They} stay a member through ${provider}, and see the same Collections as before.`
          : `${They} no longer see or edit Collections through it. What ${self ? "you" : "they"} can see another way stays.`
      }
      action="Remove"
      cancel="Cancel"
      danger
      busy={remove.isPending}
      notice={remove.isError ? <Notice tone="danger">{errorMessage(remove.error)}</Notice> : undefined}
      onConfirm={() => remove.mutate({ path: { id: group.id, user_id: shown.id } })}
    />
  );
}

/** Asks before deleting one, and names the Collections that stop being shared. */
export function DeleteUserGroupDialog({
  group,
  open,
  onClose,
  onDeleted,
}: {
  group: UserGroup;
  open: boolean;
  onClose: () => void;
  onDeleted: () => void;
}) {
  const refresh = useRefreshUserGroups();
  const remove = useMutation({
    ...deleteUserGroupMutation(),
    onSuccess: () => {
      toast.success(`Deleted ${group.name}`);
      onDeleted();
      refresh();
    },
  });
  const { nameOf } = useUserNames();
  const { collections, members } = group;
  const who = members.length === 1 ? nameOf(members[0]) : `its ${members.length} members`;
  const stops = !collections.length
    ? "No Collection is shared with it."
    : members.length
      ? `${someNames(collections.map(({ name }) => name))} ${collections.length === 1 ? "stops" : "stop"} being shared with ${who}, except for Users who can see ${collections.length === 1 ? "it" : "them"} another way.`
      : `${someNames(collections.map(({ name }) => name))} ${collections.length === 1 ? "is" : "are"} no longer shared with it.`;
  return (
    <Confirm
      open={open}
      onOpenChange={(next) => {
        if (next) return;
        onClose();
        setTimeout(remove.reset, 200);
      }}
      title={`Delete ${group.name}?`}
      description={`${stops} ${members.length ? "The Users in it stay on the server. " : ""}This can't be undone.`}
      action="Delete User group"
      cancel="Cancel"
      danger
      busy={remove.isPending}
      notice={remove.isError ? <Notice tone="danger">{errorMessage(remove.error)}</Notice> : undefined}
      onConfirm={() => remove.mutate({ path: { id: group.id } })}
    />
  );
}

/** An action that asks first. */
type Asks = "rename" | "delete";

export type UserGroupActions = {
  ask: (what: Asks, group: UserGroup) => void;
  /** To put on the page, once. */
  dialogs: ReactNode;
};

/** What an Administrator can do to a User group, on the list and on its page. `groups` are as the server has them now. */
export function useUserGroupActions(groups: UserGroup[], onDeleted?: () => void): UserGroupActions {
  const [asked, setAsked] = useState<{ what: Asks; group: UserGroup }>();
  // It keeps its User group while it closes.
  const [open, setOpen] = useState(false);
  const group = asked && (groups.find((one) => one.id === asked.group.id) ?? asked.group);
  const dialog = (what: Asks) => ({ open: open && asked?.what === what, onClose: () => setOpen(false) });
  return {
    ask: (what, group) => {
      setAsked({ what, group });
      setOpen(true);
    },
    dialogs: group && (
      <Fragment key={group.id}>
        <NameDialog group={group} {...dialog("rename")} />
        <DeleteUserGroupDialog
          group={group}
          {...dialog("delete")}
          onDeleted={() => {
            setOpen(false);
            onDeleted?.();
          }}
        />
      </Fragment>
    ),
  };
}

/** The list's "…" menu's items. */
export function UserGroupMenuItems({ group, actions }: { group: UserGroup; actions: UserGroupActions }) {
  return (
    <>
      <MenuItem icon={Pencil} onSelect={() => actions.ask("rename", group)}>
        Rename
      </MenuItem>
      <MenuSeparator />
      <MenuItem icon={Trash2} danger onSelect={() => actions.ask("delete", group)}>
        Delete User group
      </MenuItem>
    </>
  );
}
