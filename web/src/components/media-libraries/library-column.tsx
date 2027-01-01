// The libraries, to pick the one to browse (#528; design: "Media libraries ·
// pick a library from the column"): beside the picked library where there's
// room, and the whole page where there isn't. Each says its Agent's
// presence, its Holdings and their size, its last Scan and, for an
// Administrator, the Found albums waiting for review. A Mirror (#1200) comes
// right after its source, and says how it stands in place of the last two.

import { Link } from "@tanstack/react-router";
import { Badge, PickerItem, PickerList, SummaryLine } from "kumimono";

import type { Agent, MediaLibrary } from "@/client";
import { AgentPresence, LastScan, RootBadge } from "@/components/media-libraries/library";
import { isMirror, StandingLine, standings, withMirrors } from "@/components/media-libraries/mirrors";
import { bytes, formatNumber } from "@/lib/format";

export function LibraryColumn({
  libraries,
  agents,
  waiting,
}: {
  libraries: MediaLibrary[];
  agents: Map<number, Agent>;
  /** Found albums to review, by library, for an Administrator. */
  waiting: Map<number, number>;
}) {
  const byId = new Map(libraries.map((library) => [library.id, library]));
  const standing = standings(byId, agents);
  return (
    <PickerList>
      {withMirrors(libraries).map((library) => {
        const agent = agents.get(library.agent_id);
        if (isMirror(library)) {
          const source = byId.get(library.follows.source_media_library_id);
          return (
            <PickerItem
              key={library.id}
              title={library.name}
              badge={<RootBadge library={library} />}
              link={<Link to="/media-libraries/$id" params={{ id: library.id }} />}
            >
              <SummaryLine parts={[`Mirror of ${source?.name ?? "…"}`, <AgentPresence agent={agent} />]} />
              <StandingLine standing={standing(library)} />
            </PickerItem>
          );
        }
        const holdings = library.holding_count;
        const toReview = waiting.get(library.id);
        return (
          <PickerItem
            key={library.id}
            title={library.name}
            badge={
              <>
                <RootBadge library={library} />
                {!!toReview && <Badge tone="warning">{formatNumber(toReview)} to review</Badge>}
              </>
            }
            link={<Link to="/media-libraries/$id" params={{ id: library.id }} />}
          >
            <AgentPresence agent={agent} />
            <SummaryLine
              parts={[
                holdings === 0
                  ? "No Holdings"
                  : `${formatNumber(holdings)} ${holdings === 1 ? "Holding" : "Holdings"}`,
                holdings > 0 && bytes(library.holdings_size),
                <LastScan library={library} prefix="Scanned " />,
              ]}
            />
          </PickerItem>
        );
      })}
    </PickerList>
  );
}
