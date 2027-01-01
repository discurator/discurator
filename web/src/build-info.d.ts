/**
 * The web app's own version, as `vite.config.ts` sets it when it builds:
 * `DISCURATOR_VERSION`, or `packaging/version.sh` where there's a git
 * checkout. `null` when neither was there (#728).
 */
declare const __DISCURATOR_WEB_VERSION__: string | null;

/** The year this build was made, for About's copyright line (#1444). */
declare const __DISCURATOR_BUILD_YEAR__: number;
