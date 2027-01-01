// When to reconnect the live event stream.
//
// A connection opening isn't proof that it works: a server or a proxy that
// accepts the stream and closes it straight away would otherwise count every
// attempt as a success and get retried about once a second forever. So a
// connection only resets the backoff once it has done something: delivered
// an event, or stayed open for `STABLE_MS` (the agent's reconnect uses the
// same rule).

/** A connection that stayed open this long worked. */
export const STABLE_MS = 30_000;

/** The longest wait between attempts, before jitter. */
export const MAX_DELAY_MS = 30_000;

/** Delay before reconnect attempt `n` (from 1): 1 s doubling to 30 s, ±20 %. */
export function backoff(n: number, random: () => number = Math.random): number {
  const base = Math.min(1000 * 2 ** (n - 1), MAX_DELAY_MS);
  return base * (0.8 + random() * 0.4);
}

/** The failure count behind the backoff, across connection attempts. */
export class Reconnect {
  private failures = 0;
  private openedAt: number | undefined;

  /** The current attempt's connection opened at `now`. */
  opened(now: number) {
    this.openedAt = now;
  }

  /** The current connection delivered an event, so it works. */
  delivered() {
    this.failures = 0;
  }

  /**
   * The current attempt ended at `now`, whether it never connected, was
   * refused or was closed: how long to wait before the next one.
   */
  ended(now: number): number {
    if (this.openedAt !== undefined && now - this.openedAt >= STABLE_MS) {
      this.failures = 0;
    }
    this.openedAt = undefined;
    this.failures += 1;
    return backoff(this.failures);
  }
}
