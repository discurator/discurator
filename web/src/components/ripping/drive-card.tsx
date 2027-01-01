// A Drive card (design: "Ripping · two Drives at once", "Ripping · a Drive
// card in every state"; design system: Drive card): the Drive's name, model
// and offset, its state, and what to do next for the disc in it.

import { useMutation, useQueries, useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Badge,
  Button,
  Card,
  Code,
  Confirm,
  Notice,
  ObjectLine,
  type ObjectLineProps,
  ProgressBar,
  RadioCards,
  RetryButton,
  SegmentedField,
  Stack,
  type StatusTone,
  Subheading,
  Text,
  TextButton,
  TextLink,
  Time,
  toast,
} from "kumimono";
import { ArrowDownToLine, Disc3, DiscAlbum, Eject, FolderOpen, type LucideIcon, Unplug } from "lucide-react";
import { type ReactNode, useState } from "react";

import type { Agent, Candidate, Drive, Holding, MediaLibrary, Release, Rip, RipSession, SessionFinish } from "@/client";
import {
  cancelRipMutation,
  discardRipMutation,
  ejectDriveMutation,
  getCopyOptions,
  getReleaseOptions,
  getRipOptions,
  listReleaseHoldingsOptions,
  loadDriveMutation,
  lookUpDiscIdOptions,
  startRipMutation,
} from "@/client/@tanstack/react-query.gen";
import { coverImage } from "@/components/browse/list-parts";
import type { Verdict } from "@/components/browse/rips";
import { ConditionBadge } from "@/components/catalogue/badges";
import { VerdictStatus, verdictSign } from "@/components/catalogue/verdicts";
import { useJobSummary } from "@/components/jobs/hooks";
import { offsetText, verdictReason } from "@/components/release/rips";
import { driveName, DriveSettingsButton, useDriveSettings } from "@/components/settings/drives";
import { StopConfirm } from "@/components/stop-confirm";
import { useIsAdmin } from "@/lib/admin";
import { pathText, useLocations } from "@/lib/catalogue";
import { day, errorMessage, serverMessage } from "@/lib/format";
import { stoppedWord } from "@/lib/stopped";

import { ReviewDialog } from "./review";
import {
  librariesFor,
  progressFraction,
  sessionTitle,
  startedCandidate,
  suggestedLibrary,
  trackLine,
  waitsForReview,
} from "./sessions";
import { LibraryField } from "./library-field";
import { TrackGrid } from "./track-grid";
import { UnknownDiscDialog } from "./unknown-disc";

/** The Drive's state, as a Badge at the right of the card's header. */
type State = { tone: StatusTone; word: string; icon?: LucideIcon; running?: boolean };

const states = {
  empty: { tone: "neutral", word: "Empty" },
  waiting: { tone: "warning", word: "Waiting for you" },
  ready: { tone: "warning", word: "Ready" },
  ripping: { tone: "info", word: "Ripping", running: true },
  finishing: { tone: "info", word: "Finishing", running: true },
  discarding: { tone: "info", word: "Discarding", running: true },
  failed: { tone: "danger", word: "Failed" },
  absent: { tone: "neutral", word: "Absent" },
  offline: { tone: "neutral", word: "Offline" },
} satisfies Record<string, State>;

const verdictState = (verdict: Verdict): State => {
  const { label, ...look } = verdictSign(verdict);
  return { ...look, word: label };
};

/** The tray buttons and the Rip actions, with a toast when the server refuses. */
function useActions(drive: Drive) {
  const fail = (what: string) => (error: unknown) => toast.danger(what, { description: errorMessage(error) });
  const eject = useMutation({ ...ejectDriveMutation(), onError: fail("The tray didn't open") });
  const load = useMutation({ ...loadDriveMutation(), onError: fail("The tray didn't close") });
  const start = useMutation({ ...startRipMutation(), onError: fail("The Rip didn't start") });
  const stop = useMutation({ ...cancelRipMutation(), onError: fail("The Rip didn't stop") });
  const path = { id: drive.id };
  return {
    eject: () => eject.mutate({ path }),
    ejecting: eject.isPending,
    load: () => load.mutate({ path }),
    loading: load.isPending,
    start: (session: RipSession, body: { disc_id: number; media_library_id: number; finish: SessionFinish }) =>
      start.mutate({ path: { id: session.id }, body }),
    starting: start.isPending,
    stop: (session: RipSession, onSettled: () => void) => stop.mutate({ path: { id: session.id } }, { onSettled }),
    stopping: stop.isPending,
  };
}

type Actions = ReturnType<typeof useActions>;

export function DriveCard({
  agent,
  drive,
  session,
  libraries,
}: {
  agent: Agent;
  drive: Drive;
  /** The session whose disc is in it, or whose Rip still runs. */
  session: RipSession | undefined;
  libraries: MediaLibrary[];
}) {
  const actions = useActions(drive);
  const options = librariesFor(drive, libraries);
  const rip = useQuery({
    ...getRipOptions({ path: { id: session?.rip_id ?? 0 } }),
    enabled: session?.state === "ripped" && session.rip_id != null,
  }).data;
  const jobId = rip?.staged?.job_id ?? undefined;
  const discarding = useJobSummary(jobId, jobId != null).data?.kind === "discard_rip";
  /** The Rip whose disc the User chose to rip again: the start form shows instead. */
  const [againFor, setAgainFor] = useState<number | null>(null);
  const machine = [
    `${drive.vendor} ${drive.model}`.trim(),
    drive.offset == null ? "offset unknown" : `offset ${offsetText(drive.offset)}`,
  ];

  const canRipAgain = !!session?.in_drive && session.state === "ripped" && session.candidates.length > 0;
  if (session && canRipAgain && againFor === session.rip_id) {
    return (
      <StartCard
        agent={agent}
        drive={drive}
        session={session}
        libraries={options}
        actions={actions}
        machine={machine}
        onBack={() => setAgainFor(null)}
      />
    );
  }

  let state: State;
  let body: ReactNode;
  let buttons: ReactNode = null;
  const eject = (
    <Button icon={Eject} busy={actions.ejecting} onClick={actions.eject}>
      Eject
    </Button>
  );

  if (!drive.present) {
    state = states.absent;
    body = (
      <ObjectLine
        size="lg"
        picture={{ placeholder: Unplug }}
        title="Not connected"
        description={`Plug it back in and it reappears with its offset. Last seen ${day(drive.last_seen_at)}.`}
      />
    );
  } else if (!agent.online) {
    state = states.offline;
    body = (
      <ObjectLine
        size="lg"
        picture={{ placeholder: Unplug }}
        title={`${agent.name} is offline`}
        description={
          <>
            The Drive comes back when it reconnects.
            {agent.last_seen_at && (
              <>
                {" "}
                Last seen <Time value={agent.last_seen_at} display="relative" />.
              </>
            )}
          </>
        }
      />
    );
  } else if (!session || (!session.in_drive && session.state !== "ripping")) {
    state = states.empty;
    body = (
      <ObjectLine
        size="lg"
        picture={{ placeholder: Disc3 }}
        title={drive.tray === "open" ? "Tray open" : "Insert a disc"}
        description={
          drive.tray === "open"
            ? "Put a disc in and close it. It's matched by disc ID as soon as it's read."
            : "It's matched by disc ID as soon as it's read."
        }
      />
    );
    // The button that does something (#438): Eject for a closed tray, Close
    // tray for an open one, both when the Agent can't tell (or is too old to).
    buttons = (
      <>
        {drive.tray !== "open" && eject}
        {drive.tray !== "closed" && (
          <Button icon={ArrowDownToLine} busy={actions.loading} onClick={actions.load}>
            Close tray
          </Button>
        )}
      </>
    );
  } else if (session.state === "inserted" && session.candidates.length === 0) {
    return (
      <UnknownCard
        agent={agent}
        drive={drive}
        session={session}
        libraries={options}
        actions={actions}
        machine={machine}
      />
    );
  } else if (session.state === "inserted") {
    // The start form draws its own buttons: its Start depends on what it holds.
    return (
      <StartCard
        agent={agent}
        drive={drive}
        session={session}
        libraries={options}
        actions={actions}
        machine={machine}
      />
    );
  } else if (session.state === "ripping") {
    state = states.ripping;
    body = <RippingBody session={session} libraries={options} />;
    buttons = <StopRip session={session} actions={actions} />;
  } else if (session.state === "ripped") {
    const library = options.find((l) => l.id === session.media_library_id);
    if (!rip) {
      state = states.finishing;
      body = (
        <>
          <SessionLine session={session} />
          <Text>Recording the Rip…</Text>
        </>
      );
    } else if (waitsForReview(session, rip)) {
      state = verdictState("suspect");
      body = (
        <>
          <SessionLine session={session} />
          <Text>
            The Rip needs a look: {lowerFirst(verdictReason(rip))}. The files are staged.{" "}
            {session.finish?.outcome === "replace"
              ? "The old Holding wasn't replaced."
              : "Nothing went into a Holding yet."}
          </Text>
          <TrackGrid session={session} verification={rip.verification.tracks} />
        </>
      );
      buttons = <SuspectActions session={session} rip={rip} drive={drive} agent={agent} actions={actions} />;
    } else if (rip.staged?.job_id != null) {
      state = discarding ? states.discarding : states.finishing;
      body = (
        <>
          <SessionLine session={session} />
          <Text>
            {discarding
              ? "Discarding the staged files"
              : `Tagging and moving into ${library?.name ?? "the Media library"}`}
            . The disc can come out now.
          </Text>
          <TrackGrid session={session} verification={rip.verification.tracks} />
        </>
      );
      buttons = eject;
    } else {
      const settled = rip.verdict === "suspect";
      state = verdictState(rip.verdict);
      body = (
        <>
          <SessionLine session={session} />
          <Text>
            {settled ? "The Suspect Rip is dealt with" : `It's in ${library?.name ?? "its Media library"}`}.{" "}
            {verdictReason(rip)}.
          </Text>
          <TrackGrid session={session} verification={rip.verification.tracks} />
        </>
      );
      const candidate = startedCandidate(session);
      buttons = (
        <>
          {candidate && (
            <Button icon={DiscAlbum} link={<Link to="/releases/$id" params={{ id: candidate.release_id }} />}>
              Open Release
            </Button>
          )}
          {settled && eject}
          {canRipAgain && (
            <Button icon="retry" variant={settled ? "primary" : "outline"} onClick={() => setAgainFor(session.rip_id ?? null)}>
              Rip again
            </Button>
          )}
          {!settled && eject}
        </>
      );
    }
  } else if (session.state === "failed") {
    state = states.failed;
    body = (
      <>
        <SessionLine session={session} />
        <Text>
          It didn't rip. {session.message ?? "The Agent stopped."} Clean the disc and try again, or rip it in another
          Drive.
        </Text>
      </>
    );
    buttons = (
      <>
        {eject}
        <RipAgain session={session} actions={actions} label="Retry" />
      </>
    );
  } else {
    state = { tone: "neutral", word: stoppedWord(session.stopped_by) };
    body = (
      <>
        <SessionLine session={session} />
        <Text>Rip stopped. Nothing was saved, and the disc is still in the Drive.</Text>
      </>
    );
    buttons = (
      <>
        {eject}
        <RipAgain session={session} actions={actions} label="Rip again" />
      </>
    );
  }

  return (
    <Shell
      agent={agent}
      drive={drive}
      state={state}
      machine={machine}
      buttons={buttons ?? (session?.in_drive ? eject : null)}
    >
      {body}
    </Shell>
  );
}

/** "The passes differ" → "the passes differ", inside a sentence. */
function lowerFirst(text: string): string {
  return text.charAt(0).toLowerCase() + text.slice(1);
}

function Shell({
  agent,
  drive,
  state,
  machine,
  buttons,
  children,
}: {
  agent: Agent;
  drive: Drive;
  state: State;
  machine: string[];
  /** What to do, the likeliest last. */
  buttons: ReactNode;
  children: ReactNode;
}) {
  const admin = useIsAdmin();
  return (
    <Card
      level={3}
      title={driveName(drive)}
      description={
        <>
          {admin ? (
            <TextLink mono link={<Link to="/settings/agents/$id" params={{ id: String(agent.id) }} />}>
              {agent.name}
            </TextLink>
          ) : (
            <Code>{agent.name}</Code>
          )}{" "}
          · <Code>{machine.join(" · ")}</Code>
        </>
      }
      actions={
        <>
          <Badge tone={state.tone} icon={state.icon} running={state.running}>
            {state.word}
          </Badge>
          {admin && <DriveSettingsButton drive={drive} />}
        </>
      }
      footerActions={buttons}
    >
      {children}
    </Card>
  );
}

/** Stop Rip, which asks first. It can be asked again until the Agent says the Rip stopped. */
function StopRip({ session, actions }: { session: RipSession; actions: Actions }) {
  const [asking, setAsking] = useState(false);
  return (
    <>
      <Button icon="stop" variant="danger-subtle" onClick={() => setAsking(true)}>
        Stop Rip
      </Button>
      <StopConfirm
        what="Rip"
        description="It has to start again from the first Track."
        open={asking}
        onOpenChange={setAsking}
        busy={actions.stopping}
        onConfirm={() => actions.stop(session, () => setAsking(false))}
      />
    </>
  );
}

/** The disc of a session that has started: its Release's cover, title and a line about it. */
function SessionLine({ session, children }: { session: RipSession; children?: ReactNode }) {
  const candidate = startedCandidate(session);
  const copy = useQuery({
    ...getCopyOptions({ path: { id: candidate?.copy_id ?? 0 } }),
    enabled: candidate != null,
  }).data;
  const release = useQuery({
    ...getReleaseOptions({ path: { id: candidate?.release_id ?? 0 } }),
    enabled: candidate != null,
  }).data;
  return (
    <DiscLine
      image={copy?.release.front_image}
      title={sessionTitle(session)}
      description={[
        copy?.release.artist_credit.display,
        candidate?.collection_name,
        release && `Disc ${candidate?.medium_position} of ${release.media.length}`,
      ]}
    >
      {children}
    </DiscLine>
  );
}

/** Why a Drive can't rip yet, when its read offset isn't known. */
function OffsetNotice({ drive }: { drive: Drive }) {
  const admin = useIsAdmin();
  const { edit, dialog } = useDriveSettings();
  if (drive.offset != null) return null;
  return (
    <Notice tone="danger">
      This Drive's read offset isn't known, so it can't rip yet.{" "}
      {admin ? <TextButton onClick={() => edit(drive)}>Set it</TextButton> : "An Administrator can set it."}
      {dialog}
    </Notice>
  );
}

/** Start the session again as it was started: a re-rip, or another try. */
function RipAgain({ session, actions, label }: { session: RipSession; actions: Actions; label: string }) {
  if (!session.in_drive || session.disc_id == null || session.media_library_id == null) return null;
  const finish = session.finish ?? { outcome: "new" };
  return (
    <Button
      icon="retry"
      variant="primary"
      busy={actions.starting}
      onClick={() =>
        actions.start(session, {
          disc_id: session.disc_id!,
          media_library_id: session.media_library_id!,
          finish,
        })
      }
    >
      {label}
    </Button>
  );
}

// --- An unknown disc ---

/** How long after a failed lookup the card asks MusicBrainz again by itself. */
const lookUpAgainAfter = 60_000;

function UnknownCard({
  agent,
  drive,
  session,
  libraries,
  actions,
  machine,
}: {
  agent: Agent;
  drive: Drive;
  session: RipSession;
  libraries: MediaLibrary[];
  actions: Actions;
  machine: string[];
}) {
  const [open, setOpen] = useState(false);
  const lookup = useQuery({
    ...lookUpDiscIdOptions({ path: { disc_id: session.musicbrainz_id }, query: { toc: session.toc } }),
    // MusicBrainz is often busy for a while, and the disc needn't come out for it.
    refetchInterval: (query) => query.state.status === "error" && lookUpAgainAfter,
  });
  // A retry is pending again, with no error: Retry stays, and says it runs.
  const failed = lookup.isError || (lookup.isPending && lookup.errorUpdateCount > 0);
  const matches = lookup.data?.matches ?? [];
  const first = matches[0]?.release;
  // Releases here it may be: linked to one of the releases, or suggested
  // for one (#432). No Disc has the disc ID yet, so the User says which.
  const here = new Set(
    matches.flatMap((m) => [
      ...(m.release.release_id != null ? [m.release.release_id] : []),
      ...m.suggestions.map((s) => s.release.id),
    ]),
  ).size;
  const found = `${lookup.data?.matched_by === "toc" ? "MusicBrainz doesn't know this disc ID, but its table of contents is close to" : "MusicBrainz knows this disc ID:"} ${matches.length === 1 ? "1 release" : `${matches.length} releases`}`;
  return (
    <Shell
      agent={agent}
      drive={drive}
      state={states.waiting}
      machine={machine}
      buttons={
        <>
          <Button icon={Eject} busy={actions.ejecting} onClick={actions.eject}>
            Eject
          </Button>
          {failed ? (
            <RetryButton onClick={() => void lookup.refetch()} busy={lookup.isFetching} />
          ) : (
            <Button
              icon={here > 0 ? DiscAlbum : "add"}
              variant="primary"
              disabled={matches.length === 0 || drive.offset == null}
              onClick={() => setOpen(true)}
            >
              {here > 0 ? "Pick the Copy" : "New Release and Copy"}
            </Button>
          )}
        </>
      }
    >
      <ObjectLine
        size="lg"
        picture={{ placeholder: Disc3 }}
        title={first?.title ?? session.cd_text?.album?.title ?? "Unknown disc"}
        description={
          <>
            <Text size="small" muted>
              {first
                ? [first.artist, first.date?.slice(0, 4), first.country].filter(Boolean).join(" · ")
                : session.cd_text?.album?.performer}
            </Text>
            <Text size="small" muted>
              {session.tracks.length} Tracks · disc ID <Code>{session.musicbrainz_id}</Code>
            </Text>
          </>
        }
      />
      <Text>
        {lookup.isPending
          ? "Looking the disc ID up on MusicBrainz…"
          : lookup.isError
            ? `MusicBrainz didn't answer: ${serverMessage(lookup.error) ?? errorMessage(lookup.error)}. Leave the disc in: it's asked again every minute.`
            : matches.length === 0
              ? session.cd_text
                ? "MusicBrainz doesn't know this disc either, but it has CD-TEXT. Search for its Release on Add, add it, then put the disc in again."
                : "MusicBrainz doesn't know this disc either. Add its Release on Add, then put it in again."
              : here > 0
                ? `In Discurator already? ${found}, and ${here === 1 ? "1 Release here may be it" : `${here} Releases here may be it`}. Pick its Copy, then rip.`
                : `Not in Discurator yet. ${found}. Create the Release and Copy, then rip.`}
      </Text>
      {matches.length === 0 && !lookup.isPending && session.cd_text && <CdTextLines session={session} />}
      <OffsetNotice drive={drive} />
      {open && (
        <UnknownDiscDialog
          agent={agent}
          drive={drive}
          session={session}
          matches={matches}
          libraries={libraries}
          onEject={actions.eject}
          onClose={() => setOpen(false)}
        />
      )}
    </Shell>
  );
}

// --- A known disc, waiting to be started ---

type Rerip = "skip" | "replace" | "alongside";

/** The Holdings of the Release in `libraryId` that have files of the Medium's Tracks. */
export function holdingsOfMedium(
  holdings: readonly Holding[],
  release: Release | undefined,
  position: number,
  libraryId: number | undefined,
): Holding[] {
  const medium = release?.media.find((m) => m.position === position);
  const tracks = new Set(medium?.tracks.map((t) => t.id));
  return holdings.filter(
    (h) => h.media_library_id === libraryId && h.files.some((f) => f.track_id != null && tracks.has(f.track_id)),
  );
}

function StartCard({
  agent,
  drive,
  session,
  libraries,
  actions,
  machine,
  onBack,
}: {
  agent: Agent;
  drive: Drive;
  session: RipSession;
  libraries: MediaLibrary[];
  actions: Actions;
  machine: string[];
  /** Back to the finished Rip, when this is ripping its disc again. */
  onBack?: () => void;
}) {
  const [picked, setPicked] = useState<number>(session.disc_id ?? session.candidates[0]?.disc_id);
  const candidate = session.candidates.find((c) => c.disc_id === picked) ?? session.candidates[0];
  const suggestion = suggestedLibrary(session, candidate, libraries);
  const [chosenLibrary, setLibrary] = useState<number | undefined>();
  const libraryId = libraries.some((l) => l.id === chosenLibrary) ? chosenLibrary : suggestion?.id;
  const [rerip, setRerip] = useState<Rerip>("replace");

  const copy = useQuery(getCopyOptions({ path: { id: candidate.copy_id } })).data;
  const release = useQuery(getReleaseOptions({ path: { id: candidate.release_id } })).data;
  const holdings = useQuery({
    ...listReleaseHoldingsOptions({ path: { id: candidate.release_id } }),
    enabled: candidate.holdings > 0,
  }).data;
  const held = holdingsOfMedium(holdings ?? [], release, candidate.medium_position, libraryId);
  const reripping = held.length > 0;
  const heldRipId = held[0]?.files.find((f) => f.rip_id != null)?.rip_id;
  const heldRip = useQuery({ ...getRipOptions({ path: { id: heldRipId ?? 0 } }), enabled: heldRipId != null }).data;

  const waiting = session.candidates.length > 1 || reripping;
  const offsetKnown = drive.offset != null;
  const finish: SessionFinish | undefined = !reripping
    ? { outcome: "new" }
    : rerip === "replace"
      ? { outcome: "replace", holding_id: held[0].id }
      : rerip === "alongside"
        ? { outcome: "alongside" }
        : undefined;
  const library = libraries.find((l) => l.id === libraryId);

  return (
    <Shell
      agent={agent}
      drive={drive}
      state={waiting ? states.waiting : states.ready}
      machine={machine}
      buttons={
        <>
          {onBack && (
            <Button icon="back" onClick={onBack}>
              Back
            </Button>
          )}
          <Button icon={Eject} busy={actions.ejecting} onClick={actions.eject}>
            Eject
          </Button>
          <Button
            icon="start"
            variant="primary"
            disabled={!finish || libraryId == null || !offsetKnown}
            busy={actions.starting}
            onClick={() =>
              finish &&
              libraryId != null &&
              actions.start(session, { disc_id: candidate.disc_id, media_library_id: libraryId, finish })
            }
          >
            Start Rip
          </Button>
        </>
      }
    >
      <DiscLine
        image={copy?.release.front_image}
        title={candidate.release_title}
        description={[
          copy?.release.artist_credit.display,
          session.candidates.length > 1 ? "matched by disc ID" : candidate.collection_name,
          release && release.media.length > 1 && `Disc ${candidate.medium_position} of ${release.media.length}`,
        ]}
      />

      {session.candidates.length > 1 && (
        <CopyChoice candidates={session.candidates} value={candidate.disc_id} onChange={setPicked} />
      )}

      {reripping && (
        <>
          <ObjectLine
            picture={{ placeholder: FolderOpen }}
            title="Already held"
            description={`In ${library?.name ?? "this library"}${heldRip ? `, from a Rip of ${day(heldRip.ripped_at)}` : ""}`}
            status={
              heldRip && <VerdictStatus verdict={heldRip.verdict} />
            }
          />
          <SegmentedField
            label="Rip it again?"
            options={[
              { value: "skip", label: "Don't rip" },
              { value: "replace", label: "Replace old files" },
              { value: "alongside", label: "Keep alongside" },
            ]}
            value={rerip}
            onValueChange={(v) => setRerip(v as Rerip)}
            hint={
              rerip === "skip"
                ? "Nothing is ripped. Eject the disc, or choose how to rip it."
                : rerip === "replace"
                  ? "The old files go to the library's trash and their Rip stays in the history. Applied only if the new Rip is Accurate or Secure; a Suspect Rip waits for you."
                  : "The new files go into a Holding of their own, beside the old one."
            }
          />
        </>
      )}

      <LibraryField
        label="Into Media library"
        libraries={libraries}
        value={libraryId}
        why={libraryId === suggestion?.id ? suggestion?.why : undefined}
        onChange={setLibrary}
        agent={agent}
      />

      <OffsetNotice drive={drive} />
    </Shell>
  );
}

/** The Release of the disc that's in: its cover, title and a line about it. */
function DiscLine({
  image,
  title,
  description,
  children,
}: {
  image: Parameters<typeof coverImage>[0];
  title: string;
  description: (string | false | undefined)[];
  /** A second line. */
  children?: ReactNode;
}) {
  const line = description.filter(Boolean).join(" · ");
  const text: ObjectLineProps["description"] = children ? (
    <>
      <Text size="small" muted>
        {line}
      </Text>
      <Text size="small" muted>
        {children}
      </Text>
    </>
  ) : (
    line
  );
  return (
    <ObjectLine size="lg" picture={{ image: coverImage(image), placeholder: Disc3 }} title={title} description={text} />
  );
}

/** "Which Copy is this?": the Candidates, each with its Collection, Location and condition. */
function CopyChoice({
  candidates,
  value,
  onChange,
}: {
  candidates: Candidate[];
  value: number;
  onChange: (discId: number) => void;
}) {
  const locations = useLocations();
  const copies = useQueries({
    queries: candidates.map((candidate) => getCopyOptions({ path: { id: candidate.copy_id } })),
  });
  return (
    <RadioCards
      label="Which Copy is this?"
      value={String(value)}
      onValueChange={(v) => onChange(Number(v))}
      options={candidates.map((candidate, i) => {
        const copy = copies[i].data;
        const location = copy?.location_id == null ? undefined : locations.byId.get(copy.location_id);
        const condition = copy?.discs.find((d) => d.id === candidate.disc_id)?.media_condition;
        return {
          value: String(candidate.disc_id),
          label: [candidate.collection_name, location && pathText(location)].filter(Boolean).join(" · "),
          badge: condition && <ConditionBadge condition={condition} />,
        };
      })}
    />
  );
}

// --- Ripping ---

function RippingBody({ session, libraries }: { session: RipSession; libraries: MediaLibrary[] }) {
  const library = libraries.find((l) => l.id === session.media_library_id);
  const progress = session.progress;
  const holding =
    session.finish?.outcome === "replace"
      ? "replacing the old files"
      : session.finish?.outcome === "alongside"
        ? "beside the old Holding"
        : "new Holding";
  return (
    <>
      <SessionLine session={session}>
        Into {library?.name ?? "the Media library"} · {holding}
      </SessionLine>
      <ProgressBar
        label={progress ? trackLine(session, progress) : "Starting…"}
        value={progress ? progressFraction(progress) : undefined}
      />
      <TrackGrid session={session} />
    </>
  );
}

// --- A Suspect Rip ---

function SuspectActions({
  session,
  rip,
  drive,
  agent,
  actions,
}: {
  session: RipSession;
  rip: Rip;
  drive: Drive;
  agent: Agent;
  actions: Actions;
}) {
  const [open, setOpen] = useState(false);
  const [discarding, setDiscarding] = useState(false);
  const discard = useMutation({
    ...discardRipMutation(),
    onSuccess: () => toast("The staged files are being discarded"),
    onError: (error) => toast.danger("The Rip wasn't discarded", { description: errorMessage(error) }),
    onSettled: () => setDiscarding(false),
  });
  return (
    <>
      <Button icon="delete" variant="danger-subtle" onClick={() => setDiscarding(true)}>
        Discard
      </Button>
      <Button icon="show" variant="primary" onClick={() => setOpen(true)}>
        Review
      </Button>
      <Confirm
        open={discarding}
        onOpenChange={setDiscarding}
        title={`Discard the Rip of ${sessionTitle(session)}?`}
        description="The staged files are deleted. The Rip stays in the history with its log."
        action="Discard"
        cancel="Cancel"
        danger
        busy={discard.isPending}
        onConfirm={() => discard.mutate({ path: { id: rip.id } })}
      />
      {open && (
        <ReviewDialog
          session={session}
          rip={rip}
          drive={drive}
          agent={agent}
          onRipAgain={() =>
            session.disc_id != null &&
            session.media_library_id != null &&
            actions.start(session, {
              disc_id: session.disc_id,
              media_library_id: session.media_library_id,
              finish: session.finish ?? { outcome: "new" },
            })
          }
          onClose={() => setOpen(false)}
        />
      )}
    </>
  );
}

/**
 * An unknown disc's CD-TEXT (#820): the album's title and performer, and a
 * search on Add filled in with them. CD-TEXT only ever seeds a search: it
 * never fills in a Release by itself.
 */
function CdTextLines({ session }: { session: RipSession }) {
  const album = session.cd_text?.album;
  const q = [album?.performer, album?.title].filter(Boolean).join(" ");
  const titled = session.cd_text?.tracks?.filter((track) => track.title) ?? [];
  return (
    <Stack gap="related">
      <Subheading level={4}>CD-TEXT</Subheading>
      <Stack gap="title">
        {album?.title && <Text strong>{album.title}</Text>}
        {album?.performer && <Text size="small">{album.performer}</Text>}
        {titled.length > 0 && (
          <Text size="small" muted>
            {titled.length === 1 ? "1 Track title" : `${titled.length} Track titles`}, such as “{titled[0].title}”
          </Text>
        )}
      </Stack>
      {q && (
        <Text>
          <TextLink link={<Link to="/add" search={{ q }} />}>Search for “{q}”</TextLink>
        </Text>
      )}
    </Stack>
  );
}
