// The Copy and Discogs (design: "Copy · Discogs states"): whether the Copy
// can be on Discogs at all, and whether it is, plus its Discogs folder.
//
// What the API says: the Collection's link (`discogs_username`), the
// Release's (`discogs_id`), the Copy's collection item
// (`discogs_instance_id`), and how pushing it goes (`discogs_pushes`: its
// update, and the removals of its items not done yet). The server pushes
// after each save, in the background; `PushStatus` shows where that is.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Button, Field, Notice, Select, Stack, Text, TextButton, TextLink, TextList, Time } from "kumimono";
import { RefreshCw } from "lucide-react";
import type { ReactNode } from "react";

import type { Collection, Copy, DiscogsPush } from "@/client";
import {
  getCopyQueryKey,
  listDiscogsFieldsOptions,
  listDiscogsFoldersOptions,
  retryDiscogsPushMutation,
} from "@/client/@tanstack/react-query.gen";
import { PUSHES_OFF, useDiscogsPushes } from "@/lib/discogs-push";
import { errorMessage } from "@/lib/format";

export type DiscogsState =
  | { kind: "collection_not_linked"; collection?: Collection; instanceId?: number }
  | { kind: "item"; username: string; instanceId: number; releaseId?: number }
  | { kind: "release_not_on_discogs"; username: string }
  | { kind: "not_an_item"; username: string; releaseId: number };

/** Where the Copy stands with Discogs, from what the API has now. */
export function discogsState(copy: Copy, collection: Collection | undefined): DiscogsState {
  const username = collection?.discogs_username;
  const instanceId = copy.discogs_instance_id ?? undefined;
  const releaseId = copy.release.discogs_id ?? undefined;
  if (!username) return { kind: "collection_not_linked", collection, instanceId };
  if (instanceId != null) return { kind: "item", username, instanceId, releaseId };
  if (releaseId == null) return { kind: "release_not_on_discogs", username };
  return { kind: "not_an_item", username, releaseId };
}

/** A short line for lists (the Release's Copies card). */
export function discogsLine(state: DiscogsState): string | undefined {
  return state.kind === "item" ? `On ${state.username}'s Discogs` : undefined;
}

/** What the Copy is on Discogs, and the folder it's in. */
export function DiscogsCard({
  copy,
  state,
  folder,
  readOnly,
}: {
  copy: Copy;
  state: DiscogsState;
  /** The folder field, when the Collection is linked. */
  folder?: ReactNode;
  /** The User may only view the Copy: nothing to link (#83). */
  readOnly?: boolean;
}) {
  return (
    <Stack>
      <Status copy={copy} state={state} readOnly={readOnly} />
      {folder}
    </Stack>
  );
}

function Status({ copy, state, readOnly }: { copy: Copy; state: DiscogsState; readOnly?: boolean }) {
  switch (state.kind) {
    case "collection_not_linked":
      return (
        <Notice
          role="note"
          data-testid="discogs-status"
          data-state={state.kind}
          icon="unbind"
          title="Collection not linked"
          actions={
            !readOnly && (
              <Button icon="link" size="sm" link={<Link to="/collections" />}>
                Link account
              </Button>
            )
          }
        >
          {state.collection ? `${state.collection.name} isn't` : "Its Collection isn't"} linked to a Discogs account.
          {state.instanceId != null && ` The Copy was item ${state.instanceId} of a Discogs collection.`}
        </Notice>
      );
    case "release_not_on_discogs":
      return (
        <Notice
          role="note"
          data-testid="discogs-status"
          data-state={state.kind}
          icon="unbind"
          title="Not on Discogs"
          actions={
            <Button
              icon="link"
              size="sm"
              link={<Link to="/releases/$id" params={{ id: copy.release.id }} search={{ tab: "sources" }} />}
            >
              Link Discogs release
            </Button>
          }
        >
          This Release has no Discogs link, so the Copy stays in Discurator only.
        </Notice>
      );
    case "not_an_item":
      return (
        <Notice
          role="note"
          data-testid="discogs-status"
          data-state={state.kind}
          icon={RefreshCw}
          title="Not in the Discogs collection"
        >
          <Stack gap="title">
            <Text>{state.username}'s Discogs collection has no item for this Copy.</Text>
            <PushStatus copy={copy} readOnly={readOnly} />
          </Stack>
        </Notice>
      );
    case "item":
      return (
        <Notice
          role="note"
          data-testid="discogs-status"
          data-state={state.kind}
          icon={RefreshCw}
          title={`In ${state.username}'s Discogs collection`}
          actions={
            state.releaseId != null && (
              <TextLink href={`https://www.discogs.com/release/${state.releaseId}`}>View on Discogs</TextLink>
            )
          }
        >
          <Stack gap="title">
            <Text mono muted>
              Item {state.instanceId}
            </Text>
            <PushStatus copy={copy} readOnly={readOnly} />
          </Stack>
        </Notice>
      );
  }
}

/**
 * Whether the Copy's changes have reached Discogs: its update (pushed, being
 * pushed, or failed with Retry now, and what couldn't be pushed), and any
 * removal of an item of it from another account, as after a move.
 */
function PushStatus({ copy, readOnly }: { copy: Copy; readOnly?: boolean }) {
  const pushes = useDiscogsPushes();
  if (!pushes) return <Text size="small">{PUSHES_OFF}</Text>;
  const update = copy.discogs_pushes.find((p) => p.kind === "update");
  const removals = copy.discogs_pushes.filter((p) => p.kind === "remove");
  // Pushing again is for whoever may change the Copy (#83).
  const retry = (push: DiscogsPush, label?: string) => !readOnly && <Retry copy={copy} push={push} label={label} />;
  return (
    <>
      {update ? (
        <UpdateLine push={update} retry={retry(update)} again={retry(update, "Push again")} />
      ) : (
        <Text size="small">Saving pushes its changes to Discogs.</Text>
      )}
      {removals.map((removal) => (
        <RemovalLine key={removal.id} push={removal} retry={retry(removal)} />
      ))}
    </>
  );
}

function UpdateLine({ push, retry, again }: { push: DiscogsPush; retry: ReactNode; again: ReactNode }) {
  if (push.state === "failed") {
    return (
      <Text size="small" tone="danger">
        Not pushed: {push.error ?? "it failed"}. {retry}
      </Text>
    );
  }
  if (push.state === "pending" || push.state === "running") {
    return (
      <Text size="small">
        {push.error ? (
          <>
            Not pushed yet: {push.error}. It's tried again on its own. {retry}
          </>
        ) : (
          "Pushing to Discogs…"
        )}
      </Text>
    );
  }
  return (
    <>
      <Text size="small">
        Pushed to Discogs
        {push.finished_at && (
          <>
            {" "}
            <Time value={push.finished_at} display="relative" />
          </>
        )}
        .
      </Text>
      {push.problems.length > 0 && (
        <>
          <Text size="small" tone="warning">
            Not pushed:
          </Text>
          <TextList items={push.problems.map((problem) => `${problem.field}: ${problem.message}`)} />
          {again && <Text size="small">{again}</Text>}
        </>
      )}
    </>
  );
}

function RemovalLine({ push, retry }: { push: DiscogsPush; retry: ReactNode }) {
  const where = `${push.username}'s Discogs collection`;
  if (push.state === "failed") {
    return (
      <Text size="small" tone="danger">
        Item {push.instance_id} wasn't removed from {where}: {push.error ?? "it failed"}. {retry}
      </Text>
    );
  }
  return (
    <Text size="small">
      {push.waiting
        ? `Item ${push.instance_id} leaves ${where} once the Copy is in its new account.`
        : `Removing item ${push.instance_id} from ${where}…`}
      {push.error && ` Not yet: ${push.error}.`}
    </Text>
  );
}

function Retry({ copy, push, label = "Retry now" }: { copy: Copy; push: DiscogsPush; label?: string }) {
  const queryClient = useQueryClient();
  const retry = useMutation({
    ...retryDiscogsPushMutation(),
    onSettled: () => queryClient.invalidateQueries({ queryKey: getCopyQueryKey({ path: { id: copy.id } }) }),
  });
  return (
    <>
      <TextButton disabled={retry.isPending} onClick={() => retry.mutate({ path: { id: push.id } })}>
        {label}
      </TextButton>
      {retry.error && ` ${errorMessage(retry.error)}`}
    </>
  );
}

/**
 * The Discogs folder, from the linked account's folders. "All" (0) isn't
 * one to file in, so it isn't offered.
 */
export function FolderField({
  collectionId,
  value,
  onChange,
  fromLocation,
  readOnly,
}: {
  collectionId: number;
  value: number | null;
  onChange: (id: number | null) => void;
  /** The mapped Location the folder comes from (#88), while it is that one. */
  fromLocation?: string;
  readOnly?: boolean;
}) {
  const folders = useQuery(listDiscogsFoldersOptions({ path: { id: collectionId } }));
  const options = (folders.data?.folders ?? [])
    .filter((f) => f.id !== 0)
    .map((f) => ({ value: String(f.id), label: f.name }));
  if (value != null && !options.some((option) => option.value === String(value))) {
    options.push({ value: String(value), label: `Folder ${value}` });
  }
  return (
    <Field
      label="Discogs folder"
      hint={
        folders.isError
          ? "Couldn't load the account's folders."
          : fromLocation
            ? `From Location ${fromLocation}`
            : "Where the item is filed on Discogs"
      }
    >
      <Select
        placeholder="No folder"
        value={value == null ? undefined : String(value)}
        onValueChange={(v) => onChange(v === undefined ? null : Number(v))}
        readOnly={readOnly}
        disabled={folders.isPending && value == null}
        options={options}
      />
    </Field>
  );
}

/** The linked account's Sleeve Type options, to suggest while typing one. */
export function useSleeveTypes(collection: Collection | undefined): string[] {
  const linked = !!collection?.discogs_username;
  const fields = useQuery({
    ...listDiscogsFieldsOptions({ path: { id: collection?.id ?? 0 } }),
    enabled: linked,
  });
  const field = fields.data?.fields.find((f) => f.role === "sleeve_type");
  return field?.options.map((o) => o.value) ?? [];
}

/**
 * Moving a Copy to another Collection: what happens on Discogs. An item
 * moves with it: added to the new Collection's account, then removed from
 * the old one's (saving asks first, `MoveDiscogsDialog`).
 */
export function MoveWarning({
  copy,
  from,
  to,
}: {
  copy: Copy;
  from: Collection | undefined;
  to: Collection | undefined;
}) {
  const item = copy.discogs_instance_id != null && from?.discogs_username;
  const filed = copy.discogs_folder_id != null;
  return (
    <Notice tone="warning" data-testid="move-warning" title={`Moving to ${to?.name ?? "another Collection"}`}>
      {item
        ? to?.discogs_username
          ? `Saving adds it to ${to.discogs_username}'s Discogs collection, then removes item ${copy.discogs_instance_id} from ${from?.discogs_username}'s.`
          : `Saving removes item ${copy.discogs_instance_id} from ${from?.discogs_username}'s Discogs collection, since ${to?.name ?? "the other Collection"} isn't linked to one.`
        : "Saving moves the Copy and its Discs."}
      {filed && " Its Discogs folder belongs to the old account, so it's cleared."}
    </Notice>
  );
}

/** The accounts a move of `copy` changes on Discogs, if it moves an item. */
export function discogsMove(
  copy: Copy,
  from: Collection | undefined,
  to: Collection | undefined,
): { from: string; to?: string } | undefined {
  if (copy.discogs_instance_id == null || !from?.discogs_username || from.id === to?.id) return undefined;
  return { from: from.discogs_username, to: to?.discogs_username ?? undefined };
}
