// A Collection's Sharing card (#83), for its owner and Administrators: what
// everyone else who signs in may do with it, and the Users and User groups
// (#1341) given more. Saved as a whole (`PUT /api/collections/{id}/sharing`),
// from the revision it was read at.
//
// The UI never says "household" (docs/agents/web-design.md): the level is
// "Everyone who signs in", and a grant is one of the "Specific Users", or
// "Specific Users and User groups" on a server with User groups.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Card,
  Combobox,
  type ComboboxGroup,
  EmptyLine,
  Field,
  FieldRows,
  Form,
  FormFooter,
  ItemRow,
  ItemRows,
  Notice,
  RetryButton,
  SectionHeading,
  Select,
  Skeleton,
  Stack,
  Text,
  toast,
  ToneText,
} from "kumimono";
import { Share2, User, Users } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";

import type { Collection, CollectionAccess, CollectionSharing } from "@/client";
import {
  getCollectionSharingOptions,
  listUserGroupsOptions,
  listUsersOptions,
  replaceCollectionSharingMutation,
} from "@/client/@tanstack/react-query.gen";
import { LeaveGuard } from "@/components/leave-guard";
import { StaleNotice } from "@/components/stale-notice";
import { errorMessage } from "@/lib/format";
import { ifMatch, isStale } from "@/lib/revision";
import { nameKeywords, useUserNames } from "@/lib/user-names";

/** What each level lets someone do, in words. */
export const accessLabel: Record<CollectionAccess, string> = {
  hidden: "No access",
  view: "Can view",
  edit: "Can edit",
};

/** Said of whoever is on the list whom everyone else's level gives as much. */
const ADDS_NOTHING = "Everyone already has this access";

const rank: Record<CollectionAccess, number> = { hidden: 0, view: 1, edit: 2 };

/** Whom a row gives access: `user:3` or `group:3`, as the picker has them, and `undefined` until someone is picked. */
type Who = `user:${number}` | `group:${number}` | undefined;
/** A User's `name` and `username`, or a User group's `name` alone. */
type Row = { key: string; who: Who; name: string; username?: string | null; access: CollectionAccess };
type Draft = { everyone: CollectionAccess; rows: Row[] };

const isGroup = (who: Who) => !!who?.startsWith("group:");
/** The ids of the rows' Users, or of their User groups, each with its access. */
const granted = (rows: Row[], kind: "user" | "group") =>
  rows.flatMap(({ who, access }) => (who?.startsWith(`${kind}:`) ? [{ id: Number(who.slice(kind.length + 1)), access }] : []));

/** Without a Grant the owner has from before it was theirs, which the server refuses to save. */
function draftOf(sharing: CollectionSharing, owner: number): Draft {
  const grants = sharing.grants.filter((grant) => grant.user.id !== owner);
  return {
    everyone: sharing.household_access,
    rows: [
      ...grants.map(({ user, access }) => ({ who: `user:${user.id}` as const, name: user.name, username: user.username, access })),
      ...sharing.user_group_grants.map(({ user_group, access }) => ({
        who: `group:${user_group.id}` as const,
        name: user_group.name,
        access,
      })),
    ].map((row) => ({ ...row, key: row.who })),
  };
}

function same(a: Draft, b: Draft): boolean {
  const key = (d: Draft) => JSON.stringify([d.everyone, d.rows.map((row) => `${row.who} ${row.access}`).sort()]);
  return key(a) === key(b);
}

export function SharingCard({ collection }: { collection: Collection }) {
  const sharing = useQuery(getCollectionSharingOptions({ path: { id: collection.id } }));
  if (sharing.data) return <SharingForm collection={collection} sharing={sharing.data} />;
  return (
    <Card {...headings}>
      {sharing.isError ? (
        <Notice
          tone="danger"
          title="Couldn't load who it's shared with"
          actions={<RetryButton onClick={() => void sharing.refetch()} />}
        >
          {errorMessage(sharing.error)}
        </Notice>
      ) : (
        <>
          <Skeleton width="1/2" />
          <Skeleton width="2/3" />
        </>
      )}
    </Card>
  );
}

const headings = {
  icon: Share2,
  title: "Sharing",
  description: "Choose who can see this Collection and who can edit it. Its owner and Administrators always can.",
};

const usersOnly = {
  title: "Specific Users",
  description: "Give a User more access than everyone else has.",
  list: "Users it's shared with",
  item: "User",
  column: "User",
  placeholder: "Choose a User",
  search: "Find a User",
  empty: "No User by that name.",
  none: "No User added yet.",
  error: "Pick a User, or remove the row.",
};
/** The same, once the server has a User group. */
const usersAndGroups: typeof usersOnly = {
  title: "Specific Users and User groups",
  description: "Give a User, or everyone in a User group, more access than everyone else has.",
  list: "Users and User groups it's shared with",
  item: "User or User group",
  column: "User or User group",
  placeholder: "Choose a User or User group",
  search: "Find a User or User group",
  empty: "No User or User group by that name.",
  none: "No User or User group added yet.",
  error: "Pick a User or User group, or remove the row.",
};

function SharingForm({ collection, sharing }: { collection: Collection; sharing: CollectionSharing }) {
  const queryClient = useQueryClient();
  const users = useQuery(listUsersOptions());
  const groups = useQuery(listUserGroupsOptions()).data ?? [];
  const { nameOf, byName } = useUserNames();
  const saved = useMemo(() => draftOf(sharing, collection.owner.id), [sharing, collection.owner.id]);
  const [draft, setDraft] = useState(saved);
  const added = useRef(0);
  // A save elsewhere moves the form on, as the Collection's form does, but
  // for one that Reload asked for, which keeps the draft.
  const keepDraft = useRef(false);
  useEffect(() => {
    if (!keepDraft.current) setDraft(saved);
    keepDraft.current = false;
  }, [saved]);
  const save = useMutation({
    ...replaceCollectionSharingMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries();
      toast.success("Sharing saved");
    },
  });
  const reload = async () => {
    keepDraft.current = true;
    await queryClient.fetchQuery({ ...getCollectionSharingOptions({ path: { id: collection.id } }), staleTime: 0 });
    save.reset();
  };
  const changed = !same(draft, saved);
  const stale = isStale(save.error);

  // A server without a User group has a card about Users alone.
  const withGroups = groups.length > 0 || draft.rows.some((row) => isGroup(row.who));
  const words = withGroups ? usersAndGroups : usersOnly;
  /** "3 members", of a row with a User group. */
  const members = (who: Who) => {
    const group = groups.find((one) => `group:${one.id}` === who);
    return group && `${group.members.length} ${group.members.length === 1 ? "member" : "members"}`;
  };

  /** What a row can pick: everyone but the owner and every User group, without those on other rows. */
  const choices = (row: Row): ComboboxGroup[] => {
    const others = new Set(draft.rows.filter((other) => other !== row).map((other) => other.who));
    const offered = byName(users.data ?? [])
      .filter((user) => user.id !== collection.owner.id)
      .map((user) => ({
        value: `user:${user.id}`,
        label: nameOf(user),
        keywords: nameKeywords(user),
        icon: withGroups ? User : undefined,
      }));
    const userGroups = groups.map((group) => ({
      value: `group:${group.id}`,
      label: group.name,
      icon: Users,
      detail: members(`group:${group.id}`),
    }));
    return [
      { heading: withGroups ? "Users" : undefined, options: offered },
      { heading: "User groups", options: userGroups },
    ]
      .map((group) => ({ ...group, options: group.options.filter(({ value }) => !others.has(value as Who)) }))
      .filter((group) => group.options.length > 0);
  };
  const setRow = (key: string, change: Partial<Row>) =>
    setDraft((d) => ({ ...d, rows: d.rows.map((row) => (row.key === key ? { ...row, ...change } : row)) }));
  const pick = (row: Row, who: string | undefined) => {
    const user = users.data?.find(({ id }) => `user:${id}` === who);
    const picked = user ?? groups.find(({ id }) => `group:${id}` === who);
    if (picked) setRow(row.key, { who: who as Who, name: picked.name, username: user?.username });
  };
  const addRow = () => {
    const row: Row = { key: `new-${++added.current}`, who: undefined, name: "", access: "view" };
    setDraft((d) => ({ ...d, rows: [...d.rows, row] }));
  };
  const removeRow = (index: number) => setDraft((d) => ({ ...d, rows: d.rows.filter((_, i) => i !== index) }));
  /** Once everyone can edit, nobody can be added, so a row nobody is picked in goes. */
  const setEveryone = (everyone: CollectionAccess) =>
    setDraft((d) => ({ everyone, rows: everyone === "edit" ? d.rows.filter((row) => row.who) : d.rows }));

  return (
    <Form
      label="Sharing"
      dirty={changed}
      onSubmit={() => {
        if (!changed || stale || save.isPending) return;
        save.mutate({
          path: { id: collection.id },
          headers: ifMatch(sharing.revision),
          body: {
            household_access: draft.everyone,
            grants: granted(draft.rows, "user").map(({ id, access }) => ({ user_id: id, access })),
            user_group_grants: granted(draft.rows, "group").map(({ id, access }) => ({ user_group_id: id, access })),
          },
        });
      }}
    >
      <LeaveGuard dirty={changed} name="its sharing" />
      <Card
        {...headings}
        footer={
          <FormFooter
            busy={save.isPending}
            onCancel={() => {
              setDraft(saved);
              save.reset();
            }}
            notice={save.error && !stale ? <Notice tone="danger">{errorMessage(save.error)}</Notice> : undefined}
          />
        }
      >
        {stale && <StaleNotice what="Collection" onReload={reload} />}
        <Field label="Everyone who signs in">
          <Select
            options={(["hidden", "view", "edit"] as const).map((level) => ({ value: level, label: accessLabel[level] }))}
            value={draft.everyone}
            onValueChange={(level) => level && setEveryone(level as CollectionAccess)}
          />
        </Field>
        <SectionHeading
          level={3}
          title={words.title}
          description={words.description}
        />
        {draft.everyone === "edit" ? (
          <>
            <EmptyLine>
              Everyone can already edit this Collection. To give only some Users access, choose less for everyone
              first.
            </EmptyLine>
            {/* `FieldRows` always has its Add button, and nobody added here would get anything. */}
            {draft.rows.length > 0 && (
              <ItemRows label={words.list}>
                {draft.rows.map((row, index) => (
                  <ItemRow
                    key={row.key}
                    icon={withGroups ? (isGroup(row.who) ? Users : User) : undefined}
                    title={nameOf(row)}
                    description={members(row.who)}
                    detail={accessLabel[row.access]}
                    onRemove={() => removeRow(index)}
                  >
                    <ToneText tone="warning">{ADDS_NOTHING}</ToneText>
                  </ItemRow>
                ))}
              </ItemRows>
            )}
          </>
        ) : (
          <>
            {draft.rows.length === 0 && <EmptyLine>{words.none}</EmptyLine>}
            <FieldRows<Row>
              label={words.list}
              item={words.item}
              rows={draft.rows}
              rowKey={(row) => row.key}
              columns={[
                {
                  label: words.column,
                  error: (row) => (row.who ? undefined : words.error),
                  field: (row) => (
                    <Stack gap="title">
                      <Combobox
                        value={row.who}
                        valueLabel={nameOf(row)}
                        icon={withGroups && row.who ? (isGroup(row.who) ? Users : User) : undefined}
                        onValueChange={(who) => pick(row, who)}
                        groups={choices(row)}
                        placeholder={words.placeholder}
                        searchPlaceholder={words.search}
                        empty={words.empty}
                      />
                      {isGroup(row.who) && (
                        <Text size="small" muted>
                          {members(row.who)}
                        </Text>
                      )}
                    </Stack>
                  ),
                },
                {
                  label: "Access",
                  warning: (row) => (rank[row.access] <= rank[draft.everyone] ? ADDS_NOTHING : undefined),
                  field: (row) => (
                    <Select
                      options={(["view", "edit"] as const).map((level) => ({ value: level, label: accessLabel[level] }))}
                      value={row.access}
                      onValueChange={(level) => level && setRow(row.key, { access: level as CollectionAccess })}
                    />
                  ),
                },
              ]}
              onAdd={addRow}
              onRemove={removeRow}
            />
          </>
        )}
      </Card>
    </Form>
  );
}
