// A Mirror's own tab (#1200; design: "The Mirror's page"), which its page
// opens on: how it is kept in step with its source, what it protects, and
// what it repaired. Everything here is readable by every User.

import { Link } from "@tanstack/react-router";
import { useState } from "react";
import {
  Button,
  Card,
  EmptyLine,
  Fact,
  Facts,
  ItemRow,
  ItemRows,
  Notice,
  ProgressBar,
  Row,
  ShowAllButton,
  Skeleton,
  StatusCell,
  Text,
  TextLink,
  ToneText,
} from "kumimono";
import { ArrowUpToLine, CircleArrowUp, FlaskConical, RefreshCw, Umbrella, WifiOff, Wrench } from "lucide-react";

import type { Agent, FileVerification, Follows, LastVerify, MediaLibrary } from "@/client";
import { FailingFiles } from "@/components/media-libraries/failing-files";
import {
  aboutTime,
  behindText,
  count,
  firstCopy,
  hoursADay,
  hoursText,
  type Mirror,
  problemOf,
  seenAt,
  type Standing,
  StandingLine,
} from "@/components/media-libraries/mirrors";
import { PausedNotice, useAnswerText } from "@/components/media-libraries/removals";
import { useIsAdmin } from "@/lib/admin";
import { bytes, clock, clockAndDay, dayAndClock, daysSince, formatNumber, hour, shortDay } from "@/lib/format";

type Around = {
  mirror: Mirror;
  /** Its source library; it is always in the list. */
  source: MediaLibrary | undefined;
  agent: Agent | undefined;
  sourceAgent: Agent | undefined;
  standing: Standing;
};

export function MirrorTab(around: Around) {
  const { mirror } = around;
  const from = around.source?.name ?? "its source";
  if (mirror.follows.held_back === "dry_run") {
    return (
      <>
        <DryRun {...around} from={from} />
        <Protects mirror={mirror} from={from} />
      </>
    );
  }
  return (
    <>
      <Notices {...around} from={from} />
      <InStep {...around} from={from} />
      <FailingFiles mirror={mirror} />
      <Protects mirror={mirror} from={from} />
      <Repairs mirror={mirror} from={from} />
    </>
  );
}

/** Before it starts in a folder that has files: what an Administrator has to look at first (#1176). */
function DryRun({ mirror, standing, from }: Around & { from: string }) {
  const admin = useIsAdmin();
  return (
    <Card icon={RefreshCw} title={`Keeping in step with ${from}`}>
      <StandingLine standing={standing} />
      <Text>
        {mirror.follow_dry_run === "waiting"
          ? `${admin ? "" : "An Administrator has to look at it first. "}Copying starts when what happens to the files in its folder is confirmed.`
          : "Copying starts once its folder has been read. If there are files in it, an Administrator sees first what happens to each."}
      </Text>
      {admin && (
        <Row>
          <Button
            icon={FlaskConical}
            link={<Link to="/settings/media-libraries/$id" params={{ id: String(mirror.id) }} />}
          >
            Open dry run
          </Button>
        </Row>
      )}
    </Card>
  );
}

/** Its first load, for one the list has named already. */
export function MirrorTabSkeleton({ from }: { from: string | undefined }) {
  return (
    <>
      <Card icon={RefreshCw} title={from ? `Keeping in step with ${from}` : "Keeping in step"}>
        <Skeleton width="2/3" />
        <Skeleton width="1/3" />
      </Card>
      <Card icon={Umbrella} title="What it protects">
        <Skeleton width="2/3" />
        <Skeleton />
        <Skeleton width="1/3" />
      </Card>
    </>
  );
}

/** Why nothing is copied now, or why it falls behind. */
function Notices({ mirror, source, agent, sourceAgent, from }: Around & { from: string }) {
  const { follows } = mirror;
  const long = follows.state === "behind" ? problemOf(follows, "behind") : undefined;
  const limited = !follows.same_agent && (follows.max_mbit_per_second != null || follows.copying_hours != null);
  const online = agent?.online !== false && sourceAgent?.online !== false;
  const lastSeen = (a: Agent) => a.last_seen_at && ` It was last seen ${seenAt(a.last_seen_at)}.`;
  const carriesOn =
    follows.state === "behind" ? "Copying carries on where it stopped when it's back." : `What changes in ${from} is copied when it's back.`;
  const admin = useIsAdmin();
  // Off for so long that it may not come back (#1203). A Mirror on the same machine is off with it.
  const lost = admin && sourceAgent && !sourceAgent.online && sourceAgent.id !== agent?.id && daysSince(sourceAgent.last_seen_at ?? sourceAgent.created_at) >= LOST_DAYS;
  return (
    <>
      <PausedNotice mirror={mirror} from={from} />
      {agent && !agent.online && (
        <Notice icon={WifiOff} title={`${agent.name} is offline`}>
          {carriesOn}
          {lastSeen(agent)}
        </Notice>
      )}
      {lost && <OfferTakeOver mirror={mirror} from={from} sourceAgent={sourceAgent} />}
      {source && !lost && sourceAgent && !sourceAgent.online && sourceAgent.id !== agent?.id && (
        <Notice icon={WifiOff} title={`${sourceAgent.name}, which has ${source.name}, is offline`}>
          {carriesOn}
          {lastSeen(sourceAgent)}
        </Notice>
      )}
      {follows.held_back === "agent_outdated" && (
        <Notice tone="warning" icon={CircleArrowUp} title={`${agent?.name ?? "Its Agent"}'s Agent is too old to keep a Mirror`}>
          Upgrade it to 1.9 or later, and copying starts by itself. Nothing is copied before that.
        </Notice>
      )}
      {long && follows.held_back !== "agent_outdated" && (
        <Notice
          tone="warning"
          title={
            follows.in_step_at
              ? `It hasn't been in step since ${shortDay(follows.in_step_at, { long: true })}`
              : `It has been behind since ${shortDay(long.since, { long: true })}`
          }
        >
          {online && limited ? (
            <>
              {from} changes faster than its hours and highest speed let it copy. Raise them in its{" "}
              <TextLink link={<Link to="/settings/media-libraries/$id" params={{ id: String(mirror.id) }} />}>settings</TextLink>.
            </>
          ) : online ? (
            `${from} changes faster than it can be copied, or something keeps its files from being copied.`
          ) : (
            "It catches up once both Agents are online."
          )}
        </Notice>
      )}
    </>
  );
}

/** For how many days the source's Agent is offline before the page offers to take over. */
const LOST_DAYS = 7;

/** The source's Agent has been offline for days: this Mirror can become the library (`take-over.tsx`). */
function OfferTakeOver({ mirror, from, sourceAgent }: { mirror: Mirror; from: string; sourceAgent: Agent }) {
  const { follows } = mirror;
  const seen = sourceAgent.last_seen_at;
  return (
    <Notice
      tone="warning"
      icon={WifiOff}
      title={seen ? `${sourceAgent.name} has been offline since ${shortDay(seen, { long: true })}` : `${sourceAgent.name} is offline`}
      actions={
        <Button icon={ArrowUpToLine} link={<Link to="/media-libraries/$id/take-over" params={{ id: String(mirror.id) }} />}>
          {`Take over from ${from}…`}
        </Button>
      }
    >
      If that machine isn't coming back, this Mirror can take over and become the library.{" "}
      {follows.state === "behind"
        ? `It was ${behindText(follows.behind)}, and you see first what it lacks. No file is copied or moved.`
        : `It has every Holding ${from} had, and no file is copied or moved.`}{" "}
      If it is coming back, there's nothing to do.
    </Notice>
  );
}

const HOUR = 3600;
const DAY = 24 * HOUR;

/** How long what's left takes, or nothing while there's nothing to go by. */
function timeLeft(follows: Follows): string | undefined {
  const { estimate, behind } = follows;
  if (!estimate) return undefined;
  const speed = follows.same_agent ? undefined : follows.max_mbit_per_second;
  const at = speed == null ? "" : ` at ${formatNumber(speed)} Mbit/s`;
  const hours = follows.same_agent ? undefined : follows.copying_hours;
  const copying = behind.bytes / Math.max(estimate.bytes_per_second, 1);
  if (hours && copying > hoursADay(hours) * HOUR) {
    const openings = Math.ceil(estimate.seconds / DAY);
    return `About ${count(openings, hours.from > hours.to ? "night" : "day")}, copying from ${hoursText(hours)}${at}`;
  }
  if (follows.held_back === "outside_hours") return `${aboutTime(copying)} of copying`;
  return `${aboutTime(estimate.seconds)}${estimate.seconds >= DAY ? at : ""}`;
}

/** What waits, and for what. */
function waiting({ mirror: { follows }, agent, sourceAgent }: Around, from: string): string {
  const failing = problemOf(follows, "failing_files");
  const { holdings, files } = follows.behind;
  if (failing && failing.files >= files) {
    return `${count(files, "file")} of ${count(holdings, "Holding")}, which ${files === 1 ? "keeps" : "keep"} failing`;
  }
  const what =
    follows.held_back === "agent_outdated" && firstCopy(follows)
      ? `Every Holding in ${from}`
      : `Files of ${count(holdings, "Holding")}`;
  const away = [agent, sourceAgent].find((a) => a && !a.online);
  if (away) return `${what}, for ${away.name} to come back`;
  if (failing) return `${what}. ${failing.files === 1 ? "1 file keeps failing" : `${formatNumber(failing.files)} files keep failing`}`;
  return what;
}

function InStep(around: Around & { from: string }) {
  const admin = useIsAdmin();
  const { mirror, source, agent, sourceAgent, standing, from } = around;
  const { follows } = mirror;
  const { behind } = follows;
  const first = firstCopy(follows);
  const copying = agent?.online !== false && sourceAgent?.online !== false && follows.held_back !== "agent_outdated";
  const failing = problemOf(follows, "failing_files");
  const left = copying && !(failing && failing.files >= behind.files) ? timeLeft(follows) : undefined;
  const hours = follows.copying_hours;
  const lost = follows.removals?.holdings ?? 0;
  const size = source?.holdings_size ?? 0;
  const progress = first && copying && size > 0;
  // One being copied is a Holding of the Mirror already, so what's behind says it better.
  const total = source?.holding_count ?? 0;
  const here = Math.max(0, total - behind.holdings);
  const answered = useAnswerText(mirror, from);
  return (
    <Card icon={RefreshCw} title={`Keeping in step with ${from}`}>
      {follows.state === "in_step" ? (
        <Text>
          {`Every Holding in ${from} is here, byte for byte.`}
          {sourceAgent && !sourceAgent.online && sourceAgent.last_seen_at
            ? ` In step when ${sourceAgent.name} was last seen, ${seenAt(sourceAgent.last_seen_at)}.`
            : follows.in_step_since && ` In step since ${clockAndDay(follows.in_step_since)}.`}
        </Text>
      ) : follows.state === "paused" ? (
        <Text>
          {follows.in_step_at
            ? `It was in step until ${clockAndDay(follows.in_step_at)}, when ${from} lost ${count(lost, "Holding")} at once.`
            : `${from} lost ${count(lost, "Holding")} at once.`}
        </Text>
      ) : (
        <>
          <StandingLine standing={standing}>{behindText(behind)}</StandingLine>
          {progress && (
            <ProgressBar
              label="The first copy"
              // Never full while something is left.
              value={Math.min(0.99, Math.max(0, 1 - behind.bytes / size))}
            />
          )}
          <Facts>
            {progress ? (
              <Fact label="Here so far">
                {`${formatNumber(here)} of ${count(total, "Holding")}. Each can be restored as soon as it's here`}
              </Fact>
            ) : (
              <Fact label="Waiting">{waiting(around, from)}</Fact>
            )}
            {copying && follows.held_back === "outside_hours" && follows.copying_starts_at && hours && (
              <Fact label="Starts again">
                {`${seenAt(follows.copying_starts_at).replace(/^on /, "").replace(/^t/, "T")}. It copies from ${hoursText(hours)}${
                  clock(follows.copying_starts_at) === hour(hours.from) ? "" : ", the server's time"
                }`}
              </Fact>
            )}
            {left && <Fact label="Time left">{left}</Fact>}
            {progress && <Fact label="Started">{dayAndClock(mirror.created_at)}</Fact>}
            {follows.in_step_at && <Fact label="Last in step">{dayAndClock(follows.in_step_at)}</Fact>}
          </Facts>
        </>
      )}
      {follows.kept_holdings > 0 && (
        <Text>
          {`It also keeps ${count(follows.kept_holdings, "Holding")} that ${from} no longer has.`}
          {admin && (
            <>
              {" "}
              <TextLink link={<Link to="/media-libraries/$id/restore" params={{ id: mirror.id }} search={{ view: "kept" }} />}>
                Restore or remove {follows.kept_holdings === 1 ? "it" : "them"}
              </TextLink>
            </>
          )}
        </Text>
      )}
      {answered && (
        <Text size="small" muted>
          {answered}
        </Text>
      )}
      <NotFollowed mirror={mirror} from={from} />
    </Card>
  );
}

/** Found albums of the source have no Holding, so they aren't mirrored. */
function NotFollowed({ mirror, from }: { mirror: Mirror; from: string }) {
  const admin = useIsAdmin();
  const n = mirror.not_followed ?? 0;
  if (n === 0) return null;
  const which = n === 1 ? `1 Found album in ${from} isn't` : `${formatNumber(n)} Found albums in ${from} aren't`;
  const them = n === 1 ? "it" : "them";
  return (
    <Text size="small" muted>
      {admin ? (
        <>
          {which} mirrored until {n === 1 ? "it's" : "they're"} confirmed.{" "}
          <TextLink link={<Link to="/media-libraries/$id/scan" params={{ id: mirror.follows.source_media_library_id }} />}>
            Review {them}
          </TextLink>
        </>
      ) : (
        `${which} mirrored until an Administrator confirms ${them}.`
      )}
    </Text>
  );
}

function Protects({ mirror, from }: { mirror: Mirror; from: string }) {
  const { follows } = mirror;
  const days = mirror.trash_retention_days;
  return (
    <Card icon={Umbrella} title="What it protects">
      <Facts>
        <Fact label="Where">
          {follows.same_agent ? (
            <ToneText tone="warning">On the same machine as {from}, so it isn't an offsite copy</ToneText>
          ) : (
            `On another machine than ${from}`
          )}
        </Fact>
        <Fact label="Trash">
          {`Keeps what ${from} removes${days == null ? "" : ` for ${count(days, "day")}`}, ${
            mirror.trash_size > 0 ? `${bytes(mirror.trash_size)} now` : "empty now"
          }`}
        </Fact>
        <Fact label="Verified">
          <Verified mirror={mirror} />
        </Fact>
        {!follows.same_agent && (
          <Fact label="Highest speed">
            {follows.max_mbit_per_second == null ? "No limit" : `${formatNumber(follows.max_mbit_per_second)} Mbit/s`}
          </Fact>
        )}
      </Facts>
    </Card>
  );
}

/**
 * How a verify of all its files went, the last or the one under way. Those
 * not repaired yet are copied by themselves, so they're only a warning when
 * files keep failing; once it's in step, nothing is left of them to do.
 */
function verified(last: LastVerify, follows: Follows): { text: string; warn: boolean } {
  const { files, files_total: total, intact, repaired } = last;
  const n = formatNumber;
  const wrong = Math.max(0, files - intact - repaired);
  const left = follows.state === "in_step" ? 0 : wrong;
  if (!last.ended_at) {
    return {
      text: ["Now", total > 0 && `: ${n(files)} of ${count(total, "file")}`, repaired > 0 && `, ${n(repaired)} repaired so far`]
        .filter(Boolean)
        .join(""),
      warn: false,
    };
  }
  if (files === 0 && total > 0) return { text: `none of its ${count(total, "file")} could be checked`, warn: true };
  const parts = [
    // Cancelled, or a Holding of it couldn't be read.
    files < total && `${n(files)} of ${count(total, "file")} checked`,
    files < total ? `${n(intact)} intact` : wrong > 0 ? `${n(intact)} of ${count(files, "file")} intact` : `${count(intact, "file")} intact`,
    repaired > 0 && `${n(repaired)} repaired`,
    left > 0 && `${n(left)} not repaired yet`,
  ];
  return { text: parts.filter(Boolean).join(", "), warn: files < total || (left > 0 && !!problemOf(follows, "failing_files")) };
}

/** What its last verify found and did, and when the next is. */
function Verified({ mirror }: { mirror: Mirror }) {
  const last = mirror.last_verify;
  const next = mirror.verify_schedule?.next_at;
  const nextAt = next && `${shortDay(next)}, ${clock(next)}`;
  if (!last) return nextAt ? `Not yet. First on ${nextAt}` : "Not yet, and nothing is scheduled";
  const { text, warn } = verified(last, mirror.follows);
  if (!last.ended_at) return text;
  return (
    <>
      {shortDay(last.started_at)}: {warn ? <ToneText tone="warning">{text}</ToneText> : text}.
      {nextAt ? ` Next ${nextAt}` : " No other is scheduled"}
    </>
  );
}

const foundWords: Record<FileVerification, string> = {
  intact: "Repaired",
  changed: "Changed, repaired",
  audio_changed: "Audio changed, repaired",
  missing: "Missing, repaired",
};

const SHOWN_REPAIRS = 5;

/** What its verifies found wrong and copied again; nothing before the first. */
function Repairs({ mirror, from }: { mirror: Mirror; from: string }) {
  const [all, setAll] = useState(false);
  const { repairs } = mirror.follows;
  const last = mirror.last_verify;
  if (repairs.length === 0 && !last?.ended_at) return null;
  if (repairs.length === 0) {
    return (
      <Card icon={Wrench} title="Latest repairs">
        <EmptyLine>
          {last && last.intact < last.files_total
            ? "Nothing has been repaired yet."
            : "Its last verify found every file intact."}
        </EmptyLine>
      </Card>
    );
  }
  return (
    <Card
      icon={Wrench}
      title="Latest repairs"
      description={`Files a verify found damaged or missing here, copied again from ${from}`}
      flush
      footer={
        repairs.length > SHOWN_REPAIRS ? (
          <Row>
            <ShowAllButton total={repairs.length} limit={SHOWN_REPAIRS} open={all} onOpenChange={setAll} />
          </Row>
        ) : undefined
      }
    >
      <ItemRows label="Latest repairs">
        {(all ? repairs : repairs.slice(0, SHOWN_REPAIRS)).map((repair) => {
          const cut = repair.path.lastIndexOf("/");
          return (
            <ItemRow
              key={`${repair.path} ${repair.repaired_at}`}
              title={repair.path.slice(cut + 1)}
              mono
              description={
                // Of a Holding that's gone, where it was.
                repair.title
                  ? [repair.title.display.value, repair.artist_credit?.display].filter(Boolean).join(" · ")
                  : cut > 0
                    ? repair.path.slice(0, cut)
                    : undefined
              }
              detail={`${shortDay(repair.repaired_at)}, ${clock(repair.repaired_at)}`}
              status={<StatusCell tone="success">{foundWords[repair.found]}</StatusCell>}
            />
          );
        })}
      </ItemRows>
    </Card>
  );
}
