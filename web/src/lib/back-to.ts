// Going back to a page as the User left it (#407): a list's filters, sort,
// page and search, and where it was scrolled to.
//
// `trackHistory(router)` remembers, for each path, the entry of this tab's
// history that last showed it. When that entry is still behind the current
// one, `stepsBackTo(router, path)` says how far back it is, and going back
// that far brings the page back exactly as it was. Otherwise (the User came
// some other way, or reloaded, which forgets this) it answers `undefined`,
// and the caller navigates to the path as usual: a list opened without
// parameters puts the User's saved view in its URL (#384).

import type { AnyRouter, ParsedLocation } from "@tanstack/react-router";

/** The history index of the entry that last showed each path. */
const shown = new Map<string, number>();

function indexOf(location: ParsedLocation): number | undefined {
  const index = (location.state as { __TSR_index?: unknown }).__TSR_index;
  return typeof index === "number" ? index : undefined;
}

/** Follow the router's history; call once. */
export function trackHistory(router: AnyRouter): () => void {
  return router.subscribe("onResolved", ({ toLocation }) => {
    const index = indexOf(toLocation);
    if (index === undefined) return;
    // This entry is now this page, and the entries after it are going (on a
    // push) or may go: forget what they showed.
    for (const [path, at] of shown) if (at >= index) shown.delete(path);
    shown.set(toLocation.pathname, index);
  });
}

/** How many entries back `path` was last shown, while that entry is still in this tab's history. */
export function stepsBackTo(router: AnyRouter, path: string): number | undefined {
  const at = shown.get(path);
  const now = indexOf(router.state.location);
  if (at === undefined || now === undefined || at >= now) return undefined;
  return now - at;
}
