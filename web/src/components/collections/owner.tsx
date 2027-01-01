// A Collection's owner (#1342): who it can be given to, and the question
// that says what giving it away changes, for the owner and Administrators.

import { useIsMutating, useQuery } from "@tanstack/react-query";
import { Combobox, Confirm, Field } from "kumimono";
import { UserRoundCheck } from "lucide-react";

import type { Collection, UserSummary } from "@/client";
import {
  getCollectionSharingOptions,
  getDiscogsLinkOptions,
  listAdminsOptions,
  listUsersOptions,
  meOptions,
} from "@/client/@tanstack/react-query.gen";
import { nameKeywords, useUserNames } from "@/lib/user-names";

/** The save that may give the Collection `id` away. */
export const saveKey = (id: number) => ["saveCollection", id];

/** Whether that save is still running, or taking its old owner to the list. */
export function useIsSaving(id: number): boolean {
  return useIsMutating({ mutationKey: saveKey(id) }) > 0;
}

export function OwnerField({
  collection,
  value,
  onChange,
}: {
  collection: Collection;
  value: UserSummary;
  onChange: (owner: UserSummary) => void;
}) {
  const users = useQuery(listUsersOptions());
  const { nameOf, byName } = useUserNames();
  return (
    <Field label="Owner" hint="Can do everything with it, as Administrators can.">
      <Combobox
        value={String(value.id)}
        valueLabel={nameOf(value)}
        onValueChange={(id) => {
          const user = users.data?.find((u) => String(u.id) === id);
          if (user) onChange(user);
        }}
        groups={[
          {
            options: byName(users.data ?? []).map((u) => ({
              value: String(u.id),
              label: nameOf(u),
              keywords: nameKeywords(u),
              detail: u.id === collection.owner.id ? "Owner now" : undefined,
            })),
          },
        ]}
        searchPlaceholder="Find a User"
        empty="No User by that name."
        loading={users.isPending}
        error={users.isError ? "Couldn't load the Users." : undefined}
        onRetry={() => void users.refetch()}
      />
    </Field>
  );
}

/** Asks before giving `collection` to `to`. */
export function GiveConfirm({
  collection,
  to,
  open,
  busy,
  onCancel,
  onConfirm,
}: {
  collection: Collection;
  to: UserSummary;
  open: boolean;
  busy: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const path = { id: collection.id };
  const me = useQuery(meOptions()).data;
  const admins = useQuery({ ...listAdminsOptions(), enabled: open });
  const sharing = useQuery({ ...getCollectionSharingOptions({ path }), enabled: open });
  const discogs = useQuery({ ...getDiscogsLinkOptions({ path }), enabled: open && !!collection.discogs_username });

  const { nameOf } = useUserNames();
  const from = collection.owner;
  const mine = from.id === me?.id;
  const who = mine ? "You" : nameOf(from);
  // What is left once they aren't its owner: the level for everyone else, or
  // a Grant of their own from before they were.
  const left = [collection.household_access, sharing.data?.grants.find((g) => g.user.id === from.id)?.access];
  const keeps = () => {
    if (admins.data?.some((admin) => admin.id === from.id)) return `${who} still can too, as an Administrator.`;
    if (admins.isError || sharing.isError)
      return `Couldn't check what ${mine ? "you" : nameOf(from)} will still be able to do with it.`;
    if (!admins.data || !sharing.data) return undefined;
    if (left.includes("edit")) return `${who} can still edit it, but not share it or give it away.`;
    if (left.includes("view")) return `${who} can still view it, but not edit it.`;
    return `${who} won't see it or its Copies any more.`;
  };
  const through = discogs.data?.account?.connection_user;
  return (
    <Confirm
      open={open}
      onOpenChange={(next) => !next && onCancel()}
      title={`Give ${collection.name} to ${nameOf(to)}?`}
      description={[
        `${nameOf(to)} will be able to do everything with it.`,
        keeps(),
        through &&
          `It stays linked to Discogs through ${through.id === me?.id ? "your" : `${nameOf(through)}'s`} Discogs account.`,
      ]
        .filter(Boolean)
        .join(" ")}
      action="Change owner"
      actionIcon={UserRoundCheck}
      cancel="Cancel"
      busy={busy}
      // Until it's known what the old owner keeps.
      disabled={admins.isPending || sharing.isPending || (!!collection.discogs_username && discogs.isPending)}
      onConfirm={onConfirm}
    />
  );
}
