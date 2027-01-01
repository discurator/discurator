// What follows once a Mirror has taken over from its source (#1203, #1177,
// ADR 0021; design: "The day the source is lost"). The library that took over
// says that it did, and that it needs a Mirror of its own. The old source
// says so too, and has the two ways on: a Mirror of the new one, if its
// machine comes back, or forgotten, with every Holding only it has listed
// first. No file is touched by either word.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import {
  Button,
  Card,
  CheckboxField,
  Confirm,
  Dialog,
  ItemRow,
  ItemRows,
  Notice,
  Row,
  ShowAllButton,
  Stack,
  Text,
  TextLink,
  toast,
} from "kumimono";
import { ArrowUpToLine, CircleCheck, Eraser, FolderSync } from "lucide-react";
import { useState } from "react";

import type { Agent, LackingKind, MediaLibrary } from "@/client";
import { forgetMediaLibraryMutation } from "@/client/@tanstack/react-query.gen";
import { useAgents, useMediaLibraries } from "@/components/jobs/hooks";
import { filesText, type Lacking, lackingId, lackingOptions } from "@/components/media-libraries/lacking";
import { count, isMirror } from "@/components/media-libraries/mirrors";
import { MakeMirrorDialog } from "@/components/settings/make-mirror";
import { ErrorAlert } from "@/components/states";
import { nameList, useIsAdmin } from "@/lib/admin";
import { useCollections } from "@/lib/catalogue";
import { errorMessage, formatNumber } from "@/lib/format";
import { useStored } from "@/lib/stored";

const dismissedKey = "discurator.took-over-dismissed";

const isIds = (value: unknown): value is number[] =>
  Array.isArray(value) && value.every((id) => typeof id === "number");

/**
 * On the page of a library that took over, until its old source is forgotten
 * or follows it, or the notice is dismissed in this browser.
 */
export function TookOver({ library }: { library: MediaLibrary }) {
  const admin = useIsAdmin();
  const libraries = useMediaLibraries();
  const agents = useAgents();
  const [dismissed, setDismissed] = useStored<number[]>(dismissedKey, [], isIds);
  const olds = [...libraries.values()].filter((old) => old.taken_over_by === library.id && !dismissed.includes(old.id));
  if (olds.length === 0) return null;
  const online = (it: MediaLibrary) => agents.get(it.agent_id)?.online === true;
  const mirrors = library.followed_by.map((id) => libraries.get(id)).filter(isMirror);
  const covered = mirrors.some((mirror) => online(mirror) && mirror.follows.held_back !== "dry_run");
  const only = !covered && !olds.some(online);
  return (
    <Notice
      tone="success"
      icon={CircleCheck}
      role="note"
      title={`It took over from ${nameList(olds.map((old) => old.name))}`}
      onDismiss={() => setDismissed([...dismissed, ...olds.map((old) => old.id)])}
      actions={
        admin &&
        !covered && (
          <Button icon={FolderSync} link={<Link to="/settings/media-libraries/new" search={{ mirror_of: library.id }} />}>
            Mirror it…
          </Button>
        )
      }
    >
      Rips, Scans and renames work here now.{" "}
      {!covered &&
        `It has no Mirror${mirrors.length > 0 ? " that's running" : ""}${only ? ", so this is the only copy" : ""}${admin ? ": set up a new one when you can" : ""}. `}
      What happens to{" "}
      {olds.length === 1 ? (
        <>
          {olds[0].name} is decided on{" "}
          <TextLink link={<Link to="/media-libraries/$id" params={{ id: olds[0].id }} />}>its page</TextLink>.
        </>
      ) : (
        "them is decided on their pages."
      )}
    </Notice>
  );
}

/** On the old source's page: what took its place, and what can become of it. */
export function TakenOver({ library, agent }: { library: MediaLibrary; agent: Agent | undefined }) {
  const admin = useIsAdmin();
  const successor = useMediaLibraries().get(library.taken_over_by ?? 0);
  if (!successor) return null;
  return (
    <>
      <Notice
        icon={ArrowUpToLine}
        role="note"
        title={
          <>
            <TextLink link={<Link to="/media-libraries/$id" params={{ id: successor.id }} />}>{successor.name}</TextLink> took over
            from this Media library
          </>
        }
      >
        Rips and Scans go there now.{" "}
        {admin ? "What happens here is up to you, and there's no hurry." : "An Administrator decides what happens here."}
      </Notice>
      {admin && <ComesBack library={library} agent={agent} successor={successor} />}
      {admin && <Gone library={library} agent={agent} successor={successor} />}
    </>
  );
}

type Around = { library: MediaLibrary; agent: Agent | undefined; successor: MediaLibrary };

function ComesBack({ library, agent, successor }: Around) {
  const [open, setOpen] = useState(false);
  const navigate = useNavigate();
  const machine = agent?.name ?? "its machine";
  return (
    <Card icon={FolderSync} title={agent?.online ? "Keep it as a Mirror" : `If ${machine} comes back`}>
      <Text>
        It can become a Mirror of {successor.name}. Only what differs is copied, and you see what happens to each file first.
      </Text>
      <Row>
        <Button
          icon={FolderSync}
          disabledReason={agent?.online ? undefined : `${machine} is offline`}
          onClick={() => setOpen(true)}
        >
          Make it a Mirror…
        </Button>
      </Row>
      {open && (
        <MakeMirrorDialog
          library={library}
          others={[successor]}
          // Its settings show the dry run.
          beforeLeave={() => void navigate({ to: "/settings/media-libraries/$id", params: { id: String(library.id) } })}
          onClose={() => setOpen(false)}
        />
      )}
    </Card>
  );
}

function Gone({ library, agent, successor }: Around) {
  const [open, setOpen] = useState(false);
  const libraries = useMediaLibraries();
  // What only this one has is known before it is asked about.
  const lacking = useQuery(lackingOptions(successor.id, library.id));
  const followers = library.followed_by.map((id) => libraries.get(id)?.name ?? "Another Media library");
  return (
    <Card icon={Eraser} title={agent?.online ? "Forget it" : "If it's gone for good"}>
      <Text>
        {agent?.online ? "" : "Forget it: "}Discurator deletes this Media library
        {library.holding_count > 0 && ` and its ${count(library.holding_count, "Holding")}`} from its records. No file is
        touched, here or on {agent?.name ?? "its machine"}.
      </Text>
      {followers.length > 0 && (
        <Text size="small" muted>
          {nameList(followers)} still {followers.length === 1 ? "mirrors" : "mirror"} it. Delete{" "}
          {followers.length === 1 ? "that Mirror" : "those Mirrors"} first.
        </Text>
      )}
      {lacking.isError ? (
        <ErrorAlert title={`Couldn't load what ${successor.name} lacks of it`} onRetry={() => void lacking.refetch()}>
          {errorMessage(lacking.error)}
        </ErrorAlert>
      ) : (
        <Row>
          <Button
            variant="danger-subtle"
            icon={Eraser}
            busy={lacking.isPending}
            disabledReason={followers.length > 0 ? "It still has Mirrors" : undefined}
            onClick={() => setOpen(true)}
          >
            {`Forget ${library.name}…`}
          </Button>
        </Row>
      )}
      {open && lacking.data && (
        <Forget library={library} agent={agent} successor={successor} lacking={lacking.data} onClose={() => setOpen(false)} />
      )}
    </Card>
  );
}

/** How many of the Holdings only the old one has show before Show all, and at most. */
const FIRST = 3;
const MOST = 500;

/** What the library that took over lacks of one, where it has something. */
const lackingAfter: Partial<Record<LackingKind, string>> = {
  incomplete: "Some of its files",
  outdated: "Other audio there",
  staged_rip: "Rip still staged",
};

function Forget({ library, agent, successor, lacking, onClose }: Around & { lacking: Lacking; onClose: () => void }) {
  const { holdings: only, rows } = lacking;
  // The number agreed to, so that one that changes behind the tick isn't.
  const [agreed, setAgreed] = useState<number>();
  const [all, setAll] = useState(false);
  const collections = (useCollections().data ?? []).filter((it) => it.default_media_library_id === library.id);
  const cache = useQueryClient();
  const navigate = useNavigate();
  const forget = useMutation({
    ...forgetMediaLibraryMutation(),
    onSuccess: async () => {
      await navigate({ to: "/media-libraries/$id", params: { id: successor.id } });
      void cache.invalidateQueries({ queryKey: [{ _id: "listMediaLibraries" }] });
      void cache.invalidateQueries({ queryKey: [{ _id: "listCollections" }] });
      toast.success(`Forgot ${library.name}`, { description: "Its files are as they were." });
    },
    // It may have more by now that the other lacks, or something is under way in it.
    onError: () => void cache.invalidateQueries({ queryKey: [{ _id: "listMediaLibraryLacking" }] }),
  });
  const act = () => forget.mutate({ path: { id: library.id }, body: { lacking_holdings: only } });
  const its = library.holding_count;
  const description = [
    its > 0 ? `Its ${count(its, "Holding")} ${its === 1 ? "is" : "are"} deleted from Discurator, and it's gone from the list.` : "It's gone from the list.",
    // It goes by the audio, so an album whose music is there on another one counts.
    only === 0 && its > 0 && `${successor.name} has all ${its === 1 ? "its" : "their"} music.`,
    "No file is touched, and your Releases, Copies and Rips stay.",
    collections.length > 0 &&
      `${nameList(collections.map((it) => it.name))} ${collections.length === 1 ? "has" : "have"} no default Media library afterwards.`,
  ]
    .filter(Boolean)
    .join(" ");
  const notice = forget.isError ? (
    <Notice tone="danger" title={`Couldn't forget ${library.name}`}>
      {errorMessage(forget.error)}
    </Notice>
  ) : undefined;
  const title = `Forget ${library.name}?`;
  if (only === 0) {
    return (
      <Confirm
        open
        onOpenChange={(open) => !open && onClose()}
        title={title}
        description={description}
        action={`Forget ${library.name}`}
        actionIcon={Eraser}
        cancel="Cancel"
        danger
        busy={forget.isPending}
        notice={notice}
        onConfirm={act}
      />
    );
  }
  const shown = rows.slice(0, all ? MOST : FIRST);
  const none = rows.every((it) => it.kind === "missing");
  return (
    <Dialog
      open
      onOpenChange={(open) => !open && onClose()}
      size="lg"
      title={title}
      description={description}
      cancel="Cancel"
      notice={notice}
      action={
        <Button
          variant="danger"
          icon={Eraser}
          busy={forget.isPending}
          disabledReason={agreed === only ? undefined : `Tick first that ${only === 1 ? "it is" : "they are"} forgotten too`}
          onClick={act}
        >
          {`Forget ${library.name} and ${count(only, "Holding")}`}
        </Button>
      }
    >
      <Stack>
        <Notice
          tone="warning"
          role="note"
          title={`${successor.name} ${none ? "doesn't have" : "lacks files of"} ${its === 1 ? "it" : `${formatNumber(only)} of them`}`}
        >
          Once forgotten, Discurator no longer knows where {only === 1 ? "its" : "their"} files were. If{" "}
          {agent?.name ?? "its machine"}'s disk may still be readable, keep {library.name} for now.
        </Notice>
        <ItemRows label={`Only in ${library.name}`}>
          {shown.map((it) => (
            <ItemRow
              key={lackingId(it)}
              title={it.title.display.value}
              description={[it.artist_credit?.display, lackingAfter[it.kind]].filter(Boolean).join(" · ")}
              detail={filesText(it)}
            />
          ))}
        </ItemRows>
        {rows.length > shown.length && (
          <Text size="small" muted>
            and {formatNumber(rows.length - shown.length)} more.
          </Text>
        )}
        <Row>
          <ShowAllButton total={rows.length} limit={FIRST} open={all} onOpenChange={setAll} />
        </Row>
        <CheckboxField
          checked={agreed === only}
          onCheckedChange={(on) => setAgreed(on ? only : undefined)}
          label={only === 1 ? "Forget this Holding too" : `Forget these ${formatNumber(only)} Holdings too`}
        />
      </Stack>
    </Dialog>
  );
}
