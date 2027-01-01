// What Ripping shows (#70): every ripping Agent with its Drives, and the Rip
// session whose disc is in each (`GET /api/rip-sessions`). A Drive with no
// session is empty. Live updates keep it current: `rip_session_changed`
// refetches the sessions, `drive_changed` the Drives, and `agent_online` and
// `agent_offline` the Agents.

import { useQueries, useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Disc3 } from "lucide-react";
import { useMemo } from "react";

import type { Agent, Candidate, Drive, MediaLibrary, Rip, RipSession, SessionProgress } from "@/client";
import {
  getRipOptions,
  listAgentDrivesOptions,
  listAgentsOptions,
  listMediaLibrariesOptions,
  listRipSessionsOptions,
} from "@/client/@tanstack/react-query.gen";
import { code, FactsLine } from "@/components/catalogue/facts";
import { driveName } from "@/components/settings/drives";
import type { StatusTask } from "@/components/status-bar/tasks";

export type AgentDrives = { agent: Agent; drives: Drive[] };

/** The Agents that rip, each with its Drives (present ones first), and the sessions by Drive. */
export function useRipping() {
  const agents = useQuery(listAgentsOptions());
  const ripping = (agents.data ?? []).filter((agent) => agent.can_rip);
  const drives = useQueries({
    queries: ripping.map((agent) => listAgentDrivesOptions({ path: { id: agent.id } })),
  });
  const sessions = useQuery(listRipSessionsOptions());
  const libraries = useQuery(listMediaLibrariesOptions());
  const byDrive = useMemo(() => {
    const map = new Map<number, RipSession>();
    for (const session of sessions.data ?? []) {
      // The disc that is in wins over a Rip still running after it came out.
      const had = map.get(session.drive_id);
      if (!had || (session.in_drive && !had.in_drive)) map.set(session.drive_id, session);
    }
    return map;
  }, [sessions.data]);
  // Online Agents first; each keeps the API's order (by name) otherwise.
  const groups: AgentDrives[] = ripping
    .map((agent, i) => ({ agent, drives: drives[i]?.data ?? [] }))
    .sort((a, b) => Number(b.agent.online) - Number(a.agent.online));
  const failed = [agents, sessions, ...drives].find((q) => q.isError);
  return {
    groups,
    byDrive,
    sessions: sessions.data ?? [],
    libraries: libraries.data ?? [],
    // Only until the first Drives are in: an Agent that connects later has
    // its Drives fetched without every card making way for a skeleton,
    // which closed any dialog open on one (#313).
    pending:
      agents.isPending ||
      sessions.isPending ||
      (drives.some((q) => q.isPending) && !drives.some((q) => q.data !== undefined)),
    failed,
  };
}

/**
 * The Media libraries a Drive can rip into: every one but the Mirrors, those
 * on its own Agent first. A Rip for another Agent's library is staged in this Agent's
 * spool and delivered by a Transfer (#57).
 */
export function librariesFor(drive: Drive, libraries: readonly MediaLibrary[]): MediaLibrary[] {
  const own = (library: MediaLibrary) => (library.agent_id === drive.agent_id ? 0 : 1);
  return libraries.filter((library) => !library.follows).sort((a, b) => own(a) - own(b));
}

/**
 * The library to suggest: the Collection's default, else the one the Drive
 * last ripped into, else the first there is, as long as it is one the
 * Drive can rip into.
 */
export function suggestedLibrary(
  session: RipSession,
  candidate: Pick<Candidate, "default_media_library_id"> | undefined,
  options: readonly MediaLibrary[],
): { id: number; why?: string } | undefined {
  const usable = (id: number | null | undefined) => id != null && options.some((l) => l.id === id);
  if (usable(candidate?.default_media_library_id)) {
    return { id: candidate!.default_media_library_id!, why: "the Collection's default" };
  }
  if (usable(session.last_media_library_id)) return { id: session.last_media_library_id!, why: "last used here" };
  return options[0] && { id: options[0].id };
}

const passOrder: Record<string, number> = { test: 0, copy: 1, reread: 1 };

/** How far a Rip has got, from 0 to 1: each Track is a test pass and a copy pass. */
export function progressFraction(progress: SessionProgress): number {
  if (progress.tracks_total <= 0) return 0;
  const pass = passOrder[progress.pass] ?? 1;
  const inPass = progress.total > 0 ? Math.min(progress.done / progress.total, 1) : 0;
  const track = Math.min(progress.tracks_done + (pass + inPass) / 2, progress.tracks_total);
  return track / progress.tracks_total;
}

/** "test pass", "copy pass", "re-reading". */
export function passText(pass: string): string {
  if (pass === "reread") return "re-reading";
  return `${pass} pass`;
}

/** "Track 7 of 12 · copy pass", or "Hidden Track · test pass" for the audio before Track 1. */
export function trackLine(session: Pick<RipSession, "tracks">, progress: SessionProgress): string {
  const track = progress.track === 0 ? "Hidden Track" : `Track ${progress.track} of ${session.tracks.length}`;
  return `${track} · ${passText(progress.pass)}`;
}

/** The Candidate a session's Rip was started with, if it is one of them. */
export function startedCandidate(session: RipSession): Candidate | undefined {
  return session.candidates.find((c) => c.disc_id === session.disc_id);
}

/** What a session is about, in a few words: its Release's title, or the disc ID. */
export function sessionTitle(session: RipSession): string {
  return (startedCandidate(session) ?? session.candidates[0])?.release_title ?? "An unknown disc";
}

/** A ripped session's Rip, while its Verdict is Suspect and its files wait for a User. */
export function waitsForReview(session: RipSession, rip: Rip | undefined): boolean {
  return session.state === "ripped" && session.verdict === "suspect" && !!rip?.staged && rip.staged.job_id == null;
}

/** The status bar's Rip sessions: the Drives ripping, and the discs waiting for a User. */
export function useRipTasks(): StatusTask[] {
  const { data } = useQuery(listRipSessionsOptions());
  const agents = useQuery(listAgentsOptions());
  const sessions = data ?? [];
  const suspect = sessions.filter((s) => s.state === "ripped" && s.verdict === "suspect" && s.rip_id != null);
  const rips = useQueries({ queries: suspect.map((s) => getRipOptions({ path: { id: s.rip_id! } })) });
  const ripping = (agents.data ?? []).filter((a) => a.can_rip);
  const drives = useQueries({
    queries: ripping.map((agent) => listAgentDrivesOptions({ path: { id: agent.id } })),
  });
  const navigate = useNavigate();
  const open = { label: "Open", icon: Disc3, onSelect: () => void navigate({ to: "/ripping" }) };
  const where = (session: RipSession) => {
    const agent = agents.data?.find((a) => a.id === session.agent_id);
    const drive = drives.flatMap((q) => q.data ?? []).find((d) => d.id === session.drive_id);
    return [code(agent?.name), drive && driveName(drive)];
  };
  const tasks: StatusTask[] = [];
  for (const session of sessions) {
    // An offline Agent's sessions wait for it to reconnect: nothing to do or watch.
    if (!agents.data?.find((a) => a.id === session.agent_id)?.online) continue;
    const rip = rips[suspect.indexOf(session)]?.data;
    if (session.state === "ripping") {
      tasks.push({
        id: `rip-${session.id}`,
        kind: "rip",
        label: `Ripping ${sessionTitle(session)}`,
        context: <FactsLine parts={[...where(session), session.progress && trackLine(session, session.progress)]} />,
        state: "running",
        progress: session.progress ? progressFraction(session.progress) : undefined,
        action: open,
      });
    } else if ((session.state === "inserted" && session.in_drive) || waitsForReview(session, rip)) {
      tasks.push({
        id: `rip-${session.id}`,
        kind: "rip",
        label: session.state === "inserted" ? `${sessionTitle(session)} is in` : `${sessionTitle(session)} is Suspect`,
        context: <FactsLine parts={where(session)} />,
        state: "waiting",
        action: { label: "Decide", icon: "show", onSelect: open.onSelect },
      });
    }
  }
  return tasks;
}
