// A page's summary line (#406): counts beside its title, joined with " · ",
// such as "1,284 Copies · 912 ripped (71%) · 37 Suspect".
//
//   <SummaryLine
//     phones
//     items={[count, ripped, <SummaryLink link={<Link to="/browse" search={{ rip: ["suspect"] }} />}>37 Suspect</SummaryLink>]}
//   />
//
// Plain counts are muted. A count that's a link, one that applies a filter or
// opens a page, is a Kumimono `SummaryLink`: the accent's text colour,
// underlined, so it reads as a link without hovering
// (docs/agents/web-design.md, Summary line).
//
// The line goes into the Kit's header: beside the title on desktops, and
// opening the content on phones, where only a page that says `phones` shows
// it.

import { useIsPhone } from "kumimono";
import type { ReactNode } from "react";

import { PageSummary } from "@/components/shell/page-slots";

export function SummaryLine({
  items,
  phones = false,
}: {
  /** The line's parts, in order; `false`, `null`, `undefined` and `""` are left out. */
  items: (ReactNode | false | null | undefined)[];
  /** Show the line on phones too. */
  phones?: boolean;
}) {
  const phone = useIsPhone();
  if (phone && !phones) return null;
  return <PageSummary parts={items} />;
}
