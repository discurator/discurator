// A Change set as an entry in an object's history (#541): who made it and
// what it did, how (the web app, an API token, MCP and its tool, or a
// system run), when, each field old → new, and Undo with its preview.

import { Link } from "@tanstack/react-router";
import { Badge, Code, HistoryEntry, Stack, Text, TextLink } from "kumimono";
import { Bot, GitMerge, Laptop, type LucideIcon, Monitor, Ticket, Undo2, Workflow } from "lucide-react";
import { type ReactNode, useState } from "react";

import type { Change, ChangeSet } from "@/client";
import { copyLink } from "@/components/copy/open";
import { useIsAdmin } from "@/lib/admin";
import { clock } from "@/lib/format";
import { type NameOf, useUserNames } from "@/lib/user-names";

import { ChangeFields } from "./fields";
import { UndoDialog } from "./undo";
import { author, countsLine, did, runNames, whenInline } from "./words";

/** Who made it: their name, "removed" once they're gone; Discurator for a run nobody started. */
export function who(set: Pick<ChangeSet, "user">, nameOf: NameOf): string {
  return set.user?.removed ? `${author(set, nameOf)} (removed)` : author(set, nameOf);
}

/** An icon for how it was made. */
export function howIcon(set: ChangeSet): LucideIcon {
  if (set.run) return set.run === "merge" ? GitMerge : Workflow;
  return { web: Monitor, mcp: Bot, token: Ticket, device: Laptop, system: Workflow }[set.via];
}

/**
 * How it was made: "Web app", "MCP · update_release" and its token, "API
 * token tagger-script (revoked)", the Mac app's name, or the run. Someone
 * else's token has no name: they see "API token" or "MCP" alone.
 */
export function How({ set }: { set: ChangeSet }) {
  if (set.run) return !set.user && set.run === "discogs_pull" ? "Scheduled Discogs pull" : runNames[set.run];
  const name = set.token?.name;
  const revoked = set.token?.revoked ? " (revoked)" : "";
  switch (set.via) {
    case "web":
      return "Web app";
    case "mcp":
      return (
        <>
          MCP
          {set.tool && (
            <>
              {" "}
              · <Code>{set.tool}</Code>
            </>
          )}
          {name && (
            <>
              {" "}
              · <Code>{name}</Code>
              {revoked}
            </>
          )}
        </>
      );
    case "token":
      return name ? (
        <>
          API token <Code>{name}</Code>
          {revoked}
        </>
      ) : (
        "API token"
      );
    case "device":
      // Via the Mac app; its token's name says which Mac, for those who may see it.
      return name ? `${name}${revoked}` : "Mac app";
    default:
      return "System run";
  }
}

/**
 * What undoing a set brings back, when it deleted something (#742): a
 * Merge's Artist and credits, or what it deleted, with its ids. Said until
 * it is undone; the preview has the details.
 */
export function restoreNote(set: ChangeSet): string | undefined {
  if (set.undone_by.length > 0) return undefined;
  if (set.run === "merge") return "Undo brings back the merged Artist, with its id, and moves its credits back to it.";
  const deleted = set.changes.filter((c) => c.action === "deleted").length;
  if (deleted === 0) return undefined;
  return `Undo brings back what it deleted, with ${deleted === 1 ? "its id" : "their ids"}, as it was then.`;
}

/** Whether the User may undo it: not once undone, and only an Administrator may change a Media library. */
export function canUndo(set: ChangeSet, admin: boolean): boolean {
  if (set.undone_by.length > 0) return false;
  return admin || set.changes.length === 0 || set.changes.some((c) => c.object !== "media_library");
}

/** A link to a Change set on Recent Changes, opening its Sheet. */
export function SetLink({ id, children }: { id: number; children: ReactNode }) {
  return <TextLink link={<Link to="/recent-changes" search={{ set: id }} />}>{children}</TextLink>;
}

/** A link to the page of the object a Change is about. */
export function ObjectLink({ change }: { change: Change }) {
  const { label, object_id: id } = change;
  switch (change.object) {
    case "release":
      return <TextLink link={<Link to="/releases/$id" params={{ id }} />}>{label}</TextLink>;
    case "artist":
      return <TextLink link={<Link to="/artists/$id" params={{ id }} />}>{label}</TextLink>;
    case "copy":
      return <TextLink link={<Link {...copyLink(id)} />}>{label}</TextLink>;
    case "collection":
      return <TextLink link={<Link to="/collections/$id" params={{ id }} />}>{label}</TextLink>;
    case "location":
      return <TextLink link={<Link to="/locations" search={{ location: id }} />}>{label}</TextLink>;
    case "media_library":
      return <TextLink link={<Link to="/media-libraries/$id" params={{ id }} />}>{label}</TextLink>;
  }
}

/**
 * One Change set in an object's history. Its Changes are all to that
 * object, so they show without its name, and a set that changed more says
 * so and links to all of it. `others` are the sets around it, to name the
 * one it undid or that undid it.
 */
export function ChangeSetEntry({
  set,
  others,
  media,
}: {
  set: ChangeSet;
  others: ChangeSet[];
  media?: { id: number; position: number }[];
}) {
  const admin = useIsAdmin();
  const { nameOf } = useUserNames();
  const [undoing, setUndoing] = useState(false);
  const undone = set.undone_by.length > 0;
  const undoneBy = undone ? others.find((o) => o.id === set.undone_by[set.undone_by.length - 1]) : undefined;
  const undid = set.undoes != null ? others.find((o) => o.id === set.undoes) : undefined;
  const note = restoreNote(set);
  const total = set.counts.reduce((n, c) => n + c.count, 0);

  return (
    <>
      <HistoryEntry
        icon={set.undoes != null ? Undo2 : howIcon(set)}
        title={
          set.undoes == null
            ? `${who(set, nameOf)} ${did(set)}`
            : `${who(set, nameOf)} undid ${undid ? `${author(undid, nameOf)}'s Change of ${whenInline(undid.made_at)}` : "a Change"}`
        }
        description={<How set={set} />}
        time={clock(set.made_at)}
        action={
          canUndo(set, admin) ? { label: "Undo…", icon: Undo2, onSelect: () => setUndoing(true) } : undefined
        }
      >
        <Stack gap="related">
          {undone && (
            <Badge icon={Undo2}>
              {undoneBy ? `Undone by ${author(undoneBy, nameOf)}, ${whenInline(undoneBy.made_at)}` : "Undone"}
            </Badge>
          )}
          {set.changes.map((change) => (
            <ChangeFields key={change.id} change={change} media={media} />
          ))}
          {total > set.changes.length && (
            <Text size="small" muted>
              Part of a Change of {countsLine(set.counts)}. <SetLink id={set.id}>See all of it</SetLink>
            </Text>
          )}
          {set.undoes != null && !undid && (
            <Text size="small" muted>
              <SetLink id={set.undoes}>See the Change it undid</SetLink>
            </Text>
          )}
          {note && (
            <Text size="small" muted>
              {note}
            </Text>
          )}
        </Stack>
      </HistoryEntry>
      {undoing && <UndoDialog set={set} open={undoing} onOpenChange={setUndoing} />}
    </>
  );
}
