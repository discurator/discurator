// What the app says of a Mirror (#1200, ADR 0021; design: the canvas
// "Discurator 1.9 Mirrors"): its place after its source in a list, how it
// stands in a badge, a line or a few words, and the notice that one on its
// source's own machine isn't an offsite copy. Its own page is
// `mirror-tab.tsx`, and "Its Mirrors" on its source's is `its-mirrors.tsx`.

import type { QueryClient } from "@tanstack/react-query";
import { Badge, type IconSource, Notice, StatusCell, type StatusTone } from "kumimono";
import { CircleArrowUp, CirclePause, Clock, TriangleAlert, WifiOff } from "lucide-react";

import type { Agent, Behind, CopyingHours, Follows, MediaLibrary, ProblemKind } from "@/client";
import { getMediaLibraryOptions, listMediaLibrariesOptions } from "@/client/@tanstack/react-query.gen";
import { bytes, clock, daysSince, formatNumber, hour, shortDay } from "@/lib/format";
import { compareVersions } from "@/lib/versions";

export type Mirror = MediaLibrary & { follows: Follows };

export function isMirror(library: MediaLibrary | undefined): library is Mirror {
  return !!library?.follows;
}

/**
 * The library as last fetched, for a route to know whether it's a Mirror
 * before its page opens. The list of libraries nearly always says, so that
 * the page opens at once and shows its own loading state; with neither, it
 * is fetched. A failed load is the page's to show.
 */
export async function knownLibrary(queryClient: QueryClient, id: number): Promise<MediaLibrary | undefined> {
  const library = getMediaLibraryOptions({ path: { id } });
  return (
    queryClient.getQueryData(library.queryKey) ??
    queryClient.getQueryData(listMediaLibrariesOptions().queryKey)?.find((listed) => listed.id === id) ??
    (await queryClient.ensureQueryData(library).catch(() => undefined))
  );
}

/** The libraries in the server's order, each Mirror right after its source. */
export function withMirrors(libraries: MediaLibrary[]): MediaLibrary[] {
  const known = new Set(libraries.map((library) => library.id));
  const follows = (library: MediaLibrary) => {
    const source = library.follows?.source_media_library_id;
    return source != null && known.has(source) ? source : undefined;
  };
  return libraries
    .filter((library) => follows(library) === undefined)
    .flatMap((library) => [library, ...libraries.filter((other) => follows(other) === library.id)]);
}

/** "1 file", "214 files". */
export function count(n: number, one: string, many = `${one}s`): string {
  return `${formatNumber(n)} ${n === 1 ? one : many}`;
}

const HOUR = 3600;
const DAY = 24 * HOUR;

/** "Less than a minute", "About 45 minutes", "About 4 hours", "About 4 days". */
export function aboutTime(seconds: number): string {
  if (seconds < 60) return "Less than a minute";
  if (seconds < 90 * 60) return `About ${count(Math.max(1, Math.round(seconds / 60)), "minute")}`;
  if (seconds < 2 * DAY) return `About ${count(Math.round(seconds / HOUR), "hour")}`;
  return `About ${count(Math.round(seconds / DAY), "day")}`;
}

/** "today at 14:31", "yesterday at 18:20", "on 20 December at 23:10". */
export function seenAt(iso: string): string {
  const days = daysSince(iso);
  const day = days === 0 ? "today" : days === 1 ? "yesterday" : `on ${shortDay(iso, { long: true })}`;
  return `${day} at ${clock(iso)}`;
}

/** "312 of its 3,184 Holdings", "all 24 of its Holdings": those of a paused Mirror that would go. */
export function wouldGo(holdings: number, all: number): string {
  // One whose Release was deleted is no Holding any longer, though its files are there.
  if (holdings === all) return `all ${formatNumber(all)} of its Holdings`;
  return holdings > all ? count(holdings, "Holding") : `${formatNumber(holdings)} of its ${count(all, "Holding")}`;
}

export function problemOf(follows: Follows, kind: ProblemKind) {
  return follows.problems.find((problem) => problem.kind === kind);
}

/** "214 files, 6.2 GB behind": what it lacks, without the bytes when only renames and removals wait. */
export function behindText(behind: Behind): string {
  if (behind.files === 0) return `${count(behind.holdings, "Holding")} behind`;
  return `${[count(behind.files, "file"), behind.bytes > 0 && bytes(behind.bytes)].filter(Boolean).join(", ")} behind`;
}

/** Whether it has yet to have everything its source has for the first time. */
export function firstCopy(follows: Follows): boolean {
  return follows.state === "behind" && !follows.in_step_at;
}

/** Whether a Mirror's Agent is too old to keep one: they came in 1.9. */
export function tooOldForMirrors(agent: Agent | undefined): boolean {
  const order = agent?.agent_version ? compareVersions(agent.agent_version, "1.9.0-0") : undefined;
  return order !== undefined && order < 0;
}

/** "22:00 to 06:00": the server's hours. */
export function hoursText({ from, to }: CopyingHours): string {
  return `${hour(from)} to ${hour(to)}`;
}

/** How many hours a day `from` to `to` is, across midnight too. */
export function hoursADay({ from, to }: CopyingHours): number {
  return (to - from + 24) % 24;
}

export type Standing = {
  tone: StatusTone;
  /** In place of the tone's own icon. */
  icon?: IconSource;
  running?: boolean;
  /** In its page's badge: "Behind". */
  badge: string;
  /** In a list, where it stands alone: "214 files, 6.2 GB behind". */
  line: string;
};

/**
 * How a Mirror stands, the one thing that matters most: what waits for an
 * Administrator first, then why nothing is copied now, then what it lacks.
 * `agents` are its own and its source's.
 */
export function standingOf({ follows, follow_dry_run }: Mirror, agents: { own?: Agent; source?: Agent }): Standing {
  const { behind } = follows;
  if (follows.held_back === "dry_run") {
    // It starts by itself in an empty folder, so only one with files waits for
    // an Administrator.
    if (follow_dry_run === "waiting") return { tone: "warning", badge: "Dry run ready", line: "Dry run ready" };
    if (follow_dry_run === "failed") return { tone: "danger", badge: "Dry run failed", line: "Dry run failed" };
    if (agents.own && !agents.own.online) {
      return { tone: "neutral", icon: WifiOff, badge: "Waiting for Agent", line: "Waiting for Agent" };
    }
    return { tone: "info", running: true, badge: "Reading its folder", line: "Reading its folder" };
  }
  if (follows.state === "paused") {
    const { holdings } = follows.removals ?? { holdings: 0 };
    return {
      tone: "warning",
      icon: CirclePause,
      badge: "Paused",
      line: holdings > 0 ? `Paused: ${count(holdings, "Holding")} to decide` : "Paused",
    };
  }
  if (follows.held_back === "agent_outdated") {
    return {
      tone: "warning",
      icon: CircleArrowUp,
      badge: "Needs an upgrade",
      line: `${agents.own?.name ?? "Its Agent"} needs an upgrade`,
    };
  }
  if (follows.state === "in_step") {
    return {
      tone: "success",
      badge: "In step",
      line: follows.kept_holdings > 0 ? `In step, ${formatNumber(follows.kept_holdings)} kept` : "In step",
    };
  }
  const failing = problemOf(follows, "failing_files");
  if (failing) {
    const text = failing.files === 1 ? "1 file keeps failing" : `${formatNumber(failing.files)} files keep failing`;
    return { tone: "warning", icon: TriangleAlert, badge: text, line: text };
  }
  const long = problemOf(follows, "behind");
  if (long) {
    const badge = `Behind for ${count(daysSince(long.since), "day")}`;
    return {
      tone: "warning",
      icon: TriangleAlert,
      badge,
      line: behind.bytes > 0 ? `${badge}, ${bytes(behind.bytes)}` : badge,
    };
  }
  const first = firstCopy(follows);
  const badge = first ? "First copy" : "Behind";
  const away = [agents.own, agents.source].some((agent) => agent && !agent.online);
  if (away) return { tone: "neutral", icon: WifiOff, badge, line: behindText(behind) };
  if (follows.held_back === "outside_hours" && follows.copying_starts_at) {
    return {
      tone: "neutral",
      icon: Clock,
      badge,
      line: `${bytes(behind.bytes)} behind · copies from ${clock(follows.copying_starts_at)}`,
    };
  }
  return {
    tone: "info",
    running: true,
    badge,
    line: first && behind.bytes > 0 ? `First copy: ${bytes(behind.bytes)} to go` : behindText(behind),
  };
}

/** `standingOf` for any Mirror, with its Agent and its source's found among `agents`. */
export function standings(libraries: Map<number, MediaLibrary>, agents: Map<number, Agent>) {
  return (mirror: Mirror): Standing => {
    const source = libraries.get(mirror.follows.source_media_library_id);
    return standingOf(mirror, {
      own: agents.get(mirror.agent_id),
      source: source && agents.get(source.agent_id),
    });
  };
}

/** How it stands, as a line; `children` in place of its words. */
export function StandingLine({ standing, children }: { standing: Standing; children?: string }) {
  return (
    <StatusCell tone={standing.tone} icon={standing.icon} running={standing.running}>
      {children ?? standing.line}
    </StatusCell>
  );
}

export function StandingBadge({ standing }: { standing: Standing }) {
  return (
    <Badge tone={standing.tone} toneIcon={!standing.icon} icon={standing.icon} running={standing.running}>
      {standing.badge}
    </Badge>
  );
}

/** Said where a Mirror is put on its source's own machine, or is there. */
export function SameMachineNotice({ source }: { source: string }) {
  return (
    <Notice tone="warning" role="note" title={`On the same machine as ${source}`}>
      It covers a failed disk or an album removed by mistake. It isn't an offsite copy: a fire, a theft or a broken
      machine takes both. For that, pick an Agent somewhere else.
    </Notice>
  );
}
