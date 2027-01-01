// Undoing a Change set (#541, design "Undo · the preview"): what it puts
// back (now → goes back to), what it leaves alone and why, then Undo. The
// server decides (`GET …/undo`), so a set it can't undo says why and offers
// only Close. Undoing is an edit through each object's own route, so live
// events refresh the pages; this refreshes the history itself.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Button,
  ChangeMark,
  ComparedField,
  Comparison,
  Dialog,
  EmptyValue,
  Fact,
  Facts,
  Notice,
  ObjectLine,
  Stack,
  Text,
  toast,
} from "kumimono";
import { Trash2, Undo2 } from "lucide-react";

import type { ChangeSet, UndoObject } from "@/client";
import { meOptions, previewUndoOptions, undoChangeSetMutation } from "@/client/@tanstack/react-query.gen";
import { ErrorAlert, RowsSkeleton } from "@/components/states";
import { errorMessage } from "@/lib/format";
import { isStale } from "@/lib/revision";
import { type NameOf, useUserNames } from "@/lib/user-names";

import { Value } from "./fields";
import { author, fieldName, machine, objectName, partFieldNames, partOf, runNames, viaNames, whenInline, userGroupField } from "./words";

/** Every query the history reads, refreshed after an undo. */
export const historyQueries = [
  [{ _id: "getHistory" }],
  [{ _id: "listChangeSets" }],
  [{ _id: "getChangeSet" }],
  [{ _id: "previewUndo" }],
];

/** "Sam's Change of today, 10:12", or "your change of …". */
function whose(set: ChangeSet, me: number | undefined, nameOf: NameOf): string {
  const time = whenInline(set.made_at);
  if (set.user && set.user.id === me) return `your Change of ${time}`;
  return `${author(set, nameOf)}'s Change of ${time}`;
}

/** A field's name in an undo: its object's own, or a part's. */
function fieldLabel(object: UndoObject["object"], field: string | null | undefined, name?: string): string {
  if (!field) return `The whole ${objectName(object)}`;
  const part = partOf(field);
  if (!part) return fieldName(object, field);
  if (part[0] === "user_group_grant") return `${userGroupField(name)}'s access`;
  const names: Record<string, string> = {
    medium: "A Medium",
    track: "A Track",
    disc: "A Disc",
    pressing: "A Disc's Pressing details",
    photo: "A Photo",
    grant: "A User's access",
  };
  return names[part[0]] ?? field;
}

function ObjectPreview({ object }: { object: UndoObject }) {
  const count = object.fields.length;
  return (
    <Stack gap="related">
      <ObjectLine title={object.label} description={objectName(object.object)} />
      {object.action === "delete" && (
        <>
          <ChangeMark kind="removed">Deletes it</ChangeMark>
          <Text>This Change made it, and nobody has changed it since, so undoing deletes it.</Text>
        </>
      )}
      {object.action === "restore" && (
        <>
          <ChangeMark kind="added">Brings it back</ChangeMark>
          <Text>This Change deleted it. Undoing makes it again, with its id, as it was:</Text>
          <Facts>
            {object.fields
              .filter((f) => f.new != null)
              .map((f) => (
                <Fact key={f.field} label={fieldLabel(object.object, f.field, f.name)} mono={machine.has(f.field)}>
                  <FieldValue field={f.field} value={f.new} />
                </Fact>
              ))}
          </Facts>
        </>
      )}
      {object.action === "put_back" && count > 0 && (
        <>
          <ChangeMark kind="changed">Puts back {count === 1 ? "1 field" : `${count} fields`}</ChangeMark>
          <Comparison label={`${object.label}: now, and what it goes back to`} yours="Now" theirs="Goes back to">
            {object.fields.map((f) => (
              <ComparedField
                key={f.field}
                label={fieldLabel(object.object, f.field, f.name)}
                yours={<FieldValue field={f.field} value={f.old} />}
                theirs={<FieldValue field={f.field} value={f.new} />}
                mono={machine.has(f.field)}
              />
            ))}
          </Comparison>
        </>
      )}
      {object.left_out.length > 0 && (
        <>
          <Text size="small" strong>
            Leaves {object.left_out.length} alone
          </Text>
          <Facts>
            {object.left_out.map((l, i) => (
              <Fact key={i} label={fieldLabel(object.object, l.field)}>
                {sentence(l.message)}
              </Fact>
            ))}
          </Facts>
        </>
      )}
    </Stack>
  );
}

/** A field's value in an undo. A Track's or Medium's is its own fields in a line. */
function FieldValue({ field, value }: { field: string; value: unknown }) {
  const part = partOf(field)?.[0];
  if (!part || part === "disc" || part === "grant" || part === "user_group_grant") return <Value field={field} value={value} />;
  if (value == null) return <EmptyValue />;
  if (typeof value !== "object") return String(value);
  return Object.entries(value)
    .filter(([k, x]) => x != null && k !== "medium_id")
    .map(([k, x]) => {
      const shown = typeof x === "object" && "original" in x ? (x as { original: string }).original : String(x);
      return `${partFieldNames[k] ?? k} ${shown}`;
    })
    .join(" · ");
}

/** The server's message as a sentence: "It has been changed since." */
function sentence(message: string): string {
  const s = message.charAt(0).toUpperCase() + message.slice(1);
  return /[.!?]$/.test(s) ? s : `${s}.`;
}

export function UndoDialog({
  set,
  open,
  onOpenChange,
}: {
  set: ChangeSet;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const me = useQuery(meOptions()).data?.id;
  const { nameOf } = useUserNames();
  const preview = useQuery({ ...previewUndoOptions({ path: { id: set.id } }), enabled: open, staleTime: 0, gcTime: 0 });
  const undo = useMutation({
    ...undoChangeSetMutation(),
    onSuccess: (done) => {
      const fields = done.objects.filter((o) => o.action === "put_back").reduce((n, o) => n + o.fields.length, 0);
      const deleted = done.objects.filter((o) => o.action === "delete").length;
      const restored = done.objects.filter((o) => o.action === "restore");
      const left = done.objects.reduce((n, o) => n + o.left_out.length, 0);
      toast("Undone", {
        description: [
          fields ? `${fields === 1 ? "1 field" : `${fields} fields`} put back` : "",
          deleted ? `${deleted === 1 ? "1 thing" : `${deleted} things`} deleted` : "",
          restored.length ? `${restored.length === 1 ? restored[0].label : `${restored.length} things`} brought back` : "",
          left ? `${left} left alone` : "",
        ]
          .filter(Boolean)
          .join(", "),
      });
      for (const key of historyQueries) void queryClient.invalidateQueries({ queryKey: key });
      onOpenChange(false);
    },
  });

  const data = preview.data;
  const possible = data?.possible ?? false;
  const deletesOnly = !!data && data.objects.length > 0 && data.objects.every((o) => o.action === "delete" || o.action === "nothing");
  const restores = data?.objects.filter((o) => o.action === "restore") ?? [];
  const only = data?.objects.length === 1 ? data.objects[0] : undefined;
  const fields = data?.objects.filter((o) => o.action === "put_back").reduce((n, o) => n + o.fields.length, 0) ?? 0;
  const label =
    deletesOnly && only
      ? `Delete ${only.label}`
      : restores.length === 1 && fields === 0
        ? `Restore ${restores[0].label}`
        : restores.length > 0
          ? `Restore ${restores.length === 1 ? restores[0].label : `${restores.length} things`}${fields ? ` and put back ${fields === 1 ? "1 field" : `${fields} fields`}` : ""}`
          : fields
            ? `Undo ${fields === 1 ? "1 field" : `${fields} fields`}`
            : "Undo";

  const stale = isStale(undo.error);
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !undo.isPending && onOpenChange(next)}
      size="lg"
      title={
        data && !possible
          ? data.refused?.includes("nothing")
            ? "Nothing to undo"
            : "Can't undo this"
          : `Undo ${whose(set, me, nameOf)}?`
      }
      description={
        data && !possible
          ? `${whose(set, me, nameOf).replace(/^./, (c) => c.toUpperCase())}.`
          : set.run
            ? `A ${runNames[set.run]}${set.user ? `, started by ${nameOf(set.user)}` : ""}.`
            : `Made ${set.via === "web" ? "in the web app" : set.via === "device" ? "in the Mac app" : set.via === "mcp" ? `through MCP${set.tool ? ` (${set.tool})` : ""}` : `with ${set.token ? `the token ${set.token.name}` : `an ${viaNames.token}`}`}.`
      }
      notice={
        undo.error &&
        (stale ? (
          <Notice tone="warning" title="Saved elsewhere meanwhile">
            Something it changed was changed while this was open. Nothing was undone. Look at the preview again.
          </Notice>
        ) : (
          <Notice tone="danger" title="It wasn't undone">
            {errorMessage(undo.error)}
          </Notice>
        ))
      }
      cancel={possible ? "Cancel" : "Close"}
      action={
        possible &&
        (stale ? (
          <Button
            variant="primary"
            icon="retry"
            onClick={() => {
              undo.reset();
              void preview.refetch();
            }}
          >
            Preview again
          </Button>
        ) : (
          <Button
            variant={deletesOnly ? "danger" : "primary"}
            icon={deletesOnly ? Trash2 : Undo2}
            busy={undo.isPending}
            onClick={() => undo.mutate({ path: { id: set.id } })}
          >
            {label}
          </Button>
        ))
      }
    >
      {preview.isPending ? (
        <RowsSkeleton rows={3} />
      ) : preview.isError ? (
        <ErrorAlert title="Couldn't preview the undo" onRetry={() => void preview.refetch()}>
          {errorMessage(preview.error)}
        </ErrorAlert>
      ) : (
        <Stack gap="groups">
          {!possible && preview.data.refused && <Text>{sentence(preview.data.refused)}</Text>}
          {preview.data.objects.map((o) => (
            <ObjectPreview key={`${o.object}:${o.id}`} object={o} />
          ))}
          {possible && (
            <Text size="small" muted>
              Undoing makes a new Change, so it shows in History and can be undone itself.
            </Text>
          )}
        </Stack>
      )}
    </Dialog>
  );
}
