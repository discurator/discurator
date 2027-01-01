// The live event stream (`GET /api/events`), feeding TanStack Query.
//
// The generated `events()` retries only after an error and forgets the last
// id between calls, so this runs its own loop
// (docs/agents/rewrite/live-updates.md): one attempt per call, the last id
// kept across them and sent as `Last-Event-ID`, and a backoff between
// attempts (`reconnect.ts`, which says when a connection counts as working).
// Whatever the server replays or sends lands in the cache through
// `invalidations.ts`; a `resync` invalidates everything.
//
// The page's first queries are fetched while the first connection is still
// being made, so an event published in between would be lost (#286). The
// shell fetches `GET /api/me` before anything else, and its `event_id` is
// the stream's position then: the first connection resumes from it, and the
// server replays whatever came after.

import { type QueryClient, useQueryClient } from "@tanstack/react-query";
import {
  createContext,
  type ReactNode,
  useContext,
  useEffect,
  useRef,
  useState,
} from "react";

import { events, type LiveEvent, type Me } from "@/client";
import { meQueryKey } from "@/client/@tanstack/react-query.gen";
import { invalidationFor } from "@/live/invalidations";
import { Reconnect } from "@/live/reconnect";
import { markStale } from "@/live/stale";

export type LiveStatus =
  /** The first connection is being made. */
  | { state: "connecting" }
  | { state: "open" }
  /** The stream dropped (at `since`) and is reconnecting. */
  | { state: "paused"; since: Date };

const LiveStatusContext = createContext<LiveStatus>({ state: "connecting" });

/** Whether live updates are flowing, for the "Live updates paused" strip. */
export function useLiveStatus(): LiveStatus {
  return useContext(LiveStatusContext);
}

type Listener = (event: LiveEvent) => void;
const listeners = new Set<Listener>();

/**
 * Call `handler` for every live event of type `type`, for things that are
 * more than a refetch: progress to show, a toast. Caches are already handled
 * by `invalidations.ts`.
 */
export function useLiveEvent<T extends LiveEvent["type"]>(
  type: T,
  handler: (event: Extract<LiveEvent, { type: T }>) => void,
) {
  const latest = useRef(handler);
  useEffect(() => {
    latest.current = handler;
  });
  useEffect(() => {
    const listener: Listener = (event) => {
      if (event.type === type) {
        latest.current(event as Extract<LiveEvent, { type: T }>);
      }
    };
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  }, [type]);
}

/**
 * Holds the event stream open while it is mounted, which is while someone is
 * signed in. `onUnauthenticated` runs when the server refuses the stream
 * because the session has ended.
 */
export function LiveUpdatesProvider({
  children,
  onUnauthenticated,
}: {
  children: ReactNode;
  onUnauthenticated: () => void;
}) {
  const queryClient = useQueryClient();
  const [status, setStatus] = useState<LiveStatus>({ state: "connecting" });
  const signOut = useRef(onUnauthenticated);
  useEffect(() => {
    signOut.current = onUnauthenticated;
  });

  useEffect(() => {
    const controller = new AbortController();
    void stream({
      signal: controller.signal,
      queryClient,
      resumeFrom: queryClient.getQueryData<Me>(meQueryKey())?.event_id,
      onStatus: setStatus,
      onUnauthenticated: () => signOut.current(),
    });
    return () => controller.abort();
  }, [queryClient]);

  return <LiveStatusContext value={status}>{children}</LiveStatusContext>;
}

async function stream({
  signal,
  queryClient,
  onStatus,
  onUnauthenticated,
  resumeFrom,
}: {
  signal: AbortSignal;
  queryClient: QueryClient;
  onStatus: (status: LiveStatus) => void;
  onUnauthenticated: () => void;
  /** Where the first connection starts from: `GET /api/me`'s `event_id`. */
  resumeFrom: string | undefined;
}) {
  let lastId = resumeFrom;
  const reconnect = new Reconnect();
  let pausedSince: Date | undefined;

  while (!signal.aborted) {
    let httpStatus = 0;
    let opened = false;
    try {
      const { stream } = await events({
        signal,
        headers: lastId ? { "Last-Event-ID": lastId } : undefined,
        // One attempt per call: the loop below reconnects, whatever the
        // reason the stream ended.
        sseMaxRetryAttempts: 1,
        fetch: async (request) => {
          const response = await fetch(request);
          httpStatus = response.status;
          return response;
        },
        onSseEvent: (event) => {
          // Every connection opens with an id-only event, so there is
          // always an id to resume from.
          if (event.id) lastId = event.id;
          if (!opened) {
            opened = true;
            reconnect.opened(Date.now());
            pausedSince = undefined;
            onStatus({ state: "open" });
          }
        },
      });
      for await (const event of stream) {
        reconnect.delivered();
        apply(queryClient, event);
      }
    } catch {
      // An aborted or failed connection; handled below like any other end.
    }
    if (signal.aborted) return;
    if (httpStatus === 401) {
      onUnauthenticated();
      return;
    }
    const delay = reconnect.ended(Date.now());
    pausedSince ??= new Date();
    onStatus({ state: "paused", since: pausedSince });
    await sleep(delay, signal);
  }
}

function apply(queryClient: QueryClient, event: LiveEvent) {
  const stale = invalidationFor(event, queryClient);
  if (stale === "all") {
    void markStale(queryClient);
  } else {
    for (const queryKey of stale) {
      void markStale(queryClient, { queryKey });
    }
  }
  for (const listener of listeners) listener(event);
}

function sleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, ms);
    signal.addEventListener(
      "abort",
      () => {
        clearTimeout(timer);
        resolve();
      },
      { once: true },
    );
  });
}
