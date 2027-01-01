// A Mirror takes over from its source, when that is lost (#1203, #1177, ADR
// 0021; design: "Take over"): what is only in its trash (#1278) and what it lacks come first, with a tick for it,
// then the settings, the source's other Mirrors and the Collections that come
// along. When the source still works, the page points to Restore instead and
// wants a tick for that too. Nothing is copied, moved or changed on any disk.

import { useMutation, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import {
  Button,
  Card,
  CheckboxField,
  Code,
  type ListColumn,
  ListToolbar,
  ListView,
  Notice,
  ObjectHeader,
  QuickFilter,
  RadioGroup,
  Row,
  ShowAllButton,
  Skeleton,
  Stack,
  Text,
  TextCell,
  TextLink,
  TitleCell,
  useRowsPerPage,
} from "kumimono";
import { ArrowUpToLine, FileX, FlaskConical, GitCompare } from "lucide-react";
import { type ReactNode, useState } from "react";

import type { Agent, LackingHolding, LackingKind, MediaLibrary, RestorablePage } from "@/client";
import { getMediaLibraryQueryKey, listMediaLibraryRestorableOptions, stopFollowingMediaLibraryMutation } from "@/client/@tanstack/react-query.gen";
import { kitSorts, NoneMatch, Paging, sortId, sortOf } from "@/components/browse/list-parts";
import type { SortChoice, SortOptions } from "@/components/browse/sort";
import { useAgents, useMediaLibraries } from "@/components/jobs/hooks";
import { filesText, type Lacking, lackingId, lackingOptions, lackingWords } from "@/components/media-libraries/lacking";
import { behindText, count, isMirror, type Mirror, seenAt } from "@/components/media-libraries/mirrors";
import { EmptyState, ErrorAlert } from "@/components/states";
import { useCollections } from "@/lib/catalogue";
import { errorMessage, formatNumber, shortDay } from "@/lib/format";
import { keepAnswer } from "@/live/stale";

export function TakeOverPage({ mirror }: { mirror: Mirror }) {
  const libraries = useMediaLibraries();
  const from = libraries.get(mirror.follows.source_media_library_id)?.name ?? "its source";
  if (mirror.follows.held_back !== "dry_run") return <TakeOver mirror={mirror} from={from} />;
  return (
    <>
      <ObjectHeader title={`Take over from ${from}`} />
      <EmptyState
        icon={FlaskConical}
        title={`${mirror.name} hasn't started yet`}
        actions={
          <Button
            icon={FlaskConical}
            link={<Link to="/settings/media-libraries/$id" params={{ id: String(mirror.id) }} />}
          >
            Open dry run
          </Button>
        }
      >
        What happens to the files in its folder isn't confirmed. Do that first, or discard the dry run.
      </EmptyState>
    </>
  );
}

function TakeOver({ mirror, from }: { mirror: Mirror; from: string }) {
  const { id, name, follows } = mirror;
  const sourceId = follows.source_media_library_id;
  const libraries = useMediaLibraries();
  const agents = useAgents();
  const source = libraries.get(sourceId);
  const sourceAgent = source && agents.get(source.agent_id);
  const works = sourceAgent?.online === true;
  const lacking = useQuery(lackingOptions(id));
  const missing = lacking.data?.holdings ?? 0;
  // The first removed, and so the first to be deleted, first.
  const trash = useQuery(listMediaLibraryRestorableOptions({ path: { id }, query: { kind: ["removed"], sort: "since", limit: 100 } }));

  const [anyway, setAnyway] = useState(false);
  // The number agreed to, so that one that changes behind the tick isn't.
  const [agreed, setAgreed] = useState<number>();
  const without = missing > 0 && agreed === missing;
  const [ownSettings, setOwnSettings] = useState(false);

  const followers = useFollowers(mirror, sourceId, lacking.data);
  const loaded = useCollections();
  const collections = (loaded.data ?? []).filter((it) => it.default_media_library_id === sourceId);
  // What was unticked: the rest comes along.
  const [left, setLeft] = useState<{ followers: number[]; collections: number[] }>({ followers: [], collections: [] });
  const tick = (what: keyof typeof left, it: number, on: boolean) =>
    setLeft((l) => ({ ...l, [what]: on ? l[what].filter((other) => other !== it) : [...l[what], it] }));

  const navigate = useNavigate();
  const cache = useQueryClient();
  const takeOver = useMutation({
    ...stopFollowingMediaLibraryMutation(),
    onSuccess: async (library) => {
      keepAnswer(cache, getMediaLibraryQueryKey({ path: { id } }), library);
      void cache.invalidateQueries({ queryKey: [{ _id: "getMediaLibrary", path: { id: sourceId } }] });
      void cache.invalidateQueries({ queryKey: [{ _id: "listCollections" }] });
      void cache.invalidateQueries({ queryKey: [{ _id: "listMediaLibraries" }] });
      await navigate({ to: "/media-libraries/$id", params: { id } });
    },
    // It may lack more by now, or something may have got in the way.
    onError: () => {
      void cache.invalidateQueries({ queryKey: [{ _id: "listMediaLibraryLacking" }] });
      void cache.invalidateQueries({ queryKey: [{ _id: "getMediaLibrary", path: { id } }] });
      void cache.invalidateQueries({ queryKey: [{ _id: "listMediaLibraries" }] });
    },
  });

  const notYet = !lacking.data
    ? lacking.isError
      ? "What it lacks isn't known"
      : "Looking at what it lacks"
    : !trash.data
      ? trash.isError
        ? "What is only in its trash isn't known"
        : "Looking at what is only in its trash"
    : !sourceAgent || loaded.isPending
      ? // Whether the source works isn't on the page yet, nor all that would come along.
        "Looking at what else changes"
      : works && !anyway
        ? `Tick “Take over anyway” first, since ${from} still works`
        : missing > 0 && !without
          ? "Tick first that you take over without what it lacks"
          : undefined;

  return (
    <>
      <ObjectHeader
        title={`Take over from ${from}`}
        summary={["No file is copied, moved or changed"]}
        actions={
          <>
            <Button
              variant="primary"
              icon={ArrowUpToLine}
              busy={takeOver.isPending}
              disabledReason={notYet}
              onClick={() =>
                takeOver.mutate({
                  path: { id },
                  body: {
                    lacking_holdings: missing,
                    keep_own_settings: ownSettings,
                    followers: followers.filter((it) => !it.why && !left.followers.includes(it.library.id)).map((it) => it.library.id),
                    collections: collections.map((it) => it.id).filter((it) => !left.collections.includes(it)),
                  },
                })
              }
            >
              {missing > 0 ? `Take over without ${count(missing, "Holding")}` : "Take over"}
            </Button>
            <Button icon="close" link={<Link to="/media-libraries/$id" params={{ id }} />}>
              Cancel
            </Button>
          </>
        }
      />
      <Text muted>
        {name} stops being a Mirror and becomes a Media library of its own, for Rips, Scans and everything else.
      </Text>

      {takeOver.isError && (
        <Notice tone="danger" title="Couldn't take over">
          {errorMessage(takeOver.error)}
        </Notice>
      )}
      {works && (
        <StillWorks mirror={mirror} from={from} agent={sourceAgent}>
          <CheckboxField
            checked={anyway}
            onCheckedChange={setAnyway}
            label="Take over anyway"
            description="Both stay in Discurator as separate Media libraries, and nothing keeps them in step."
          />
        </StillWorks>
      )}
      {trash.data ? (
        <OnlyInTrash mirror={mirror} from={from} works={works} source={sourceAgent} agent={agents.get(mirror.agent_id)} trash={trash.data} />
      ) : (
        trash.isError && (
          <ErrorAlert title={`Couldn't load what is only in ${name}'s trash`} onRetry={() => void trash.refetch()}>
            {errorMessage(trash.error)}
          </ErrorAlert>
        )
      )}
      {lacking.isPending || trash.isPending ? (
        <Card icon={FileX} title="What it lacks">
          <Skeleton width="2/3" />
          <Skeleton width="1/3" />
        </Card>
      ) : lacking.isError ? (
        <ErrorAlert title={`Couldn't load what ${name} lacks`} onRetry={() => void lacking.refetch()}>
          {errorMessage(lacking.error)}
        </ErrorAlert>
      ) : missing > 0 ? (
        <>
          <Lacks from={from} agent={sourceAgent} works={works} lacking={lacking.data}>
            <CheckboxField
              checked={without}
              onCheckedChange={(on) => setAgreed(on ? missing : undefined)}
              label={
                missing === 1 ? "Take over without this Holding's files" : `Take over without these ${formatNumber(missing)} Holdings' files`
              }
              description={
                <>
                  {lacksText(lacking.data.rows, from)}
                  {!works && sourceAgent && ` If ${sourceAgent.name} comes back, ${missing === 1 ? "it" : "they"} can still be copied from there.`}
                </>
              }
            />
          </Lacks>
          <LackingList lacking={lacking.data} />
        </>
      ) : (
        !works &&
        trash.data && (
          <NothingMissing
            mirror={mirror}
            from={from}
            agent={sourceAgent}
            source={source}
            lacking={lacking.data}
            trashed={trash.data.counts.removed > 0}
          />
        )
      )}

      <Card icon={GitCompare} title="What else changes">
        <Stack>
          <RadioGroup
            label="Naming patterns, tags and covers"
            value={ownSettings ? "own" : "source"}
            onValueChange={(value) => setOwnSettings(value === "own")}
            options={[
              {
                value: "source",
                label: `Take over ${from}'s`,
                description: "Its files were named and tagged by these, so everything still matches.",
              },
              {
                value: "own",
                label: "Keep its own",
                description: "They were never used. Paths and tags would show as out of date until you rename and fix them.",
              },
            ]}
          />
          {followers.map(({ library, agent, why }) => (
            <CheckboxField
              key={library.id}
              checked={!why && !left.followers.includes(library.id)}
              onCheckedChange={(on) => tick("followers", library.id, on)}
              label={`Move ${library.name} to it`}
              unavailable={why}
              description={`It becomes a Mirror of ${name} and copies only what differs.${
                agent && !agent.online
                  ? agent.id === sourceAgent?.id
                    ? ` It's on ${agent.name} too, so it waits until that's back.`
                    : ` ${agent.name} is offline, so it waits until that's back.`
                  : ""
              }`}
            />
          ))}
          {collections.map((collection) => (
            <CheckboxField
              key={collection.id}
              checked={!left.collections.includes(collection.id)}
              onCheckedChange={(on) => tick("collections", collection.id, on)}
              label={`Make it the default Media library of ${collection.name}`}
              description={`New Rips for that Collection go to ${from} now.`}
            />
          ))}
        </Stack>
      </Card>
      <Text size="small" muted>
        Copies, Rips and their Verdicts stay as they are. {from} stays in Discurator until you decide what happens to it.
      </Text>
    </>
  );
}

type Follower = { library: Mirror; agent: Agent | undefined; /** Why it can't move. */ why?: string };

/**
 * The source's other Mirrors, which can follow this one instead. One that has
 * files this one lacks can't: it would put them in its trash, and they may be
 * the only copy. The server refuses that; it's said here before.
 */
function useFollowers(mirror: Mirror, sourceId: number, lacking: Lacking | undefined): Follower[] {
  const agents = useAgents();
  const others = [...useMediaLibraries().values()]
    .filter(isMirror)
    .filter((other) => other.id !== mirror.id && other.follows.source_media_library_id === sourceId);
  const wanted = (lacking?.rows ?? []).filter((it) => it.kind === "missing" || it.kind === "incomplete");
  const theirs = useQueries({
    queries: others.map((other) => ({
      ...lackingOptions(other.id),
      enabled: wanted.length > 0 && other.follows.held_back !== "dry_run",
    })),
  });
  return others.map((library, i) => {
    const agent = agents.get(library.agent_id);
    if (library.follows.held_back === "dry_run") {
      return { library, agent, why: "What happens to the files in its folder isn't confirmed. Do that first, or leave it." };
    }
    const lacks = theirs[i].data;
    if (!lacks) return { library, agent };
    const kinds = new Map<number | null | undefined, LackingKind>(lacks.rows.map((it) => [it.source_holding_id, it.kind]));
    const has = wanted.filter((it) => {
      const kind = kinds.get(it.source_holding_id);
      return kind === undefined || kind === "outdated" || (kind === "incomplete" && it.kind === "missing");
    }).length;
    if (has === 0) return { library, agent };
    return {
      library,
      agent,
      why: `It has files of ${has === 1 ? "a Holding" : `${formatNumber(has)} Holdings`} that ${mirror.name} lacks, and would put them in its trash.${agent?.online ? " It could take over instead." : ""}`,
    };
  });
}

/** Its source is online, so it may not be lost at all. */
function StillWorks({ mirror, from, agent, children }: { mirror: Mirror; from: string; agent: Agent; children: ReactNode }) {
  const lost = mirror.follows.state === "paused" ? (mirror.follows.removals?.holdings ?? 0) : 0;
  const restore = (
    <TextLink link={<Link to="/media-libraries/$id/restore" params={{ id: mirror.id }} />}>restore</TextLink>
  );
  return (
    <Notice
      tone="warning"
      role="note"
      title={lost > 0 ? `${agent.name} is online, but ${from} lost ${count(lost, "Holding")} at once` : `${agent.name} is online, and ${from} still works`}
    >
      <Stack gap="related">
        <Text>
          {lost > 0
            ? "If its disk isn't mounted, mount it and scan again. Taking over is for when the disk is lost. "
            : `Taking over is for when ${from} is lost. `}
          To get files back into {from}, {restore} them instead. To stop mirroring, delete the Mirror in its{" "}
          <TextLink link={<Link to="/settings/media-libraries/$id" params={{ id: String(mirror.id) }} />}>settings</TextLink>.
        </Text>
        {children}
      </Stack>
    </Notice>
  );
}

function Lacks({
  from,
  agent,
  works,
  lacking,
  children,
}: {
  from: string;
  agent: Agent | undefined;
  works: boolean;
  lacking: Lacking;
  children: ReactNode;
}) {
  const behind = behindText(lacking);
  return (
    <Notice tone="warning" role="note" title={`It lacks some of what ${from} ${works ? "has" : "had"}`}>
      <Stack gap="related">
        <Text>
          {works || !agent
            ? `It's ${behind}. Let it catch up first, if you can.`
            : `It was ${behind}${agent.last_seen_at ? ` when ${agent.name} was last seen, ${seenAt(agent.last_seen_at)}` : ""}. If ${
                agent.name
              } can be started once more, let the Mirror catch up first.`}
        </Text>
        {children}
      </Stack>
    </Notice>
  );
}

/**
 * What was removed from the source and is in the Mirror's trash still. It can't
 * be restored once the Mirror has taken over, nor while the source is away.
 */
function OnlyInTrash({
  mirror,
  from,
  works,
  source,
  agent,
  trash,
}: {
  mirror: Mirror;
  from: string;
  works: boolean;
  source: Agent | undefined;
  agent: Agent | undefined;
  trash: RestorablePage;
}) {
  const { removed } = trash.counts;
  if (removed === 0) return null;
  const one = removed === 1;
  const it = one ? "it" : "them";
  const until = trash.restorable.flatMap((item) => item.kept_until ?? []).sort()[0];
  const tab = (words: string) => (
    <TextLink link={<Link to="/media-libraries/$id/restore" params={{ id: mirror.id }} />}>{words}</TextLink>
  );
  return (
    <Notice tone="warning" role="note" title={`${count(removed, "removed Holding")} ${one ? "is" : "are"} only in this Mirror's trash`}>
      <Stack gap="related">
        <Text>
          {until
            ? `${one ? "On" : "From"} ${shortDay(until, { long: true })}, Discurator deletes ${one ? "its" : "their"} files from there.`
            : `${one ? "It stays" : "They stay"} there until someone empties the trash.`}
        </Text>
        {works ? (
          <Text>
            To keep {it}, {tab("restore")} {it} to {from} first. That can't be done once {mirror.name} has taken over.
          </Text>
        ) : (
          <Text>
            Restoring {it} needs {source?.name ?? `${from}'s Agent`}, and can't be done once {mirror.name} has taken over. To keep {it}, take
            over, then move {one ? "its folder" : "their folders"} out of <Code>.discurator-trash</Code> in the library's folder on{" "}
            {agent?.name ?? "its Agent"}, and scan. Until then the {tab("Restore tab")} lists {it}.
          </Text>
        )}
      </Stack>
    </Notice>
  );
}

function NothingMissing({
  mirror,
  from,
  agent,
  source,
  lacking,
  trashed,
}: {
  mirror: Mirror;
  from: string;
  agent: Agent | undefined;
  source: MediaLibrary | undefined;
  lacking: Lacking;
  /** Something is only in its trash, which is said above. */
  trashed: boolean;
}) {
  const { kept, renamed } = lacking;
  const all = source?.holding_count ?? 0;
  // One whose restore was stopped can still be its source's, with its files in this one's trash.
  const has = mirror.holding_count - kept >= all;
  const seen = mirror.follows.state === "in_step" && agent?.last_seen_at;
  return (
    <Notice tone="success" role="note" title={trashed ? "Nothing else is missing" : "Nothing is missing"}>
      {seen && `It was in step when ${agent.name} was last seen, ${seenAt(seen)}. `}
      {has ? `It has all ${count(all, "Holding")}${kept > 0 || !seen ? ` ${from} had` : ""}.` : `It has every file ${from} had.`}
      {renamed > 0 && ` ${count(renamed, "Holding")} ${renamed === 1 ? "has" : "have"} files at older paths, which you can rename afterwards.`}
      {kept > 0 && ` The ${formatNumber(kept)} it kept when ${from} lost ${kept === 1 ? "it becomes an ordinary Holding" : "them become ordinary Holdings"} too.`}
    </Notice>
  );
}

/** The kinds as they are filtered by: a Rip still staged was never copied either. */
type View = "never" | "partly" | "older";
const viewOf: Record<LackingKind, View | undefined> = {
  missing: "never",
  staged_rip: "never",
  incomplete: "partly",
  outdated: "older",
  renamed: undefined,
  kept: undefined,
};
const viewLabels: Record<View, string> = { never: "Never copied", partly: "Partly copied", older: "Older here" };

/** "16 were never copied and 3 are older than Lossless's." */
function lacksText(rows: LackingHolding[], from: string): string {
  const of = (view: View) => rows.filter((it) => viewOf[it.kind] === view).length;
  const groups = [
    { n: of("never"), one: "was never copied", many: "were never copied" },
    { n: of("partly"), one: "is only partly here", many: "are only partly here" },
    { n: of("older"), one: `is older than ${from}'s`, many: `are older than ${from}'s` },
  ].filter(({ n }) => n > 0);
  const words =
    groups.length === 1
      ? [groups[0].n === 1 ? `It ${groups[0].one}` : `They ${groups[0].many}`]
      : groups.map(({ n, one, many }) => `${formatNumber(n)} ${n === 1 ? one : many}`);
  const staged = rows.filter((it) => it.kind === "staged_rip").length;
  return `${words.length > 1 ? `${words.slice(0, -1).join(", ")} and ${words.at(-1)}` : words[0]}.${
    staged > 0 ? ` ${count(staged, "Rip")} in ${from} ${staged === 1 ? "is" : "are"} still staged, so no Mirror has ${staged === 1 ? "it" : "them"}.` : ""
  }`;
}

type LackingSort = "title" | "what" | "size";
const sorts: SortOptions<LackingSort> = {
  options: [
    { sort: "title", order: "asc", label: "Title, A–Z" },
    { sort: "title", order: "desc", label: "Title, Z–A" },
    { sort: "what", order: "asc", label: "Never copied first" },
    { sort: "what", order: "desc", label: "Older first" },
    { sort: "size", order: "desc", label: "Largest first" },
    { sort: "size", order: "asc", label: "Smallest first" },
  ],
  initial: { sort: "what", order: "asc" },
};
const views: View[] = ["never", "partly", "older"];
const order: LackingKind[] = ["missing", "staged_rip", "incomplete", "outdated"];
const byTitle = (a: LackingHolding, b: LackingHolding) => a.title.display.value.localeCompare(b.title.display.value);
const compare: Record<LackingSort, (a: LackingHolding, b: LackingHolding) => number> = {
  title: byTitle,
  what: (a, b) => order.indexOf(a.kind) - order.indexOf(b.kind),
  size: (a, b) => a.bytes - b.bytes,
};

/** How many show before Show all. */
const FIRST = 5;

const columns: ListColumn<LackingHolding>[] = [
  {
    id: "title",
    header: "Title",
    phone: "title",
    cell: (it) => (
      <TitleCell
        detail={it.artist_credit?.display}
        // Without an Artist its Release was deleted, and has no page.
        {...(it.artist_credit && { link: <Link to="/releases/$id" params={{ id: it.release_id }} /> })}
      >
        {it.title.display.value}
      </TitleCell>
    ),
  },
  {
    id: "what",
    header: "What's missing",
    phone: "meta",
    cell: (it) => <TextCell>{lackingWords[it.kind]}</TextCell>,
  },
  {
    id: "files",
    header: "Files",
    width: "fit",
    phone: "status",
    cell: (it) => <TextCell>{filesText(it)}</TextCell>,
  },
];

function LackingList({ lacking }: { lacking: Lacking }) {
  const [view, setView] = useState<View | "all">("all");
  const [q, setQ] = useState("");
  const [sort, setSort] = useState<SortChoice<LackingSort>>(sorts.initial);
  const [open, setOpen] = useState(false);
  const [page, setPage] = useState(1);
  const [size, setSize] = useState<number>();
  const pageSize = useRowsPerPage(size);
  const { rows } = lacking;
  const counts = views
    .map((value) => ({ value, count: rows.filter((it) => viewOf[it.kind] === value).length }))
    .filter((it) => it.count > 0);
  const words = q.trim().toLowerCase();
  const found = rows
    .filter((it) => view === "all" || viewOf[it.kind] === view)
    .filter((it) =>
      [it.title.display.value, it.title.original, it.artist_credit?.display, it.folder].some((text) =>
        text?.toLowerCase().includes(words),
      ),
    )
    .sort((a, b) => (sort.order === "asc" ? 1 : -1) * compare[sort.sort](a, b) || byTitle(a, b));
  // The page may be gone once the list is shorter.
  const at = Math.min(page, Math.max(1, Math.ceil(found.length / pageSize)));
  const shown = open ? found.slice((at - 1) * pageSize, at * pageSize) : found.slice(0, FIRST);
  const kit = { sorts: kitSorts(sorts, { title: "title", what: "what", size: "files" }, false), value: sortId(sort) };
  const reset = () => {
    setView("all");
    setQ("");
  };
  return (
    <>
      <ListToolbar
        quickFilter={
          counts.length > 1 && (
            <QuickFilter
              label="What's missing"
              value={view}
              onValueChange={(value) => setView(value as View | "all")}
              choices={[
                { value: "all", label: "All", count: rows.length },
                ...counts.map((it) => ({ ...it, label: viewLabels[it.value] })),
              ]}
            />
          )
        }
        search={{ value: q, onValueChange: setQ, label: "Filter what's missing", placeholder: "Filter titles and folders…" }}
        onReset={reset}
        sort={{ sorts: kit.sorts, value: kit.value, onValueChange: (id) => setSort(sortOf<LackingSort>(id)) }}
      />
      <ListView<LackingHolding>
        label="What it lacks"
        columns={columns}
        rows={shown}
        getRowId={lackingId}
        getRowLabel={(it) => it.title.display.value}
        sorts={kit.sorts}
        sort={kit.value}
        onSortChange={(id) => setSort(sortOf<LackingSort>(id))}
        empty={<NoneMatch what="Holdings" onReset={reset} />}
      />
      {open && found.length > pageSize && (
        <Paging page={at} total={found.length} limit={pageSize} onPage={(to) => setPage(to ?? 1)} onPageSize={setSize} noun="Holdings" />
      )}
      <Row>
        <ShowAllButton total={found.length} limit={FIRST} open={open} onOpenChange={setOpen} />
      </Row>
    </>
  );
}
