// Comparing the versions the server and its Agents run (#493): `1.2.0`, or a
// development build's `1.3.0-dev.866+g14ea0d2`, by SemVer's precedence. The
// build metadata after `+` doesn't count; a pre-release's numeric parts
// compare as numbers, so a dev build with more commits is the newer.

import { useQuery } from "@tanstack/react-query";

import { healthzOptions } from "@/client/@tanstack/react-query.gen";

type Parsed = { core: [number, number, number]; pre: string[] };

const SEMVER = /^v?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$/;

function parse(version: string): Parsed | undefined {
  const match = SEMVER.exec(version.trim());
  if (!match) return undefined;
  return {
    core: [Number(match[1]), Number(match[2]), Number(match[3])],
    pre: match[4] ? match[4].split(".") : [],
  };
}

function compareIdentifiers(a: string, b: string): number {
  const numeric = /^\d+$/;
  if (numeric.test(a) && numeric.test(b)) return Math.sign(Number(a) - Number(b));
  // Numeric identifiers sort before alphanumeric ones.
  if (numeric.test(a)) return -1;
  if (numeric.test(b)) return 1;
  return a < b ? -1 : a > b ? 1 : 0;
}

/** -1, 0 or 1 as `a` precedes, equals or follows `b`; `undefined` when either isn't a version. */
export function compareVersions(a: string, b: string): number | undefined {
  const x = parse(a);
  const y = parse(b);
  if (!x || !y) return undefined;
  for (let i = 0; i < 3; i++) {
    if (x.core[i] !== y.core[i]) return Math.sign(x.core[i] - y.core[i]);
  }
  // A release follows its pre-releases.
  if (!x.pre.length || !y.pre.length) return Math.sign(y.pre.length - x.pre.length);
  for (let i = 0; i < Math.min(x.pre.length, y.pre.length); i++) {
    const order = compareIdentifiers(x.pre[i], y.pre[i]);
    if (order) return order;
  }
  return Math.sign(x.pre.length - y.pre.length);
}

/** How an Agent's version stands against the server's: nothing when either is unknown or they're the same. */
export function versionHint(agent: string | null | undefined, server: string | undefined) {
  if (!agent || !server) return undefined;
  const order = compareVersions(agent, server);
  if (order === undefined || order === 0) return undefined;
  return order < 0 ? ("older" as const) : ("newer" as const);
}

/** The server's version, as `/healthz` says (the sidebar shows it too). */
export function useServerVersion(): string | undefined {
  return useQuery(healthzOptions()).data?.version;
}
