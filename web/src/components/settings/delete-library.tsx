// Deleting a Media library, from its settings (#1300). The server says how
// many Holdings it forgets with it, and what has to end first: while anything
// does, that is what the dialog says, and it has no button that would be
// refused. No file is touched. A Mirror (#1200) goes with its Holdings, whose
// files its source has.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import {
  Button,
  Code,
  Confirm,
  Dialog,
  ItemRow,
  ItemRows,
  type LinkElement,
  Notice,
  Stack,
  Text,
  toast,
} from "kumimono";
import {
  ArrowLeftRight,
  ArrowUpToLine,
  Disc3,
  FileMusic,
  FolderSync,
  ListChecks,
  ListTodo,
  type LucideIcon,
  ScanSearch,
  Trash2,
} from "lucide-react";
import { useState } from "react";

import type { Deletion, MediaLibrary, Obstacle } from "@/client";
import { deleteMediaLibraryMutation, getMediaLibraryDeletionOptions } from "@/client/@tanstack/react-query.gen";
import { useAgents, useMediaLibraries } from "@/components/jobs/hooks";
import { count } from "@/components/media-libraries/mirrors";
import { ErrorAlert, RowsSkeleton } from "@/components/states";
import { nameList } from "@/lib/admin";
import { useCollections } from "@/lib/catalogue";
import { bytes, errorMessage } from "@/lib/format";

export function DeleteLibrary({ library, beforeLeave }: { library: MediaLibrary; beforeLeave: () => void }) {
  const [open, setOpen] = useState(false);
  const close = () => setOpen(false);
  return (
    <>
      <Button variant="danger-subtle" icon={Trash2} aria-label="Delete Media library" onClick={() => setOpen(true)}>
        Delete…
      </Button>
      {open &&
        (library.follows ? (
          <DeleteMirror library={library} beforeLeave={beforeLeave} onClose={close} />
        ) : (
          <DeleteOrdinary library={library} beforeLeave={beforeLeave} onClose={close} />
        ))}
    </>
  );
}

type Asking = { library: MediaLibrary; beforeLeave: () => void; onClose: () => void };

function useDelete({ library, beforeLeave }: Asking) {
  const navigate = useNavigate();
  const cache = useQueryClient();
  return useMutation({
    ...deleteMediaLibraryMutation(),
    onSuccess: () => {
      void cache.invalidateQueries({ queryKey: [{ _id: "listMediaLibraries" }] });
      toast.success(`Deleted ${library.name}`, { description: "Its files are as they were." });
      beforeLeave();
      void navigate({ to: "/settings/media-libraries" });
    },
    // It may have more Holdings by now, or something may be in the way.
    onError: () => void cache.invalidateQueries({ queryKey: [{ _id: "getMediaLibraryDeletion" }] }),
  });
}

function DeleteMirror(asking: Asking) {
  const { library, onClose } = asking;
  const agent = useAgents().get(library.agent_id);
  const source = useMediaLibraries().get(library.follows?.source_media_library_id ?? 0);
  const remove = useDelete(asking);
  return (
    <Confirm
      open
      onOpenChange={(open) => !open && onClose()}
      title={`Delete ${library.name}?`}
      description={`Discurator stops keeping it in step and forgets its ${count(library.holding_count, "Holding")}. Its files stay in ${library.root_path} on ${agent?.name ?? "its Agent"}, and ${source?.name ?? "its source"} isn't touched.${
        library.trash_size > 0 ? " What's in its trash can't be restored from here any more." : ""
      }`}
      action="Delete Mirror"
      cancel="Cancel"
      danger
      busy={remove.isPending}
      notice={remove.isError ? <Notice tone="danger">{errorMessage(remove.error)}</Notice> : undefined}
      onConfirm={() => remove.mutate({ path: { id: library.id } })}
    />
  );
}

function DeleteOrdinary(asking: Asking) {
  const { library, onClose } = asking;
  // What was in the way when it was last asked about may have ended.
  const deletion = useQuery({
    ...getMediaLibraryDeletionOptions({ path: { id: library.id } }),
    staleTime: 0,
    refetchOnWindowFocus: "always",
  });
  const title = `Delete ${library.name}?`;
  const change = (open: boolean) => !open && onClose();
  if (deletion.data?.in_the_way.length) {
    return <InTheWay library={library} obstacles={deletion.data.in_the_way} onClose={onClose} />;
  }
  if (deletion.data) return <Ask {...asking} deletion={deletion.data} />;
  return (
    <Dialog open onOpenChange={change} title={title}>
      {deletion.isError ? (
        <ErrorAlert title="Couldn't look at what's in it" onRetry={() => void deletion.refetch()}>
          {errorMessage(deletion.error)}
        </ErrorAlert>
      ) : (
        <RowsSkeleton rows={2} />
      )}
    </Dialog>
  );
}

function Ask({ deletion, ...asking }: Asking & { deletion: Deletion }) {
  const { library, onClose } = asking;
  const agent = useAgents().get(library.agent_id);
  const defaults = (useCollections().data ?? []).filter((it) => it.default_media_library_id === library.id);
  const remove = useDelete(asking);
  const { holdings } = deletion;
  return (
    <Dialog
      open
      onOpenChange={(open) => !open && onClose()}
      title={`Delete ${library.name}?`}
      cancel="Cancel"
      notice={
        remove.isError ? (
          <Notice tone="danger" title={`Couldn't delete ${library.name}`}>
            {errorMessage(remove.error)}
          </Notice>
        ) : undefined
      }
      action={
        <Button
          variant="danger"
          icon={Trash2}
          busy={remove.isPending}
          onClick={() => remove.mutate({ path: { id: library.id }, query: { forget_holdings: holdings } })}
        >
          Delete Media library
        </Button>
      }
    >
      <Stack>
        <Text>
          Discurator forgets this Media library{holdings > 0 && ` and its ${count(holdings, "Holding")}`}. No file is touched:{" "}
          {holdings > 0 ? "they all stay" : "what's there stays"} in <Code>{library.root_path}</Code> on{" "}
          {agent?.name ?? "its Agent"}.{holdings > 0 && " Your Releases, Copies and Rips stay too."}
        </Text>
        {holdings > 0 && (
          <Notice tone="warning" role="note" title="What you lose">
            <Stack gap="related">
              <Text>
                Which Release {holdings === 1 ? "its" : "each album's"} files are of, and which Rip they came from. A Scan of the
                same folder finds {holdings === 1 ? "the album" : "the albums"} again, for you to match and confirm once more.
              </Text>
              <Text>Its lists of Scans, Bulk jobs and Transfers.</Text>
              <Text>
                Undoing this in the history brings back the Media library and its settings, but not its{" "}
                {holdings === 1 ? "Holding" : "Holdings"}.
              </Text>
            </Stack>
          </Notice>
        )}
        {library.trash_size > 0 && (
          <Text size="small" muted>
            The {bytes(library.trash_size)} in its trash stay on the disk, and Discurator no longer empties it.
          </Text>
        )}
        {defaults.length > 0 && (
          <Text size="small" muted>
            {nameList(defaults.map((it) => it.name))} {defaults.length === 1 ? "has" : "have"} no default Media library
            afterwards.
          </Text>
        )}
      </Stack>
    </Dialog>
  );
}

/** What has to end first, each with where that is done. */
function InTheWay({
  library,
  obstacles,
  onClose,
}: {
  library: MediaLibrary;
  obstacles: Obstacle[];
  onClose: () => void;
}) {
  const libraries = useMediaLibraries();
  return (
    <Dialog
      open
      onOpenChange={(open) => !open && onClose()}
      title={`${library.name} can't be deleted yet`}
      description={obstacles.length === 1 ? "This has to be settled first." : "These have to be settled first."}
      cancel="Close"
    >
      {/* On its own the list would be squeezed on a phone, not scrolled: it hides its overflow. */}
      <Stack>
        <ItemRows label="In the way">
          {obstacles.map((it) => {
            const { icon, title, description, action, link } = inWords(it, library, libraries);
            return (
              <ItemRow key={it.kind} icon={icon} title={title} description={description} action={{ label: action, link }} />
            );
          })}
        </ItemRows>
      </Stack>
    </Dialog>
  );
}

type Words = { icon: LucideIcon; title: string; description: string; action: string; link: LinkElement };

function inWords(it: Obstacle, library: MediaLibrary, libraries: Map<number, MediaLibrary>): Words {
  const one = it.count === 1;
  const them = one ? "it" : "them";
  const its = { id: library.id };
  switch (it.kind) {
    case "follower": {
      const names = [...libraries.values()]
        .filter((other) => other.follows?.source_media_library_id === library.id)
        .map((other) => other.name);
      return {
        icon: FolderSync,
        title: names.length ? `${nameList(names)} ${one ? "is its Mirror" : "are its Mirrors"}` : `It has ${count(it.count, "Mirror")}`,
        description: `Delete ${them} first, or have one take over.`,
        action: "Open Mirror",
        link: <Link to="/media-libraries/$id" params={{ id: it.id }} />,
      };
    }
    case "taken_over": {
      const name = libraries.get(it.id)?.name ?? "Another Media library";
      return {
        icon: ArrowUpToLine,
        title: `${name} took over from it`,
        description: `Forget it on its own page, which says what ${name} lacks of it.`,
        action: "Open Media library",
        link: <Link to="/media-libraries/$id" params={its} />,
      };
    }
    case "rip_session":
      return {
        icon: Disc3,
        title: one ? "A disc is being ripped into it" : `${it.count} discs are being ripped into it`,
        description: `Stop ${them}, or let ${them} finish.`,
        action: "Open Ripping",
        link: <Link to="/ripping" />,
      };
    case "staged_rip":
      return {
        icon: FileMusic,
        title: `${count(it.count, "Rip")} ${one ? "waits" : "wait"} in it to be finished`,
        description: `Finish or discard ${them}${one ? "" : ", starting with this one"}.`,
        action: "Open Release",
        link: <Link to="/releases/$id" params={{ id: it.release_id ?? 0 }} search={{ tab: "files" }} />,
      };
    case "unsent_rip":
      return {
        icon: FileMusic,
        title: `${count(it.count, "Rip")} for it ${one ? "is" : "are"} still where ${one ? "it was" : "they were"} ripped`,
        description: `Sending ${them} failed. Retry or stop the ${one ? "Transfer" : "Transfers"}.`,
        action: "Open Transfers",
        link: <Link to="/jobs/transfers" search={{ view: "failed", library: library.id }} />,
      };
    case "scan":
      return {
        icon: ScanSearch,
        title: "A Scan hasn't ended",
        description: "Stop it, or let it finish.",
        action: "Open Scan",
        link: <Link to="/media-libraries/$id/scan" params={its} />,
      };
    case "transfer":
      return {
        icon: ArrowLeftRight,
        title: `${count(it.count, "Transfer")} into it or out of it ${one ? "hasn't" : "haven't"} ended`,
        description: `Stop ${them}, or let ${them} finish.`,
        action: "Open Transfers",
        link: <Link to="/jobs/transfers" search={{ library: library.id }} />,
      };
    case "bulk_job":
      return {
        icon: ListTodo,
        title: `${count(it.count, "Bulk job")} ${one ? "hasn't" : "haven't"} ended`,
        description: `Stop ${them}, or let ${them} finish.`,
        action: "Open Bulk job",
        link: <Link to="/jobs/bulk/$id" params={{ id: it.id }} />,
      };
    case "job":
      return {
        icon: ListChecks,
        title: `${count(it.count, "Job")} on its files ${one ? "hasn't" : "haven't"} ended`,
        description: `Stop ${them}, or let ${them} finish.`,
        action: one ? "Open Job" : "Open Jobs",
        link: <Link to="/jobs" search={{ agent: library.agent_id, ...(one && { job: it.id }) }} />,
      };
  }
}
