// A Scan's Found albums (#79; design: "Scan · To review"): the list of one
// view, To review, Confirmed or Ignored. A row shows the folder and files,
// what its logs claim, the match with why, and the proposal, which its menu
// changes; a row opens the album's Sheet, which on phones has its actions
// too. Confirming and ignoring are each one request, and change nothing on
// the disk.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  EmptyValue,
  type ListColumn,
  type ListError,
  type ListSort,
  ListView,
  MenuItem,
  MenuLabel,
  MenuSeparator,
  StatusCell,
  TextCell,
  TitleCell,
  toast,
  ToneText,
  useIsPhone,
} from "kumimono";
import { FolderOpen, FolderTree, Layers } from "lucide-react";
import type { ReactNode } from "react";

import type { CopyChoice, FoundAlbum } from "@/client";
import {
  chooseForFoundAlbumMutation,
  confirmFoundAlbumMutation,
  ignoreFoundAlbumMutation,
  matchFoundAlbumMutation,
  unignoreFoundAlbumMutation,
} from "@/client/@tanstack/react-query.gen";
import { proposalHeader } from "@/components/media-libraries/found-album-sorts";
import { strengthTones } from "@/components/suggested-links/marks";
import { sentence, strengthNames } from "@/components/suggested-links/text";
import { isAdminOnly } from "@/lib/admin";
import { useCollections } from "@/lib/catalogue";
import { errorMessage } from "@/lib/format";
import { currentRow } from "@/lib/list-views";
import { useUserNames } from "@/lib/user-names";

import { foundAlbumsChanged } from "./found-album-cache";
import {
  claimLine,
  filesLine,
  logsLine,
  proposedSuggestion,
  suggestionSources,
  useCopyLine,
  useReleaseLine,
} from "./found-album-text";
import type { ScanView } from "./scan-search";

function onError(what: string) {
  return (error: unknown) => !isAdminOnly(error) && toast.danger(`Couldn't ${what}`, { description: errorMessage(error) });
}

/**
 * The actions on one album, in one place: Confirm, Ignore, Unignore, Match
 * again, a Copy. Each one's success shows in the lists at once
 * (`foundAlbumsChanged`), without waiting for the live event (#582).
 */
export function useAlbumActions() {
  const queryClient = useQueryClient();
  const changed = (album: FoundAlbum, to: FoundAlbum["state"], now: { album?: FoundAlbum; patch?: Partial<FoundAlbum> }) =>
    void foundAlbumsChanged(queryClient, [{ id: album.id, media_library_id: album.media_library_id, from: album.state, to, ...now }]);
  const confirm = useMutation({ ...confirmFoundAlbumMutation(), onError: onError("confirm the Found album") });
  const ignore = useMutation({ ...ignoreFoundAlbumMutation(), onError: onError("ignore the Found album") });
  const unignore = useMutation({ ...unignoreFoundAlbumMutation(), onError: onError("bring the Found album back") });
  const rematch = useMutation({ ...matchFoundAlbumMutation(), onError: onError("match the Found album again") });
  const choose = useMutation({ ...chooseForFoundAlbumMutation(), onError: onError("change the proposal") });
  return {
    confirm: (album: FoundAlbum, then?: () => void) =>
      confirm.mutate(
        { path: { id: album.id }, body: {} },
        {
          onSuccess: (done) => {
            changed(album, "confirmed", { patch: { holding_id: done.holding_id, copy_id: done.copy_id } });
            then?.();
          },
        },
      ),
    ignore: (album: FoundAlbum, then?: () => void) =>
      ignore.mutate(
        { path: { id: album.id } },
        {
          onSuccess: (now) => {
            changed(album, "ignored", { album: now });
            then?.();
          },
        },
      ),
    unignore: (album: FoundAlbum) =>
      unignore.mutate({ path: { id: album.id } }, { onSuccess: (now) => changed(album, "pending", { album: now }) }),
    // It forgets its suggestions and waits to be matched: "Matching" at once.
    rematch: (album: FoundAlbum) =>
      rematch.mutate(
        { path: { id: album.id } },
        { onSuccess: () => changed(album, album.state, { patch: { matched: false, suggestions: [], lookup_failed: null } }) },
      ),
    /** A Copy for it, keeping the Release chosen; `null` goes back to the proposal's. */
    setCopy: (album: FoundAlbum, copy: CopyChoice | null) =>
      choose.mutate(
        { path: { id: album.id }, body: { release: album.release_choice ?? null, copy } },
        { onSuccess: (now) => changed(album, now.state, { album: now }) },
      ),
    busy: confirm.isPending || ignore.isPending,
  };
}

export type AlbumActions = ReturnType<typeof useAlbumActions>;

/** The suggestion a row speaks of: the proposal's, else the best. */
function suggestionOf(album: FoundAlbum) {
  return proposedSuggestion(album) ?? album.suggestions[0];
}

/** How strongly it matched, or that it's being matched, or that nothing did. */
function matchState(album: FoundAlbum): ReactNode {
  if (!album.matched) {
    return (
      <StatusCell tone="info" running>
        Matching
      </StatusCell>
    );
  }
  const chosen = suggestionOf(album);
  if (chosen) return <StatusCell tone={strengthTones[chosen.strength]}>{strengthNames[chosen.strength]}</StatusCell>;
  // Chosen by hand, it isn't a match.
  return album.proposal.release ? null : <StatusCell tone="neutral">Nothing matched</StatusCell>;
}

/** The Release it would be, over where that is from and why, and what a source that didn't answer said. */
function Match({ album }: { album: FoundAlbum }) {
  const line = useReleaseLine(album);
  const chosen = suggestionOf(album);
  if (!album.matched) return <EmptyValue />;
  const why = chosen && `${suggestionSources[chosen.source]} · ${sentence(chosen.why)}`;
  return (
    <TextCell
      detail={
        (why || album.lookup_failed) && (
          <>
            {why}
            {why && album.lookup_failed && " · "}
            {album.lookup_failed && <ToneText tone="warning">{album.lookup_failed}</ToneText>}
          </>
        )
      }
    >
      {line ?? chosen?.title ?? ([album.title, album.album_artist].filter(Boolean).join(" · ") || <EmptyValue />)}
    </TextCell>
  );
}

/** For a phone row's line: what a source that didn't answer said, else its Release; then its files. */
function PhoneLine({ album }: { album: FoundAlbum }) {
  const line = useReleaseLine(album) ?? suggestionOf(album)?.title ?? [album.title, album.album_artist].filter(Boolean).join(" · ");
  // A TextCell, so that a long line is cut short of the status, with all of
  // it in a tooltip (Kumimono 0.5.1).
  return (
    <TextCell>
      {album.lookup_failed ? <ToneText tone="warning">{album.lookup_failed}</ToneText> : line}
      {(album.lookup_failed || line) && " · "}
      {filesLine(album)}
    </TextCell>
  );
}

/** The Copy it becomes, or became. */
function Proposal({ album }: { album: FoundAlbum }) {
  const copy = useCopyLine(album.proposal.copy, useCollections());
  if (!album.proposal.release && album.state === "pending") return <StatusCell tone="warning">Needs a Release</StatusCell>;
  return <TextCell>{copy}</TextCell>;
}

/** What a row's menu offers: the Copy it becomes, matching it again, and leaving it out. */
function Menu({
  album,
  actions,
  onOpen,
}: {
  album: FoundAlbum;
  actions: AlbumActions;
  onOpen: (album: FoundAlbum) => void;
}) {
  const collections = useCollections();
  const { nameOf } = useUserNames();
  return (
    <>
      <MenuItem icon="show" onSelect={() => onOpen(album)}>Open</MenuItem>
      <MenuItem icon="retry" onSelect={() => actions.rematch(album)}>Match again</MenuItem>
      {album.proposal.release && (
        <>
          <MenuSeparator />
          <MenuLabel>A new Digital Copy in</MenuLabel>
          {(collections.data ?? []).map((c) => (
            <MenuItem
              icon={Layers}
              key={c.id}
              detail={nameOf(c.owner)}
              onSelect={() => actions.setCopy(album, { kind: "new_digital_copy", collection_id: c.id })}
            >
              {c.name}
            </MenuItem>
          ))}
          <MenuSeparator />
          <MenuItem icon={FolderOpen} onSelect={() => actions.setCopy(album, { kind: "holding_only" })}>Holding only</MenuItem>
          {album.copy_choice && (
            <MenuItem icon="undo" onSelect={() => actions.setCopy(album, null)}>Back to the proposal</MenuItem>
          )}
        </>
      )}
      <MenuSeparator />
      <MenuItem icon="close" onSelect={() => actions.ignore(album)}>Ignore</MenuItem>
    </>
  );
}

function columns(
  view: Exclude<ScanView, "changes">,
  phone: boolean,
  onOpen: (album: FoundAlbum) => void,
): ListColumn<FoundAlbum>[] {
  return [
    {
      id: "album",
      header: "Found album",
      width: "wide",
      phone: "title",
      cell: (album) => (
        <TitleCell mono onOpen={() => onOpen(album)} detail={phone ? undefined : filesLine(album)}>
          {folderName(album)}
        </TitleCell>
      ),
    },
    ...(phone
      ? [
          {
            id: "line",
            header: "Release and files",
            phone: "meta",
            cell: (album) => <PhoneLine album={album} />,
          } satisfies ListColumn<FoundAlbum>,
        ]
      : []),
    {
      id: "log",
      header: "Log",
      width: "fit",
      cell: (album) => {
        const line = logsLine(album.logs);
        return line ? <TextCell detail={claimLine(album.logs)}>{line}</TextCell> : <EmptyValue>No log</EmptyValue>;
      },
    },
    { id: "strength", header: "Match", width: "fit", phone: "status", cell: matchState },
    { id: "match", header: "Release", width: "wide", cell: (album) => <Match album={album} /> },
    {
      id: "proposal",
      header: proposalHeader(view),
      width: "fit",
      cell: (album) => <Proposal album={album} />,
    },
  ];
}

/** Its folder, for people. */
export function folderName(album: Pick<FoundAlbum, "folder">): string {
  return album.folder || "(the Media library's root)";
}

export function FoundAlbumList({
  rows,
  view,
  loading,
  busy,
  error,
  empty,
  libraryId,
  actions,
  onOpen,
  current,
  hidden,
  sorts,
  sort,
  onSort,
  selection,
  onSelectionChange,
}: {
  rows: FoundAlbum[];
  view: Exclude<ScanView, "changes">;
  loading: boolean;
  busy: boolean;
  error: ListError | undefined;
  empty: ReactNode;
  libraryId: number;
  actions: AlbumActions;
  onOpen: (album: FoundAlbum) => void;
  /** The album whose Sheet is open. */
  current: number | undefined;
  /** The table's columns the User hides. */
  hidden: readonly string[];
  /** None from a server that can't sort them. */
  sorts: ListSort[] | undefined;
  sort: string;
  onSort: (id: string) => void;
  selection?: Set<string>;
  onSelectionChange?: (selection: Set<string>) => void;
}) {
  const phone = useIsPhone();
  return (
    <ListView<FoundAlbum>
      label="Found albums"
      columns={columns(view, phone, onOpen)}
      rows={rows}
      getRowId={(album) => String(album.id)}
      current={currentRow(current)}
      getRowLabel={folderName}
      actions={(album) => {
        if (view === "confirmed") {
          return album.holding_id
            ? {
                action: {
                  label: "Open Holding",
                  icon: FolderTree,
                  link: <Link to="/media-libraries/$id" params={{ id: libraryId }} search={{ holding: album.holding_id }} />,
                },
              }
            : {};
        }
        if (view === "ignored") return { action: { label: "Bring back", icon: "undo", onSelect: () => actions.unignore(album) } };
        return {
          action: album.proposal.release
            ? { label: "Confirm", icon: "check", onSelect: () => !actions.busy && actions.confirm(album) }
            : undefined,
          menu: <Menu album={album} actions={actions} onOpen={onOpen} />,
        };
      }}
      hiddenColumns={phone ? undefined : hidden}
      sorts={sorts}
      sort={sort}
      onSortChange={onSort}
      selection={selection}
      onSelectionChange={onSelectionChange}
      loading={loading}
      busy={busy}
      error={error}
      empty={empty}
      minWidth={1100}
    />
  );
}
