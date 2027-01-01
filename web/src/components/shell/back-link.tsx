// A link up to the page a page sits under, such as an Artist's list (#407):
// the breadcrumb's crumbs, the phone's back button, and the sidebar's list
// while the page is under it. When the User came from that page, it goes
// back in history, so the page is as they left it (`lib/back-to.ts`);
// otherwise it is an ordinary link. A click with a modifier (a new tab)
// stays an ordinary link.

import { useRouter } from "@tanstack/react-router";
import type { MouseEvent } from "react";

import { stepsBackTo } from "@/lib/back-to";

/** `to` with the params put in: the path history knows it by. */
export function pathOf(to: string, params?: Record<string, string>): string {
  return to.replace(/\$(\w+)/g, (_, key: string) => params?.[key] ?? "");
}

/**
 * The `onClick` of a `Link` up to a page, which goes back in history when it
 * can: `<Link to={to} onClick={backTo(to)} />`. `params` are the current
 * page's, for a crumb with one (`/releases/$id`).
 */
export function useBackTo() {
  const router = useRouter();
  return (to: string, params?: Record<string, string>) => (event: MouseEvent) => {
    if (event.defaultPrevented || event.button !== 0) return;
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    const steps = stepsBackTo(router, pathOf(to, params));
    if (steps === undefined) return;
    event.preventDefault();
    router.history.go(-steps);
  };
}
