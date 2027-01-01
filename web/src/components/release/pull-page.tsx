// Pull from both sources (#874, #862, ADR 0020): a page of its own,
// Releases › <title> › Pull, the 1.6 canvas's direction C. Each field as it
// will be, with a Keep / MusicBrainz / Discogs switch and Combine for lists;
// the other values under it. Nothing is picked to begin with, and a source
// with no value, or the Release's own, isn't offered, so a Pull never clears
// a field. A side column says what changes and has a card for each source:
// its Snapshot, Fetch again and "Take all that differ". The Pull is one
// Change set: back on the Release, a toast offers Undo. A source that didn't
// answer (#943) says so in its card, with Try again for it alone, and the
// page goes on with the other.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import {
  AsideLayout,
  Badge,
  Button,
  Card,
  ChangedField,
  Changes,
  ComparedField,
  Comparison,
  DetailPage,
  Disclosure,
  EmptyState,
  Form,
  FormFooter,
  Notice,
  RetryButton,
  Row,
  Select,
  Skeleton,
  Stack,
  SwitchField,
  Text,
  TextLink,
  toast,
  useIsPhone,
  ValuePick,
  ValuePicks,
} from "kumimono";
import { CheckCheck, CloudDownload, Database, DiscAlbum, GitCompare } from "lucide-react";
import { type ReactNode, useMemo, useState } from "react";

import {
  type CombinedPullDiff,
  type CombinedPullFailedSource,
  type CombinedPullField,
  type CombinedPullSource,
  getHistory,
  type MetadataSource,
  type PullCombination,
  type PullDiff,
  type PullOrigin,
  type Release,
  type PullTrack,
  type PullValues,
  type ReleaseField,
  type SnapshotInfo,
} from "@/client";
import {
  combinedPullDiffOptions,
  combinedPullDiffQueryKey,
  combinedPullMutation,
  getReleaseQueryKey,
  listSnapshotsOptions,
  listSnapshotsQueryKey,
  refreshSnapshotsMutation,
  undoChangeSetMutation,
} from "@/client/@tanstack/react-query.gen";
import {
  fieldNames,
  monoFields,
  sourceNames,
  sourceUrl,
  trackDifferences,
  trackLine,
  valueOf,
} from "@/components/release/pull";
import { PageActions } from "@/components/shell/page-slots";
import { day, errorMessage } from "@/lib/format";
import { ifMatch, isStale } from "@/lib/revision";

/** Where a field comes from: the Release's own (no pick), a source, or both combined. */
type Choice = "keep" | MetadataSource | "combine";

const sources: MetadataSource[] = ["musicbrainz", "discogs"];

/** Fields the page leaves out: the deprecated single fields Labels and Genres mirror. */
const mirrored = new Set<ReleaseField>(["label", "catalogue_number", "genre"]);

/** Fields too long for a line, which open in place. */
const long = new Set<ReleaseField>(["tracklist", "tracklist_variants", "isrcs"]);

const originNames: Record<PullOrigin, string> = { release: "the Release", ...sourceNames };

function sideOf(field: CombinedPullField, source: MetadataSource): CombinedPullSource | null | undefined {
  return source === "musicbrainz" ? field.musicbrainz : field.discogs;
}

function diffOf(data: CombinedPullDiff, source: MetadataSource): PullDiff | null | undefined {
  return source === "musicbrainz" ? data.musicbrainz : data.discogs;
}

/** Why `source` didn't answer, when it didn't (#943). */
function failedOf(data: CombinedPullDiff, source: MetadataSource): CombinedPullFailedSource | undefined {
  return (data.failed ?? []).find((failed) => failed.source === source);
}

/** The sources a field row shows: those that answered, and those that didn't. */
function shownSources(data: CombinedPullDiff): MetadataSource[] {
  return sources.filter((source) => diffOf(data, source) || failedOf(data, source));
}

/** Whether `source` can be picked for `field`: it has a value, and not the Release's own. */
function pickable(field: CombinedPullField, source: MetadataSource): boolean {
  return sideOf(field, source)?.comparison === "differs";
}

/** Whether Combine would add anything. */
function combines(field: CombinedPullField): boolean {
  return !!field.combinable && !!field.combined?.entries.some((entry) => entry.origin !== "release");
}

/** Whether nothing can be pulled into it: the same everywhere, or missing. */
function sameEverywhere(field: CombinedPullField): boolean {
  return !sources.some((source) => pickable(field, source)) && !combines(field);
}

function plural(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

/** A combined entry, as a line. */
function entryText(entry: PullCombination["entries"][number]): string {
  if (entry.label) return [entry.label.label, entry.label.catalogue_number].filter(Boolean).join(" ");
  if (entry.isrc) return `${entry.medium}-${entry.track} ${entry.isrc}`;
  return entry.genre ?? "";
}

/** The list that Combine makes: where each entry is from, and what was left out. */
function Combined({ combination }: { combination: PullCombination }) {
  const added = combination.entries.filter((entry) => entry.origin !== "release").length;
  return (
    <Stack gap="title">
      {combination.entries.map((entry, i) => (
        <Row key={i}>
          <Text>{entryText(entry)}</Text>
          {i === 0 && entry.label && <Badge size="sm">Main</Badge>}
          <Text size="small" muted>
            from {originNames[entry.origin]}
          </Text>
        </Row>
      ))}
      <Text size="small" muted>
        {[
          added > 0 && `${plural(added, "entry", "entries")} added.`,
          combination.left_out.length > 0 &&
            `${plural(combination.left_out.length, "duplicate", "duplicates")} left out.`,
          combination.entries[0]?.label &&
            "The first stays the Main label; reorder them on the Release afterwards.",
        ]
          .filter(Boolean)
          .join(" ")}
      </Text>
    </Stack>
  );
}

export function PullPage({ release }: { release: Release }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const phone = useIsPhone();
  const [snapshot, setSnapshot] = useState<Partial<Record<MetadataSource, number>>>({});
  const query = { musicbrainz_snapshot_id: snapshot.musicbrainz, discogs_snapshot_id: snapshot.discogs };
  const options = combinedPullDiffOptions({ path: { id: release.id }, query });
  const diff = useQuery(options);
  const snapshots = useQuery(listSnapshotsOptions({ path: { id: release.id } }));
  const [picks, setPicks] = useState<Partial<Record<ReleaseField, Choice>>>({});
  const [showSame, setShowSame] = useState(false);
  const [stale, setStale] = useState(false);

  const linked = { musicbrainz: !!release.musicbrainz_id, discogs: release.discogs_id != null };
  const data = diff.data;
  const fields = useMemo(() => (data?.fields ?? []).filter((field) => !mirrored.has(field.field)), [data]);
  const picked = fields.filter((field) => (picks[field.field] ?? "keep") !== "keep");
  const n = picked.length;

  const refresh = useMutation({
    ...refreshSnapshotsMutation(),
    onSuccess: async (_, variables) => {
      // The source fetched shows its newest; the other keeps the one chosen.
      setSnapshot((s) => ({ ...s, [variables.body.source]: undefined }));
      await queryClient.invalidateQueries({ queryKey: combinedPullDiffQueryKey({ path: { id: release.id } }) });
      void queryClient.invalidateQueries({ queryKey: listSnapshotsQueryKey({ path: { id: release.id } }) });
    },
  });
  const undo = useMutation({
    ...undoChangeSetMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: getReleaseQueryKey({ path: { id: release.id } }) });
      toast.success("Undone");
    },
    onError: (error) => toast.danger("Couldn't undo it", { description: errorMessage(error) }),
  });
  const pull = useMutation({
    ...combinedPullMutation(),
    onSuccess: async () => {
      void queryClient.invalidateQueries({ queryKey: getReleaseQueryKey({ path: { id: release.id } }) });
      void queryClient.invalidateQueries({ queryKey: combinedPullDiffQueryKey({ path: { id: release.id } }) });
      // The Pull's Change set, the Release's newest, for Undo.
      const history = await getHistory({ path: { object: "release", id: release.id }, query: { limit: 1 } });
      const changeSet = history.data?.change_sets[0]?.id;
      const from = sources.filter((source) => picked.some((field) => picks[field.field] === source));
      const combined = picked.filter((field) => picks[field.field] === "combine");
      const parts = [
        ...from.map(
          (source) =>
            `${picked
              .filter((field) => picks[field.field] === source)
              .map((field) => fieldNames[field.field])
              .join(", ")} from ${sourceNames[source]}`,
        ),
        combined.length ? `${combined.map((field) => fieldNames[field.field]).join(" and ")} combined` : "",
      ].filter(Boolean);
      toast.success(`Pulled ${plural(n, "field", "fields")} into ${release.title.display.value}`, {
        description: parts.join(" · "),
        action:
          changeSet != null ? { label: "Undo", icon: "undo", onClick: () => undo.mutate({ path: { id: changeSet } }) } : undefined,
      });
      void navigate({ to: "/releases/$id", params: { id: release.id } });
    },
    onError: (error) => {
      if (isStale(error)) setStale(true);
    },
  });

  const choose = (field: ReleaseField, choice: Choice) => setPicks((p) => ({ ...p, [field]: choice }));
  const takeAll = (source: MetadataSource) =>
    setPicks((p) => {
      const next = { ...p };
      for (const field of fields) if (pickable(field, source)) next[field.field] = source;
      return next;
    });
  const reload = async () => {
    setStale(false);
    pull.reset();
    const fresh = await diff.refetch();
    // A pick stays where its field can still be picked so.
    const now = fresh.data?.fields ?? [];
    setPicks((p) => {
      const next: Partial<Record<ReleaseField, Choice>> = {};
      for (const [field, choice] of Object.entries(p) as [ReleaseField, Choice][]) {
        const f = now.find((x) => x.field === field);
        if (!f) continue;
        if (choice === "combine" ? combines(f) : choice !== "keep" && pickable(f, choice)) next[field] = choice;
      }
      return next;
    });
  };
  const submit = () => {
    if (!data || n === 0) return;
    pull.mutate({
      path: { id: release.id },
      headers: ifMatch(data.revision),
      body: {
        picks: Object.fromEntries(picked.map((field) => [field.field, picks[field.field]!])) as Record<
          ReleaseField,
          "musicbrainz" | "discogs" | "combine"
        >,
        musicbrainz_snapshot_id: data.musicbrainz?.snapshot.id ?? null,
        discogs_snapshot_id: data.discogs?.snapshot.id ?? null,
      },
    });
  };

  const pullLabel = n ? `Pull ${plural(n, "field", "fields")}` : "Pull";
  const title = release.title.display.value;

  if (!linked.musicbrainz && !linked.discogs) {
    return (
      <DetailPage>
        <EmptyState
          icon="unbind"
          title="Nothing to pull from yet"
          actions={
            <>
              <Button
                icon="link"
                variant="primary"
                link={<Link to="/releases/$id" params={{ id: release.id }} search={{ tab: "sources" }} />}
              >
                Open Sources
              </Button>
              <Button icon="search" link={<Link to="/releases" />}>Find missing links…</Button>
            </>
          }
        >
          {title} isn't linked to MusicBrainz or Discogs. Link it on its Sources tab, or find links for many Releases at
          once from the list.
        </EmptyState>
      </DetailPage>
    );
  }
  if (diff.isPending) {
    return (
      <DetailPage>
        <Card icon={DiscAlbum} title={`${title} after this Pull`}>
          <Text muted>A source without a Snapshot yet is fetched first, which can take a moment.</Text>
          {Array.from({ length: 8 }, (_, i) => (
            <Skeleton key={i} />
          ))}
        </Card>
      </DetailPage>
    );
  }
  if (diff.isError || !data) {
    return (
      <DetailPage>
        <Notice
          tone="danger"
          title={`Couldn't compare ${title} with its sources`}
          actions={<RetryButton onClick={() => void diff.refetch()} />}
        >
          {errorMessage(diff.error)}
        </Notice>
      </DetailPage>
    );
  }

  const shown = fields.filter((field) => showSame || !sameEverywhere(field));
  const nSame = fields.filter(sameEverywhere).length;
  const upstream = fields.filter((field) =>
    sources.some((source) => sideOf(field, source)?.changed_upstream && pickable(field, source)),
  );

  if (nSame === fields.length && !(data.failed ?? []).length) {
    return (
      <DetailPage>
        {refresh.error && (
          <Notice tone="danger" title="Couldn't fetch it again">
            {errorMessage(refresh.error)}
          </Notice>
        )}
        <EmptyState
          icon={CheckCheck}
          title={`${title} already says what its sources say`}
          actions={
            <Button
              icon="retry"
              busy={refresh.isPending}
              onClick={() => {
                for (const source of sources) if (linked[source]) refresh.mutate({ path: { id: release.id }, body: { source } });
              }}
            >
              Fetch {linked.musicbrainz && linked.discogs ? "both" : "it"} again
            </Button>
          }
        >
          {sources
            .filter((source) => diffOf(data, source))
            .map((source) => `${sourceNames[source]}'s Snapshot is from ${day(diffOf(data, source)!.snapshot.fetched_at)}`)
            .join(", ")}
          . Fetch again to see if anything changed since.
        </EmptyState>
      </DetailPage>
    );
  }

  return (
    <DetailPage>
      {!phone && (
        <PageActions>
          <Button icon="close" link={<Link to="/releases/$id" params={{ id: release.id }} />}>Cancel</Button>
          <Button icon={CloudDownload} variant="primary" disabled={n === 0 || stale} busy={pull.isPending} onClick={submit}>
            {pullLabel}
          </Button>
        </PageActions>
      )}
      <AsideLayout
        aside={
          <>
            <Card
              icon={GitCompare}
              title="What changes"
              description={n > 0 ? plural(n, "field", "fields") : undefined}
              footer="One change in the Release's History, undone as one."
            >
              {n === 0 ? (
                <Text muted>Nothing yet. Every field keeps the Release's value until you switch it.</Text>
              ) : (
                <Changes>
                  {picked.map((field) => (
                    <ChangedField
                      key={field.field}
                      label={fieldNames[field.field]}
                      from={valueOf(field.field, data.current, false)}
                      to={afterText(data, field, picks[field.field]!)}
                      mono={monoFields.has(field.field)}
                    />
                  ))}
                </Changes>
              )}
            </Card>
            {sources.map((source) => (
              <SourceCard
                key={source}
                source={source}
                release={release}
                linked={linked[source]}
                diff={diffOf(data, source)}
                failed={failedOf(data, source)}
                retryError={
                  refresh.error && refresh.variables?.body.source === source ? errorMessage(refresh.error) : undefined
                }
                others={sources.filter((other) => other !== source && diffOf(data, other))}
                snapshots={(snapshots.data?.snapshots ?? []).filter((s) => s.source === source)}
                chosen={snapshot[source]}
                onSnapshot={(id) => setSnapshot((s) => ({ ...s, [source]: id }))}
                refreshing={refresh.isPending && refresh.variables?.body.source === source}
                onRefresh={() => refresh.mutate({ path: { id: release.id }, body: { source } })}
                differ={fields.filter((field) => pickable(field, source)).length}
                onTakeAll={() => takeAll(source)}
              />
            ))}
          </>
        }
      >
        {stale && (
          <Notice
            tone="warning"
            role="alert"
            title={`${title} was saved elsewhere while you were picking, so nothing was pulled`}
            actions={<Button icon="retry" onClick={() => void reload()}>Reload and compare</Button>}
          >
            Reload to compare again with what it says now. Your picks stay where the field didn't change.
          </Notice>
        )}
        {pull.error && !stale && (
          <Notice tone="danger" title="Nothing was pulled">
            {errorMessage(pull.error)}
          </Notice>
        )}
        {refresh.error && !failedOf(data, refresh.variables!.body.source) && (
          <Notice tone="danger" title="Couldn't fetch it again">
            {errorMessage(refresh.error)}
          </Notice>
        )}
        {upstream.length > 0 && (
          <Notice tone="warning" icon={Database}>
            {upstream.map((field) => fieldNames[field.field]).join(", ")} changed upstream since{" "}
            {upstream.length === 1 ? "it was" : "they were"} last pulled.
          </Notice>
        )}
        <Card
          icon={DiscAlbum}
          title={`${title} after this Pull`}
          description="Each field as it will be. Switch where it comes from; the other values are listed under it."
          flush={shown.length > 0}
          footer={
            nSame > 0 && (
              <SwitchField
                label={`Show the ${plural(nSame, "field", "fields")} that ${nSame === 1 ? "is" : "are"} the same`}
                checked={showSame}
                onCheckedChange={setShowSame}
              />
            )
          }
        >
          {shown.length === 0 ? (
            <Text muted>Every field is the same in the sources that answered.</Text>
          ) : (
            <ValuePicks label="Fields after this Pull">
              {shown.map((field) => (
                <FieldPick
                  key={field.field}
                  data={data}
                  field={field}
                  choice={picks[field.field] ?? "keep"}
                  onChoose={(choice) => choose(field.field, choice)}
                />
              ))}
            </ValuePicks>
          )}
        </Card>
      </AsideLayout>
      {phone && (
        <Form label="Pull" dirty={n > 0 && !stale} onSubmit={submit}>
          <FormFooter
            saveIcon="download"
            save={pullLabel}
            busy={pull.isPending}
            onCancel={() => void navigate({ to: "/releases/$id", params: { id: release.id } })}
          />
        </Form>
      )}
    </DetailPage>
  );
}

/** A field's value after the Pull, as `choice` makes it, as a line. */
function afterText(data: CombinedPullDiff, field: CombinedPullField, choice: Choice): string | undefined {
  if (choice === "combine") return field.combined?.entries.map(entryText).join("; ");
  if (choice === "keep") return valueOf(field.field, data.current, false);
  const side = diffOf(data, choice);
  return side ? valueOf(field.field, side.upstream, true, data.current) : undefined;
}

function FieldPick({
  data,
  field,
  choice,
  onChoose,
}: {
  data: CombinedPullDiff;
  field: CombinedPullField;
  choice: Choice;
  onChoose: (choice: Choice) => void;
}) {
  const name = fieldNames[field.field];
  const mono = monoFields.has(field.field);
  if (sameEverywhere(field)) {
    return <ValuePick label={name} mono={mono} same={valueOf(field.field, data.current, false)} />;
  }
  // What a source that can't be picked says, under whatever is picked.
  const others = shownSources(data)
    .filter((source) => !pickable(field, source))
    .map((source) => {
      const value = diffOf(data, source) && valueOf(field.field, diffOf(data, source)!.upstream, true, data.current);
      if (!diffOf(data, source)) return `${sourceNames[source]} didn't answer`;
      if (sideOf(field, source)?.comparison === "same") return `${sourceNames[source]} says the same`;
      return value ? `${sourceNames[source]} says ${value}` : `${sourceNames[source]} has none`;
    });
  const result = (picked: Choice) => {
    const value = afterText(data, field, picked);
    return (
      <Stack gap="title">
        {picked === "combine" && field.combined ? (
          <Combined combination={field.combined} />
        ) : (
          <Text mono={mono} muted={!value}>
            {value ?? "None"}
          </Text>
        )}
        {others.length > 0 && (
          <Text size="small" muted>
            {others.join(" · ")}
          </Text>
        )}
        {long.has(field.field) && (
          <Disclosure label={field.field === "tracklist" ? "The Tracks that differ" : "By Track"}>
            <LongField data={data} field={field.field} />
          </Disclosure>
        )}
      </Stack>
    );
  };
  const now = valueOf(field.field, data.current, false);
  return (
    <ValuePick
      label={name}
      value={choice}
      onValueChange={(value) => onChoose(value as Choice)}
      options={[
        { value: "keep", label: "Keep", result: result("keep"), note: now ? `Now ${now}` : "Now none" },
        ...sources
          .filter((source) => pickable(field, source))
          .map((source) => ({
            value: source,
            label: sourceNames[source],
            result: result(source),
            note: `${sourceNames[source]} says ${afterText(data, field, source) ?? "nothing"}${
              sideOf(field, source)?.changed_upstream ? " (changed upstream)" : ""
            }`,
          })),
        ...(combines(field) ? [{ value: "combine", label: "Combine", result: result("combine") }] : []),
      ]}
    />
  );
}

/** A tracklist's differences, or a field Track by Track, the Release's beside each source's. */
function LongField({ data, field }: { data: CombinedPullDiff; field: ReleaseField }) {
  return (
    <Stack gap="related">
      {sources
        .filter((source) => diffOf(data, source))
        .map((source) => {
          const rows =
            field === "tracklist"
              ? trackDifferences(data.current, diffOf(data, source)!.upstream).map((d) => ({
                  where: d.where,
                  yours: trackLine(d.current),
                  theirs: trackLine(d.upstream),
                  differs: true,
                }))
              : byTrack(field, data.current, diffOf(data, source)!.upstream);
          const name = sourceNames[source];
          return rows.length === 0 ? (
            <Text key={source} size="small" muted>
              {name} has the same Tracks.
            </Text>
          ) : (
            <Comparison key={source} label={`This Release and ${name}`} yours="This Release" theirs={name}>
              {rows.map((row) => (
                <ComparedField
                  key={row.where}
                  label={row.where}
                  yours={row.yours}
                  theirs={row.theirs}
                  differs={row.differs}
                  mono={field === "isrcs"}
                />
              ))}
            </Comparison>
          );
        })}
      {field === "tracklist" && (
        <Text size="small" muted>
          A tracklist is taken whole, titles and lengths.
        </Text>
      )}
    </Stack>
  );
}

/** Each Track's ISRCs or title Variants, the Release's and a source's. */
function byTrack(field: ReleaseField, current: PullValues, upstream: PullValues) {
  const value = (track: PullTrack | undefined): string =>
    !track
      ? ""
      : field === "isrcs"
        ? track.isrcs.join(", ")
        : track.title.variants.map((v) => `${v.tag} ${v.value}`).join(" · ");
  return upstream.tracklist.flatMap((medium, m) =>
    medium.tracks.map((track, t) => {
      const yours = value(current.tracklist[m]?.tracks[t]);
      const theirs = value(track);
      const where = upstream.tracklist.length > 1 ? `${m + 1}-${t + 1}` : String(t + 1);
      return { where: `${where} ${track.title.original}`, yours, theirs, differs: theirs !== "" && theirs !== yours };
    }),
  );
}

function SourceCard({
  source,
  release,
  linked,
  diff,
  failed,
  retryError,
  others,
  snapshots,
  chosen,
  onSnapshot,
  refreshing,
  onRefresh,
  differ,
  onTakeAll,
}: {
  source: MetadataSource;
  release: Release;
  linked: boolean;
  diff: PullDiff | null | undefined;
  failed: CombinedPullFailedSource | undefined;
  retryError: string | undefined;
  others: MetadataSource[];
  snapshots: SnapshotInfo[];
  chosen: number | undefined;
  onSnapshot: (id: number) => void;
  refreshing: boolean;
  onRefresh: () => void;
  differ: number;
  onTakeAll: () => void;
}) {
  const name = sourceNames[source];
  const own = snapshots.filter((s) => !diff || s.external_id === diff.external_id);
  const current = chosen ?? diff?.snapshot.id;
  const older = diff && !own.find((s) => s.id === current)?.latest;
  let body: ReactNode;
  if (!linked) {
    body = (
      <Text muted>
        Not linked.{" "}
        <TextLink link={<Link to="/releases/$id" params={{ id: release.id }} search={{ tab: "sources" }} />}>
          Link it on the Sources tab
        </TextLink>{" "}
        to pull from it too.
      </Text>
    );
  } else if (failed) {
    body = (
      <Notice
        tone="warning"
        title={`${name} didn't answer`}
        actions={
          <Button icon="retry" busy={refreshing} onClick={onRefresh}>
            Try {name} again
          </Button>
        }
      >
        {retryError ?? failed.reason}. There's no Snapshot of it yet, so nothing can come from {name}.{" "}
        {others.length > 0
          ? `Pull from ${others.map((other) => sourceNames[other]).join(" and ")} now, or try ${name} again.`
          : `Try ${name} again.`}
      </Notice>
    );
  } else {
    body = (
      <>
        {own.length > 0 && (
          <Select
            label={`${name}'s Snapshot`}
            hideLabel
            options={own.map((s) => ({
              value: String(s.id),
              label: `Snapshot of ${day(s.fetched_at)}`,
              detail: s.latest ? "newest" : undefined,
            }))}
            value={current != null ? String(current) : undefined}
            onValueChange={(value) => value && onSnapshot(Number(value))}
          />
        )}
        {older && (
          <Text size="small" tone="warning">
            An older Snapshot: every {name} value is what it said on {day(diff!.snapshot.fetched_at)}.
          </Text>
        )}
        <Row>
          <Button icon={CheckCheck} size="sm" disabled={differ === 0} onClick={onTakeAll}>
            Take all {differ} that differ from {name}
          </Button>
          <Button size="sm" icon="retry" busy={refreshing} onClick={onRefresh}>
            Fetch again
          </Button>
        </Row>
      </>
    );
  }
  return (
    <Card
      icon={Database}
      title={name}
      actions={diff && <TextLink href={sourceUrl(source, diff.external_id)}>Open</TextLink>}
    >
      {body}
    </Card>
  );
}
