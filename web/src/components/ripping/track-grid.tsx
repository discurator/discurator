// The Track grid (design system: Track grid): one square per Track of the
// disc in a Drive card. Finished Tracks show their own Verdict once the Rip
// is recorded. While the Rip runs nothing has a Verdict yet (AccurateRip and
// CTDB are asked at the end), so a Track already read shows as ripped.

import { useQuery } from "@tanstack/react-query";
import { type StatusSquare, StatusSquares } from "kumimono";
import { Check } from "lucide-react";

import type { RipSession, TrackVerification } from "@/client";
import { getReleaseOptions } from "@/client/@tanstack/react-query.gen";
import { verdictSign } from "@/components/catalogue/verdicts";

import { startedCandidate } from "./sessions";

type Square = "accurate" | "secure" | "suspect" | "read" | "ripping" | "to_rip";

const squareWords: Record<Square, string> = {
  accurate: "Accurate: matches AccurateRip or CTDB",
  secure: "Secure: in neither database, the passes agree",
  suspect: "Suspect: not confirmed",
  read: "Ripped",
  ripping: "Ripping now",
  to_rip: "To rip",
};

const look: Record<Square, Pick<StatusSquare, "tone" | "icon" | "running">> = {
  accurate: verdictSign("accurate"),
  secure: verdictSign("secure"),
  suspect: verdictSign("suspect"),
  read: { tone: "neutral", icon: Check },
  ripping: { running: true },
  to_rip: {},
};

/**
 * The squares for `session`: from the finished Rip's `verification` once
 * there is one, else from its progress.
 */
function squaresOf(session: RipSession, verification: TrackVerification[] | undefined): Map<number, Square> {
  const squares = new Map<number, Square>();
  if (verification) {
    for (const number of session.tracks) {
      const track = verification.find((t) => t.number === number);
      squares.set(number, track?.verdict ?? "to_rip");
    }
    return squares;
  }
  const progress = session.state === "ripping" ? session.progress : undefined;
  // The Agent rips the hidden track one first, then the Tracks in order.
  const order = [...(session.htoa_sectors ? [0] : []), ...session.tracks];
  const read = new Set(order.slice(0, progress?.tracks_done ?? 0));
  for (const number of session.tracks) {
    squares.set(
      number,
      read.has(number) ? "read" : progress && progress.track === number ? "ripping" : "to_rip",
    );
  }
  return squares;
}

/** The disc's Track titles by number, from the Medium of the Disc it was started as (or may be). */
function useTitles(session: RipSession): Map<number, string> {
  const candidate = startedCandidate(session) ?? session.candidates[0];
  const release = useQuery({
    ...getReleaseOptions({ path: { id: candidate?.release_id ?? 0 } }),
    enabled: candidate != null,
  }).data;
  const medium = release?.media.find((m) => m.position === candidate?.medium_position);
  return new Map(medium?.tracks.map((t) => [t.position, t.title.display.value]));
}

export function TrackGrid({
  session,
  verification,
}: {
  session: RipSession;
  /** The recorded Rip's Tracks, once there is one. */
  verification?: TrackVerification[];
}) {
  const titles = useTitles(session);
  const squares = squaresOf(session, verification);
  return (
    <StatusSquares
      label="Tracks"
      items={session.tracks.map((number) => {
        const square = squares.get(number) ?? "to_rip";
        return { number, name: titles.get(number) ?? `Track ${number}`, status: squareWords[square], ...look[square] };
      })}
    />
  );
}
