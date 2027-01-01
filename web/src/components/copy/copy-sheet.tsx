// Editing a Copy (design: "Copy · edit Sheet over Browse", "Copy · phone,
// full screen"): a Sheet over whatever page is showing, full screen on
// phones. It edits everything a `PUT /api/copies/{id}` takes: the
// Collection, the Location, each Disc's media condition and Pressing
// details, the sleeve's condition and type, what's missing, the notes and
// the Discogs folder, and shows where the Copy stands with Discogs. One
// Save sends it all; leaving with changes asks first. Its photos are saved
// on their own, and its History is a tab. See `open.tsx` for how it is
// opened.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useBlocker, useMatches, useSearch } from "@tanstack/react-router";
import {
  Button,
  CheckboxField,
  Confirm,
  DiscardConfirm,
  EmptyState,
  Form,
  Notice,
  RetryButton,
  Sheet,
  Skeleton,
  Stack,
  toast,
  UserName,
} from "kumimono";
import { Disc3, DiscAlbum, SearchX } from "lucide-react";
import { useContext, useEffect, useRef, useState } from "react";

import type { Copy } from "@/client";
import {
  deleteCopyMutation,
  getCopyOptions,
  getCopyQueryKey,
  getReleaseOptions,
  getReleasePressingsOptions,
  getReleasePressingsQueryKey,
  replaceCopyMutation,
} from "@/client/@tanstack/react-query.gen";
import { coverImage } from "@/components/browse/list-parts";
import { yearOf } from "@/components/catalogue/names";
import { ObjectHistory } from "@/components/history/object-history";
import { PagePartsContext } from "@/components/shell/page-slots";
import { canEdit, useCollections } from "@/lib/catalogue";
import { errorCode, errorMessage } from "@/lib/format";
import { ifMatch, isStale, staleMessage } from "@/lib/revision";
import { on } from "@/live/invalidations";
import { keepAnswer } from "@/live/stale";

import { CopyFields } from "./copy-fields";
import { discogsMove } from "./discogs";
import { type CopyDraft, draftOf, inputOf, sameInput } from "./input";
import { type CopySearch, useCopySheet } from "./open";
import { CopyPhotos } from "./photos";

/** In the shell: the Sheet of the Copy the URL names (`?copy=<id>`). */
export function CopySheetHost() {
  const { copy } = useSearch({ from: "/_app" });
  const { close } = useCopySheet();
  // Kept while the Sheet closes, so it slides out with its Copy in it. Each
  // time it opens, it starts anew.
  const [shown, setShown] = useState({ copy, times: 0 });
  const [open, setOpen] = useState(copy != null);
  if (open !== (copy != null) || (copy != null && copy !== shown.copy)) {
    setOpen(copy != null);
    if (copy != null) setShown((last) => ({ copy, times: last.times + 1 }));
  }
  return shown.copy == null ? null : (
    <CopySheet key={shown.times} id={shown.copy} open={open} onClose={close} />
  );
}

/** What the page under the Sheet is called, for the phone's Back. */
function usePageUnder(): string | undefined {
  const { name } = useContext(PagePartsContext);
  const titles = useMatches({ select: (matches) => matches.map((match) => match.staticData?.title) });
  return name ?? titles.filter(Boolean).at(-1);
}

function CopySheet({ id, open, onClose }: { id: number; open: boolean; onClose: () => void }) {
  const queryClient = useQueryClient();
  const query = useQuery({ ...getCopyOptions({ path: { id } }), enabled: open });
  const copy = query.data;
  const collections = useCollections();
  const release = useQuery({
    ...getReleaseOptions({ path: { id: copy?.release.id ?? 0 } }),
    enabled: open && copy !== undefined,
  });
  const digital = copy?.kind === "digital";
  // The Discogs release's pressing identifiers, and which each Disc's agree with (#865).
  const pressings = useQuery({
    ...getReleasePressingsOptions({ path: { id: copy?.release.id ?? 0 }, query: { copy_id: id } }),
    enabled: open && copy !== undefined && !digital,
  });

  // The Copy as it was opened: the draft starts from it, and is compared
  // with it. Live updates refetch the Copy, but never overwrite the draft.
  const [edit, setEdit] = useState<{ base: Copy; draft: CopyDraft }>();
  if (copy && !edit) setEdit({ base: copy, draft: draftOf(copy) });
  const input = edit && inputOf(edit.base, edit.draft);
  const dirty = open && !!input && !sameInput(input, inputOf(edit.base, draftOf(edit.base)));
  const set = (change: Partial<CopyDraft>) => setEdit((e) => e && { ...e, draft: { ...e.draft, ...change } });

  // Closing the Sheet, or going anywhere else, with changes asks first.
  const dirtyNow = useRef(dirty);
  useEffect(() => {
    dirtyNow.current = dirty;
  }, [dirty]);
  const leaving = useBlocker({
    shouldBlockFn: ({ next }) => dirtyNow.current && (next.search as CopySearch).copy !== id,
    enableBeforeUnload: () => dirtyNow.current,
    withResolver: true,
  });

  // Live updates refetch these too, but not while the stream is down.
  const settle = () => {
    for (const name of ["listCopies", "listReleaseCopies", "copySummary", "listLocations", "listCollections"] as const) {
      void queryClient.invalidateQueries({ queryKey: on(name) });
    }
  };

  const save = useMutation({
    ...replaceCopyMutation(),
    onSuccess: (saved) => {
      keepAnswer(queryClient, getCopyQueryKey({ path: { id } }), saved);
      void queryClient.invalidateQueries({ queryKey: getReleasePressingsQueryKey({ path: { id: saved.release.id } }) });
      settle();
      setEdit({ base: saved, draft: draftOf(saved) });
      dirtyNow.current = false;
      toast("Copy saved");
      onClose();
    },
  });
  const [deleting, setDeleting] = useState(false);
  const [confirmingMove, setConfirmingMove] = useState(false);
  // Details is the form; History its changes (#541).
  const [tab, setTab] = useState("details");

  const from = edit && collections.byId.get(edit.base.collection_id);
  const to = edit && collections.byId.get(edit.draft.collection_id);
  // In a Collection shared with the User to view only, the Copy shows as
  // it is, with nothing to change (#83).
  const readOnly = collections.isSuccess && !canEdit(from);
  // A move that takes a Discogs item from one account to another, which
  // the server only does once confirmed.
  const itemMove = edit && discogsMove(edit.base, from, to);
  const saveNow = () => {
    if (!edit || !input) return;
    save.mutate({
      path: { id },
      headers: ifMatch(edit.base.revision),
      body: input,
      query: itemMove ? { discogs_move: true } : undefined,
    });
  };
  const submit = () => {
    if (!dirty || save.isPending) return;
    if (itemMove) setConfirmingMove(true);
    else saveNow();
  };
  // Refused because someone saved the Copy meanwhile: start again from
  // theirs, keeping the draft.
  const reload = async () => {
    const fresh = await queryClient.fetchQuery({ ...getCopyOptions({ path: { id } }), staleTime: 0 });
    setEdit((e) => e && { ...e, base: fresh });
    save.reset();
  };

  const title = copy?.release.title.display.value ?? "Copy";
  const media = copy?.release.medium_count;
  const editable = edit !== undefined && !readOnly;
  return (
    <>
      <Sheet
        open={open}
        onOpenChange={(next) => !next && onClose()}
        back={usePageUnder()}
        title={title}
        label={copy && "Copy"}
        detail={
          copy &&
          [
            copy.release.artist_credit.display,
            yearOf(copy.release.date),
            digital ? "Digital" : `${media} ${media === 1 ? "Medium" : "Media"}`,
          ]
            .filter(Boolean)
            .join(" · ")
        }
        picture={copy && { image: coverImage(copy.release.front_image), placeholder: Disc3 }}
        actions={
          copy && <Button icon={DiscAlbum} link={<Link to="/releases/$id" params={{ id: copy.release.id }} />}>Open Release</Button>
        }
        tabs={
          copy &&
          edit && [
            {
              id: "details",
              label: "Details",
              content: (
                <Stack gap="groups">
                  {readOnly && from && (
                    <Notice icon="lock" data-testid="copy-read-only">
                      You can view this Copy, but not edit it: <UserName {...from.owner} /> shares {from.name} with you to view.
                    </Notice>
                  )}
                  <Form id="copy-form" label="Copy" dirty={dirty} onSubmit={submit}>
                    <CopyFields
                      copy={copy}
                      base={edit.base}
                      draft={edit.draft}
                      set={set}
                      release={release.data}
                      pressings={pressings.data}
                      readOnly={readOnly}
                    />
                  </Form>
                  <CopyPhotos copy={copy} readOnly={readOnly} />
                </Stack>
              ),
            },
            {
              id: "history",
              label: "History",
              content: (
                <ObjectHistory
                  object="copy"
                  id={id}
                  name={title}
                  media={copy.discs.map((d) => ({ id: d.medium_id, position: d.position }))}
                />
              ),
            },
          ]
        }
        tab={tab}
        onTabChange={setTab}
        start={tab === "history" ? "Undo opens its preview first." : undefined}
        cancel={editable ? "Cancel" : "Close"}
        action={
          editable && (
            <Button icon="check" type="submit" form="copy-form" variant="primary" disabled={!dirty} busy={save.isPending}>
              Save
            </Button>
          )
        }
        onDelete={editable ? () => setDeleting(true) : undefined}
        deleteLabel="Delete Copy"
        notice={
          save.error && (
            <Notice
              tone="danger"
              title="The Copy wasn't saved"
              actions={
                isStale(save.error) && (
                  <Button icon="retry" onClick={() => void reload()}>
                    Reload
                  </Button>
                )
              }
            >
              {isStale(save.error) ? staleMessage("Copy") : errorMessage(save.error)}
            </Notice>
          )
        }
      >
        {query.isPending ? (
          <Stack>
            {Array.from({ length: 6 }, (_, i) => (
              <Skeleton key={i} />
            ))}
          </Stack>
        ) : query.isError && errorCode(query.error) === "not_found" ? (
          <EmptyState icon={SearchX} title="No such Copy">
            It may have been deleted.
          </EmptyState>
        ) : query.isError ? (
          <Notice
            tone="danger"
            title="Couldn't load the Copy"
            actions={<RetryButton onClick={() => void query.refetch()} />}
          >
            {errorMessage(query.error)}
          </Notice>
        ) : null}
      </Sheet>
      {copy && edit && (
        <DeleteCopy
          copy={copy}
          username={edit.base.discogs_instance_id != null ? from?.discogs_username : undefined}
          open={deleting}
          onOpenChange={setDeleting}
          onDeleted={() => {
            dirtyNow.current = false;
            settle();
            onClose();
          }}
        />
      )}
      <Confirm
        open={confirmingMove}
        onOpenChange={setConfirmingMove}
        danger
        title={itemMove?.to ? "Move its Discogs item too?" : "Remove its Discogs item too?"}
        description={
          itemMove?.to
            ? `The Copy is item ${edit?.base.discogs_instance_id} of ${itemMove.from}'s Discogs collection. Moving it to ${to?.name} adds it to ${itemMove.to}'s collection, then removes it from ${itemMove.from}'s. The History can't undo what's removed there.`
            : `The Copy is item ${edit?.base.discogs_instance_id} of ${itemMove?.from}'s Discogs collection. ${to?.name ?? "The other Collection"} isn't linked to Discogs, so moving it there removes it from ${itemMove?.from}'s collection. The History can't undo what's removed there.`
        }
        action={itemMove?.to ? "Move it on Discogs too" : "Remove it from Discogs too"}
        actionIcon="check"
        cancel="Cancel"
        onConfirm={() => {
          setConfirmingMove(false);
          saveNow();
        }}
      />
      <DiscardConfirm
        open={leaving.status === "blocked"}
        name="this Copy"
        onKeepEditing={() => leaving.reset?.()}
        onDiscard={() => leaving.proceed?.()}
      />
    </>
  );
}

/** Asks before deleting the Copy, and whether to take its item off Discogs too. */
function DeleteCopy({
  copy,
  username,
  open,
  onOpenChange,
  onDeleted,
}: {
  copy: Copy;
  /** Whose Discogs collection it's an item of, if it is one. */
  username: string | null | undefined;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onDeleted: () => void;
}) {
  const queryClient = useQueryClient();
  const [fromDiscogs, setFromDiscogs] = useState(false);
  const remove = useMutation({
    ...deleteCopyMutation(),
    onSuccess: () => {
      toast("Copy deleted");
      onDeleted();
      // Once the Sheet has closed, which still shows it.
      setTimeout(() => queryClient.removeQueries({ queryKey: getCopyQueryKey({ path: { id: copy.id } }) }), 1000);
    },
  });
  const run = () =>
    remove.mutate({
      path: { id: copy.id },
      query: username && fromDiscogs ? { remove_from_discogs: true } : undefined,
    });
  return (
    <Confirm
      open={open}
      onOpenChange={(next) => {
        if (!next) remove.reset();
        onOpenChange(next);
      }}
      title={`Delete this Copy of ${copy.release.title.display.value}?`}
      description={`Its Discs and their Conditions go with it. The Release stays, with any other Copies of it.${
        copy.photo_count > 0 ? " The History can bring the Copy back, but not its Photos' pictures." : ""
      }`}
      action="Delete Copy"
      cancel="Cancel"
      danger
      busy={remove.isPending}
      onConfirm={run}
      notice={
        remove.error && (
          <Notice tone="danger" title="The Copy wasn't deleted">
            {errorMessage(remove.error)}
          </Notice>
        )
      }
    >
      {username && (
        <CheckboxField
          label={`Also remove it from ${username}'s Discogs collection`}
          description={`It's item ${copy.discogs_instance_id} there. Otherwise it stays. The History can't undo removing it there.`}
          checked={fromDiscogs}
          onCheckedChange={setFromDiscogs}
        />
      )}
    </Confirm>
  );
}
