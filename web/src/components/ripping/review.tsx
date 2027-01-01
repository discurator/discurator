// Reviewing a Suspect Rip (design: "Ripping · review a Suspect Rip"): why it
// is Suspect, Track by Track, and what to do with its staged files: rip it
// again, keep them beside the old Holding, replace the old files anyway, or
// discard them (`POST /api/rips/{id}/finish|discard`). Its Rip stays in the
// history whichever it is.

import { useMutation, useQuery } from "@tanstack/react-query";
import {
  Button,
  CodeBlock,
  Dialog,
  Fact,
  Facts,
  type IconSource,
  type ListColumn,
  ListView,
  Notice,
  ObjectLine,
  RadioCards,
  Stack,
  Text,
  TitleCell,
  toast,
  ToggleButton,
  ToneText,
  useIsPhone,
} from "kumimono";
import { Clock, Disc3, FileText, Replace } from "lucide-react";
import { useState } from "react";

import type { Agent, Drive, FinishInput, Rip, RipSession, TrackMatch, TrackVerification } from "@/client";
import {
  discardRipMutation,
  finishRipMutation,
  getCopyOptions,
  getRipLogOptions,
  listMediaLibrariesOptions,
} from "@/client/@tanstack/react-query.gen";
import { coverImage } from "@/components/browse/list-parts";
import { code, FactsLine } from "@/components/catalogue/facts";
import { VerdictStatus } from "@/components/catalogue/verdicts";
import { matchText, matchTitle, offsetNote, offsetText, verdictReason } from "@/components/release/rips";
import { driveName } from "@/components/settings/drives";
import { day, errorMessage } from "@/lib/format";

import { sessionTitle, startedCandidate } from "./sessions";

type Choice = "again" | "alongside" | "replace" | "keep" | "discard";

type Option = { value: Choice; title: string; line: string; button: string; icon: IconSource };

/** What can be done with the staged files, by how the Rip was started. */
function optionsFor(session: RipSession, inDrive: boolean): Option[] {
  const again: Option = {
    value: "again",
    title: "Rip again",
    line: "Clean the disc first. The old Holding stays as it is until a Rip comes out Accurate or Secure.",
    button: "Rip again",
    icon: "retry",
  };
  const discard: Option = {
    value: "discard",
    title: "Discard this Rip",
    line: "Delete the staged files. The Rip stays in the history with its log.",
    button: "Discard",
    icon: "delete",
  };
  const alongside: Option = {
    value: "alongside",
    title: "Keep alongside",
    line: "Add these files as a Holding of their own, next to the old one, marked Suspect.",
    button: "Keep alongside",
    icon: "check",
  };
  const middle: Option[] =
    session.finish?.outcome === "replace"
      ? [
          alongside,
          {
            value: "replace",
            title: "Replace anyway",
            line: "Move the old files to the library's trash and use these. Not recommended.",
            button: "Replace anyway",
            icon: Replace,
          },
        ]
      : session.finish?.outcome === "alongside"
        ? [alongside]
        : [
            {
              value: "keep",
              title: "Keep these files",
              line: "Put them into the Release's Holding as they are, marked Suspect.",
              button: "Keep these files",
              icon: "check",
            },
          ];
  return [...(inDrive ? [again] : []), ...middle, discard];
}

export function ReviewDialog({
  session,
  rip,
  drive,
  agent,
  onRipAgain,
  onClose,
}: {
  session: RipSession;
  rip: Rip;
  drive: Drive;
  agent: Agent;
  onRipAgain: () => void;
  onClose: () => void;
}) {
  const options = optionsFor(session, session.in_drive);
  const [choice, setChoice] = useState<Choice>(options[0].value);
  const [showLog, setShowLog] = useState(false);
  const candidate = startedCandidate(session);
  // A session's Rip is always of a Disc, so it has a Copy.
  const copy = useQuery({ ...getCopyOptions({ path: { id: rip.copy_id ?? 0 } }), enabled: rip.copy_id != null }).data;
  const library = useQuery(listMediaLibrariesOptions()).data?.find((l) => l.id === rip.staged?.media_library_id);
  const log = useQuery({ ...getRipLogOptions({ path: { id: rip.id } }), enabled: showLog });
  const done = (message: string) => () => {
    toast(message);
    onClose();
  };
  const fail = (what: string) => (error: unknown) => toast.danger(what, { description: errorMessage(error) });
  const finish = useMutation({ ...finishRipMutation(), onSuccess: done("The files are being finished"), onError: fail("The files weren't finished") });
  const discard = useMutation({ ...discardRipMutation(), onSuccess: done("The staged files are being discarded"), onError: fail("The Rip wasn't discarded") });
  const busy = finish.isPending || discard.isPending;
  const picked = options.find((o) => o.value === choice) ?? options[0];

  const act = () => {
    const path = { id: rip.id };
    const body: FinishInput | undefined =
      choice === "alongside"
        ? { outcome: "alongside" }
        : choice === "replace" && session.finish?.outcome === "replace"
          ? { outcome: "replace", holding_id: session.finish.holding_id }
          : choice === "keep"
            ? { outcome: "new" }
            : undefined;
    if (choice === "again") {
      onRipAgain();
      onClose();
    } else if (choice === "discard") {
      discard.mutate({ path });
    } else if (body) {
      finish.mutate({ path, body });
    }
  };

  const unclean = rip.verification.tracks.filter((t) => !t.clean).length;
  const note = offsetNote(rip);
  const question =
    session.finish?.outcome === "replace"
      ? `You chose to replace the old files in ${library?.name ?? "the Media library"}. What now?`
      : "What now?";

  return (
    <Dialog
      cancelIcon={Clock}
      open
      onOpenChange={(open) => !open && onClose()}
      size="lg"
      title={`${sessionTitle(session)} · Rip of ${day(rip.ripped_at)}`}
      description={<FactsLine parts={[code(agent.name), driveName(drive), `offset ${offsetText(rip.read_offset ?? 0)}`]} />}
      start={
        <ToggleButton icon={FileText} pressed={showLog} onPressedChange={setShowLog}>
          Full log
        </ToggleButton>
      }
      cancel="Decide later"
      action={
        <Button
          icon={picked.icon}
          variant={choice === "discard" || choice === "replace" ? "danger" : "primary"}
          busy={busy}
          onClick={act}
        >
          {picked.button}
        </Button>
      }
    >
      <Stack>
        <ObjectLine
          size="lg"
          picture={{ image: coverImage(copy?.release.front_image), placeholder: Disc3 }}
          title={sessionTitle(session)}
          description={[
            copy?.release.artist_credit.display,
            candidate && `${candidate.collection_name}, Disc ${candidate.medium_position}`,
          ]
            .filter(Boolean)
            .join(" · ")}
          status={<VerdictStatus verdict="suspect" />}
        />
        <Notice tone="warning" role="note" title={`${verdictReason(rip)}.`}>
          {unclean === 0
            ? "The test and copy passes agree on every Track."
            : `The other ${rip.verification.tracks.length - unclean} Tracks' passes agree.`}
        </Notice>
        <Tracks tracks={rip.verification.tracks} />
        {note && (
          <Text size="small" muted>
            {note}
          </Text>
        )}
        {showLog &&
          (log.data == null ? (
            <Text size="small" muted>
              {log.isError ? errorMessage(log.error) : "Loading the log…"}
            </Text>
          ) : (
            <CodeBlock label="Full log" code={log.data} />
          ))}
        <RadioCards
          label={question}
          value={choice}
          onValueChange={(value) => setChoice(value as Choice)}
          options={options.map((option) => ({
            value: option.value,
            label: option.title,
            description: option.line,
            danger: option.value === "discard" || option.value === "replace",
          }))}
        />
      </Stack>
    </Dialog>
  );
}

function MatchText({ match }: { match: TrackMatch }) {
  const tone = match.status === "matched" ? "success" : match.status === "mismatched" ? "warning" : "neutral";
  return <ToneText tone={tone}>{matchText(match)}</ToneText>;
}

function Passes({ track }: { track: TrackVerification }) {
  return <ToneText tone={track.clean ? "neutral" : "warning"}>{track.clean ? "Agree" : "Differ or errors"}</ToneText>;
}

/** The Rip's Tracks: what each database and the passes said. A row opens to what a match means. */
function Tracks({ tracks }: { tracks: TrackVerification[] }) {
  const phone = useIsPhone();
  // A phone's row has no headers and little room, so its lines say which
  // each is, and it opens to its passes.
  const columns: ListColumn<TrackVerification>[] = [
    {
      id: "track",
      header: "Track",
      width: "fit",
      phone: "title",
      cell: (track) =>
        phone ? (
          <TitleCell
            detail={
              <>
                AccurateRip: <MatchText match={track.accuraterip} />
              </>
            }
            meta={
              <>
                CTDB: <MatchText match={track.ctdb} />
              </>
            }
          >
            {`Track ${track.number}`}
          </TitleCell>
        ) : (
          track.number
        ),
    },
    {
      id: "accuraterip",
      header: "AccurateRip",
      phone: "hidden",
      cell: (track) => <MatchText match={track.accuraterip} />,
    },
    {
      id: "ctdb",
      header: "CTDB",
      phone: "hidden",
      cell: (track) => <MatchText match={track.ctdb} />,
    },
    {
      id: "passes",
      header: "Passes",
      width: "fit",
      phone: "hidden",
      cell: (track) => <Passes track={track} />,
    },
    {
      id: "result",
      header: "Result",
      width: "fit",
      phone: "status",
      cell: (track) => <VerdictStatus verdict={track.verdict} />,
    },
  ];
  return (
    <ListView
      label="Tracks"
      columns={columns}
      rows={tracks}
      getRowId={(track) => String(track.number)}
      getRowLabel={(track) => `Track ${track.number}`}
      details={(track) => (
        <Facts>
          <Fact label="AccurateRip">{matchTitle("AccurateRip", track.accuraterip)}</Fact>
          <Fact label="CTDB">{matchTitle("CTDB", track.ctdb)}</Fact>
          {phone && (
            <Fact label="Passes">
              <Passes track={track} />
            </Fact>
          )}
        </Facts>
      )}
    />
  );
}
