// The Rips of a Release's Discs, by Copy and Disc ("Release · Files:
// Holdings and Rips"): each with its Verdict and why, the Drive and offset,
// and its log: the checksums and what AccurateRip and CTDB said about each
// Track, with the full log text a click away. A Rip migrated from Discurator
// 0.11 has only its verdict and the migration's log: 0.11 kept no checksums,
// matches or passes, so its Log shows none.

import { useQueries, useQuery } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Card,
  CodeBlock,
  Fact,
  Facts,
  IconButton,
  ItemRow,
  ItemRowGroup,
  ItemRows,
  ListView,
  Notice,
  RetryButton,
  Row,
  Skeleton,
  Stack,
  Text,
  TextCell,
  TitleCell,
  ToneText,
  useIsPhone,
} from "kumimono";
import type { ListColumn } from "kumimono";
import { FileMusic, FileText, X } from "lucide-react";

import type { Copy, Lookup, Release, Rip, TrackMatch, TrackVerification, Verdict } from "@/client";
import { getRipLogOptions, listCopyRipsOptions } from "@/client/@tanstack/react-query.gen";
import { ripStateNames } from "@/components/browse/rips";
import { VerdictStatus } from "@/components/catalogue/verdicts";
import { useReleaseCopies } from "@/components/release/copies";
import { useCollections } from "@/lib/catalogue";
import { day, errorMessage } from "@/lib/format";

/** Every Rip of the Release's Copies, by Copy and by id. */
export function useReleaseRips(release: Release) {
  const copies = useReleaseCopies(release);
  const lists = useQueries({
    queries: (copies.data ?? []).map((copy) => listCopyRipsOptions({ path: { id: copy.id } })),
  });
  const byId = new Map<number, Rip>();
  for (const list of lists) for (const rip of list.data ?? []) byId.set(rip.id, rip);
  return {
    copies,
    lists,
    byId,
    pending: copies.isPending || lists.some((list) => list.isPending),
  };
}

const verdictOrder: Verdict[] = ["accurate", "secure", "suspect"];

/** The Rip a Disc's rip state comes from: its best Verdict, the newest of those. */
export function bestRip(rips: readonly Rip[]): Rip | undefined {
  return [...rips].sort(
    (a, b) =>
      verdictOrder.indexOf(a.verdict) - verdictOrder.indexOf(b.verdict) || b.ripped_at.localeCompare(a.ripped_at),
  )[0];
}

/** "Tracks 3 and 7", "Track 5". */
function tracksText(numbers: number[]): string {
  if (numbers.length === 1) return `Track ${numbers[0]}`;
  const shown = numbers.slice(0, 5);
  const rest = numbers.length - shown.length;
  const head = shown.slice(0, -1).join(", ");
  return rest > 0
    ? `Tracks ${shown.join(", ")} and ${rest} more`
    : `Tracks ${head} and ${shown.at(-1)}`;
}

const matched = (t: TrackVerification) => t.accuraterip.status === "matched" || t.ctdb.status === "matched";

/** What a Track's passes came to, for its Log's Passes column and the Verdict's reason. */
type Pass = {
  /** The Passes column's word. */
  text: string;
  /** Why it isn't clean, for the Verdict's reason; none when it is. */
  reason?: string;
  /** The same for a Track no database matched, where that says more. */
  unmatchedReason?: string;
  /** What it means, in the row's details. */
  title: string;
  /** It speaks against the audio, rather than only not for it. */
  suspect: boolean;
};

/**
 * A Track's passes. A fresh Rip's are its own test and copy. An Imported
 * Rip's are its log's, as `scans::imported::compare` reads it: clean only
 * when the log's test and copy CRCs agree, the file is that copy, and the log
 * reports no errors. A copy-only log (#670) has no test pass, which says
 * nothing against the audio: AccurateRip or CTDB can still confirm it.
 */
export function passOf(rip: Rip, track: TrackVerification, index: number): Pass {
  if (rip.origin !== "imported") {
    return track.clean
      ? { text: "Agree", title: "The test and copy passes agree, with no errors", suspect: false }
      : {
          text: "Differ or errors",
          reason: "test and copy didn't agree, or had errors",
          title: "The test and copy passes didn't agree, or a read had errors",
          suspect: true,
        };
  }
  if (track.clean) {
    return {
      text: "Agree",
      title: "The log's test and copy CRCs agree, the file is that copy, and the log reports no errors",
      suspect: false,
    };
  }
  const claimed =
    rip.log_claim?.tracks.find((t) => t.number === track.number) ?? rip.log_claim?.tracks[index];
  const file =
    rip.files_as_ripped?.tracks.find((t) => t.number === track.number) ?? rip.files_as_ripped?.tracks[index];
  if (file?.result === "differs") {
    return {
      text: "File differs from log",
      reason: "the file isn't what the log says was extracted",
      title: rip.files_as_ripped?.why ?? "The file's CRC isn't the log's",
      suspect: true,
    };
  }
  // Found without a log at all (#1003): nothing says how it was ripped,
  // and only AccurateRip or CTDB can confirm it.
  if (rip.log_claim == null) {
    return {
      text: "No log",
      reason: "no log says how it was ripped",
      unmatchedReason: "in neither database, and no log says how it was ripped",
      title:
        "There's no log with these files, so nothing says how they were ripped: " +
        "only AccurateRip or CTDB can confirm them",
      suspect: false,
    };
  }
  if (claimed == null || file?.result === "not_in_log") {
    return {
      text: "Not in log",
      reason: "the log has no CRCs for it",
      title: "The log has no CRCs for this Track, so nothing says how it was ripped",
      suspect: false,
    };
  }
  if (claimed.errors) {
    return {
      text: "Errors in log",
      reason: "the log reports errors",
      title: "The log reports read errors, a suspicious position or a damaged sector for this Track",
      suspect: true,
    };
  }
  if (claimed.test_crc == null) {
    return {
      text: "Copy only",
      reason: "the log has no test pass",
      title:
        "The log has no test pass (a Copy without Test & Copy), so there was nothing to compare the copy with. " +
        "AccurateRip or CTDB can still confirm the Track.",
      suspect: false,
    };
  }
  return {
    text: "Test and copy differ",
    reason: "the log's test and copy CRCs differ",
    title: "The log's test pass and copy have different CRCs",
    suspect: true,
  };
}

/**
 * Why an Accurate Rip is: what each database matched, and how. Both
 * matching every Track as ripped reads as it always has; otherwise each
 * database says how many it matched, at which pressing offset, or why none
 * (#672), the one that matched more first, so "Every Track matches" is never
 * followed by a count of 0 alone.
 */
function accurateReason(rip: Rip): string {
  const { tracks } = rip.verification;
  const n = tracks.length;
  const parts = (
    [
      ["AccurateRip", rip.verification.accuraterip, (t: TrackVerification) => t.accuraterip],
      ["CTDB", rip.verification.ctdb, (t: TrackVerification) => t.ctdb],
    ] as const
  ).map(([name, lookup, pick]) => {
    const matches = tracks.map(pick).flatMap((m) => (m.status === "matched" ? [m] : []));
    const offsets = new Set(matches.map((m) => m.offset));
    const shifted = [...offsets].filter((offset) => offset !== 0);
    let how = "";
    if (matches.length > 0 && shifted.length > 0) {
      how =
        offsets.size === 1
          ? `, as another pressing (${offsetText(shifted[0])} samples)`
          : ", some as another pressing";
    } else if (matches.length === 0) {
      how =
        lookup.status === "not_found"
          ? ", which doesn't have the disc"
          : lookup.status === "failed"
            ? ", whose lookup failed"
            : tracks.some((t) => pick(t).status === "mismatched")
              ? ", with other checksums"
              : ", which has none of the Tracks";
    }
    return { count: matches.length, plain: matches.length > 0 && shifted.length === 0, text: `${name} ${matches.length} of ${n}${how}` };
  });
  if (parts.every((part) => part.plain)) return `Every Track matches: ${parts.map((part) => part.text).join(", ")}`;
  const ordered = [...parts].sort((a, b) => b.count - a.count);
  return `Every Track matches AccurateRip or CTDB: ${ordered.map((part) => part.text).join("; ")}`;
}

/** "1 rip", "2 rips". */
const ripsText = (n: number) => (n === 1 ? "1 rip" : `${n} rips`);

/** Why a Track is Suspect though a database matched it (#1357). */
function doubtfulReason(track: TrackVerification, pass: Pass): string {
  const [name, match, other] =
    track.accuraterip.status === "matched"
      ? (["AccurateRip", track.accuraterip, "CTDB"] as const)
      : (["CTDB", track.ctdb, "AccurateRip"] as const);
  const confidence = match.status === "matched" ? match.confidence : 0;
  return (
    `only ${ripsText(confidence)} in ${name} ${confidence === 1 ? "matches" : "match"}, ` +
    `${other} has other checksums, and ${pass.reason ?? "it wasn't read clean"}`
  );
}

/** The Tracks by why, in the order the first of each comes: "Tracks 3 and 7: …". */
function byReason(tracks: { number: number; reason: string }[]): string[] {
  const numbers = new Map<string, number[]>();
  for (const { number, reason } of tracks) numbers.set(reason, [...(numbers.get(reason) ?? []), number]);
  return [...numbers].map(([reason, of]) => `${tracksText(of)}: ${reason}`);
}

/** Why a Rip came to its Verdict, in a line: the rule of `Verdict::of`. */
export function verdictReason(rip: Rip): string {
  // A Migrated Rip's Tracks are placeholders made from 0.11's result.
  if (rip.origin === "migrated") {
    return rip.verdict === "accurate"
      ? "0.11 recorded AccurateRip matching the whole disc"
      : "0.11 kept nothing that confirms its audio";
  }
  const { accuraterip, ctdb, tracks } = rip.verification;
  if (tracks.length === 0) return "No Tracks were ripped";
  if (rip.verdict === "accurate") return accurateReason(rip);
  const unmatched = tracks.filter((t) => !matched(t));
  if (rip.verdict === "suspect") {
    const failed = (name: string, lookup: Lookup) =>
      lookup.status === "failed" ? `The ${name} lookup failed (${lookup.message})` : undefined;
    const contradicted = unmatched
      .filter((t) => t.accuraterip.status === "mismatched" || t.ctdb.status === "mismatched")
      .map((t) => t.number);
    const passes = tracks.map((track, index) => ({ track, pass: passOf(rip, track, index) }));
    const doubtful = passes.flatMap(({ track, pass }) =>
      matched(track) && track.verdict === "suspect"
        ? [{ number: track.number, reason: doubtfulReason(track, pass) }]
        : [],
    );
    const unclean = passes.flatMap(({ track, pass }) =>
      matched(track) || track.clean
        ? []
        : [{ number: track.number, reason: pass.unmatchedReason ?? pass.reason ?? "not clean" }],
    );
    const reasons = [
      contradicted.length > 0 ? `${tracksText(contradicted)}: the databases have other checksums` : undefined,
      ...byReason(doubtful),
      ...byReason(unclean),
      failed("AccurateRip", accuraterip),
      failed("CTDB", ctdb),
    ].filter(Boolean);
    return reasons.length > 0 ? reasons.join("; ") : "Nothing confirms its audio";
  }
  if (unmatched.length === tracks.length) {
    return "Not in AccurateRip or CTDB; test and copy passes agree, no errors";
  }
  return `${tracks.length - unmatched.length} of ${tracks.length} Tracks match; the rest are in neither database and rip clean`;
}

/** "+6", "−48", "0". */
export function offsetText(samples: number): string {
  return samples > 0 ? `+${samples}` : samples < 0 ? `−${-samples}` : "0";
}

export function RipsCard({
  release,
  rips,
  hasFiles,
  open,
  onOpen,
}: {
  release: Release;
  rips: ReturnType<typeof useReleaseRips>;
  /** The Release has Holdings, so a Disc without a Rip needn't be ripped. */
  hasFiles: boolean;
  /** The Rip whose log is open. */
  open: number | undefined;
  onOpen: (ripId: number) => void;
}) {
  const collections = useCollections();
  const copies = rips.copies.data ?? [];
  const failed = rips.copies.isError ? rips.copies : rips.lists.find((list) => list.isError);
  const discs = copies.some((copy) => copy.discs.length > 0);
  return (
    <Card icon={FileMusic} title="Rips" description="By Disc" flush={!failed && !rips.pending && discs}>
      {failed ? (
        <Notice
          tone="danger"
          title="Couldn't load the Rips"
          actions={<RetryButton onClick={() => void failed.refetch()} />}
        >
          {errorMessage(failed.error)}
        </Notice>
      ) : rips.pending ? (
        <>
          <Skeleton />
          <Skeleton width="2/3" />
        </>
      ) : copies.length === 0 ? (
        <Text muted>Rips are of a Copy's Discs. Add a Copy of this Release to rip it.</Text>
      ) : !discs ? (
        <Text muted>Rips are of a Copy's Discs, and none of these Copies has one.</Text>
      ) : (
        <ItemRows label="Rips">
          {copies.flatMap((copy, index) =>
            copy.discs.map((disc) => (
              <ItemRowGroup
                key={disc.id}
                title={`${collections.byId.get(copy.collection_id)?.name ?? "A Collection"} · Disc ${disc.position} of ${release.media.length}`}
              >
                {discRows(disc, rips.lists[index]?.data ?? [], hasFiles, open, onOpen)}
              </ItemRowGroup>
            )),
          )}
        </ItemRows>
      )}
    </Card>
  );
}

/** A Disc's Rips, the newest first, or a row that says it has none. */
function discRows(
  disc: Copy["discs"][number],
  rips: Rip[],
  hasFiles: boolean,
  open: number | undefined,
  onOpen: (ripId: number) => void,
) {
  const ofDisc = rips
    .filter((rip) => rip.disc_id === disc.id)
    .sort((a, b) => b.ripped_at.localeCompare(a.ripped_at));
  if (ofDisc.length === 0) {
    return (
      <ItemRow
        title={ripStateNames.not_ripped}
        description={
          hasFiles
            ? "The Release already has files, so ripping this Disc is optional"
            : "Rip it on Ripping to give the Release its files"
        }
      />
    );
  }
  const best = ofDisc.length > 1 ? bestRip(ofDisc) : undefined;
  return ofDisc.map((rip) => (
    <RipRow key={rip.id} rip={rip} best={rip === best} open={open === rip.id} onOpen={onOpen} />
  ));
}

function RipRow({
  rip,
  best,
  open,
  onOpen,
}: {
  rip: Rip;
  best: boolean;
  open: boolean;
  onOpen: (ripId: number) => void;
}) {
  const drive = [rip.drive_vendor, rip.drive_model].filter(Boolean).join(" ");
  return (
    <ItemRow
      title={day(rip.ripped_at)}
      badges={
        <>
          {best && <Badge>Best</Badge>}
          {rip.staged &&
            (rip.staged.job_id == null ? (
              <Badge tone="warning" toneIcon>
                Staged, not finished
              </Badge>
            ) : (
              <Badge tone="info" running>
                Being finished
              </Badge>
            ))}
        </>
      }
      description={[
        rip.origin === "imported"
          ? rip.log_claim == null
            ? "Imported without a log, checked from the audio alone"
            : `Imported${rip.engine ? ` from a log by ${rip.engine}` : ""}`
          : undefined,
        rip.origin === "migrated" ? "Migrated from Discurator 0.11" : undefined,
        rip.origin === "imported" && rip.log_claim != null && rip.files_as_ripped
          ? rip.files_as_ripped.all_match
            ? "files as ripped"
            : "files not as the log says"
          : undefined,
        drive || undefined,
        rip.read_offset == null ? undefined : `offset ${offsetText(rip.read_offset)}`,
        verdictReason(rip),
      ]
        .filter(Boolean)
        .join(" · ")}
      status={<VerdictStatus verdict={rip.verdict} />}
      action={{ label: open ? "Hide log" : "Log", icon: open ? X : FileText, onSelect: () => onOpen(rip.id) }}
    />
  );
}

export function hex(crc: number): string {
  return (crc >>> 0).toString(16).toUpperCase().padStart(8, "0");
}

export function matchText(match: TrackMatch): string {
  switch (match.status) {
    case "matched":
      return match.offset === 0
        ? `Matched (${match.confidence})`
        : `Matched (${match.confidence}) at ${offsetText(match.offset)}`;
    case "mismatched":
      return "Other checksums";
    default:
      return "Not found";
  }
}

/** What a database's answer for a Track means, in its row's details (#672). */
export function matchTitle(name: "AccurateRip" | "CTDB", match: TrackMatch): string {
  switch (match.status) {
    case "matched": {
      const have = `${ripsText(match.confidence)} in ${name} ${match.confidence === 1 ? "has" : "have"}`;
      if (match.offset === 0) return `${have} this Track's audio, bit for bit`;
      const samples = Math.abs(match.offset);
      return (
        `${have} this Track's audio ${samples} samples ${match.offset > 0 ? "later" : "earlier"}: ` +
        "another pressing of the disc, whose audio sits that far from this one's. It is the same audio, so it " +
        "confirms the Rip as a match at 0 would."
      );
    }
    case "mismatched":
      return name === "AccurateRip"
        ? "AccurateRip has this Track, but none of its checksums match this audio, as ripped or (v1) at any " +
            "offset within 2,939 samples either way. AccurateRip v2 is only compared as ripped, so rips of " +
            "another pressing submitted as v2 can't match."
        : "CTDB has this Track, but none of its checksums match this audio, at any offset within 2,939 samples " +
            "either way.";
    default:
      return `${name} has no checksums for this Track`;
  }
}

/** A line explaining matches at a pressing offset, when a Rip has one. */
export function offsetNote(rip: Rip): string | undefined {
  const shifted = rip.verification.tracks.some((t) =>
    [t.accuraterip, t.ctdb].some((m) => m.status === "matched" && m.offset !== 0),
  );
  return shifted
    ? "A match at an offset is another pressing of the disc: the same audio, shifted that many samples, so it " +
        "confirms the Rip as a match at 0 would."
    : undefined;
}

const matchTones = { matched: "success", mismatched: "warning" } as const;

function MatchText({ match }: { match: TrackMatch }) {
  const text = matchText(match);
  return match.status === "matched" || match.status === "mismatched" ? (
    <ToneText tone={matchTones[match.status]}>{text}</ToneText>
  ) : (
    <ToneText tone="neutral">{text}</ToneText>
  );
}

const passText = (pass: Pass) => <ToneText tone={pass.suspect ? "warning" : "neutral"}>{pass.text}</ToneText>;

const arCrcs = (track: TrackVerification) =>
  `${hex(track.checksums.accuraterip_v1)} / ${hex(track.checksums.accuraterip_v2)}`;

/**
 * A Rip's Tracks: what each database said over the checksums it was asked
 * about, and the passes. A row opens to what those mean.
 */
function RipTracks({ rip }: { rip: Rip }) {
  const phone = useIsPhone();
  const tracks = rip.verification.tracks.map((track, index) => ({ track, pass: passOf(rip, track, index) }));
  type Line = (typeof tracks)[number];
  // A phone's row has no headers, so its line says which database it is.
  const columns: ListColumn<Line>[] = [
    {
      id: "track",
      header: "Track",
      width: "fit",
      phone: "title",
      cell: ({ track }) => (phone ? <TitleCell>{`Track ${track.number}`}</TitleCell> : track.number),
    },
    {
      id: "accuraterip",
      header: "AccurateRip, v1 / v2",
      phone: "meta",
      cell: ({ track }) =>
        phone ? (
          <>
            AccurateRip: <MatchText match={track.accuraterip} />
          </>
        ) : (
          <TextCell detail={<Text mono>{arCrcs(track)}</Text>}>
            <MatchText match={track.accuraterip} />
          </TextCell>
        ),
    },
    {
      id: "ctdb",
      header: "CTDB, CRC",
      width: "fit",
      phone: "meta",
      cell: ({ track }) =>
        phone ? (
          <>
            CTDB: <MatchText match={track.ctdb} />
          </>
        ) : (
          <TextCell detail={<Text mono>{hex(track.checksums.ctdb)}</Text>}>
            <MatchText match={track.ctdb} />
          </TextCell>
        ),
    },
    { id: "passes", header: "Passes", width: "fit", phone: "meta", cell: ({ pass }) => passText(pass) },
  ];
  return (
    <ListView
      label="Tracks"
      columns={columns}
      rows={tracks}
      getRowId={({ track }) => String(track.number)}
      getRowLabel={({ track }) => `Track ${track.number}`}
      details={({ track, pass }) => (
        <Facts>
          {phone && (
            <>
              <Fact label="AccurateRip v1 / v2" mono>
                {arCrcs(track)}
              </Fact>
              <Fact label="CTDB CRC" mono>
                {hex(track.checksums.ctdb)}
              </Fact>
            </>
          )}
          <Fact label="AccurateRip">{matchTitle("AccurateRip", track.accuraterip)}</Fact>
          <Fact label="CTDB">{matchTitle("CTDB", track.ctdb)}</Fact>
          <Fact label="Passes">{pass.title}</Fact>
        </Facts>
      )}
    />
  );
}

/**
 * A Rip's log: each Track's checksums and matches, then the whole log on
 * request. A Migrated Rip has no Track results to show, only the lookups and
 * the log.
 */
export function RipLogCard({ rip, onClose }: { rip: Rip; onClose: () => void }) {
  const log = useQuery({ ...getRipLogOptions({ path: { id: rip.id } }), enabled: false });
  const migrated = rip.origin === "migrated";
  const note = migrated ? undefined : offsetNote(rip);
  const about = (
    <Stack gap="related">
      <Text size="small" muted>
        {lookupText("AccurateRip", rip.verification.accuraterip)} · {lookupText("CTDB", rip.verification.ctdb)}
      </Text>
      {note && (
        <Text size="small" muted>
          {note}
        </Text>
      )}
      {log.data != null ? (
        <CodeBlock label="Full log" hideLabel code={log.data} />
      ) : log.isError ? (
        <Notice
          tone="danger"
          title="Couldn't load the log"
          actions={<RetryButton onClick={() => void log.refetch()} />}
        >
          {errorMessage(log.error)}
        </Notice>
      ) : (
        <Row>
          <Button icon="log" size="sm" busy={log.isFetching} onClick={() => void log.refetch()}>
            Show full log
          </Button>
        </Row>
      )}
    </Stack>
  );
  return (
    <Card
      icon={FileText}
      title={`Log · Rip of ${day(rip.ripped_at)}`}
      actions={<IconButton icon={X} label="Close log" size="sm" variant="ghost" onClick={onClose} />}
      flush={!migrated}
      footer={migrated ? undefined : about}
    >
      {migrated ? (
        <>
          <Text size="small" muted>
            Discurator 0.11 kept no checksums, matches or passes for its Tracks, only the Verdict.
          </Text>
          {about}
        </>
      ) : (
        <RipTracks rip={rip} />
      )}
    </Card>
  );
}

function lookupText(name: string, lookup: Lookup): string {
  switch (lookup.status) {
    case "found":
      return `${name} has the disc`;
    case "not_found":
      return `${name} doesn't have the disc`;
    default:
      return `${name} lookup failed: ${lookup.message}`;
  }
}
