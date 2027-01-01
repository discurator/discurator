// An Artist's Pull (#876, #868, ADR 0020): the Release's Pull page for an
// Artist, Artists › <name> › Pull. Each of its details as it will be, with
// a Keep / MusicBrainz switch (Discogs has none of these, so it's offered
// only where it has a value: nowhere, today); nothing is picked to begin
// with, and a source without a different value can't be picked. A side
// column says what changes and has MusicBrainz's Snapshot and "Take all".
// One Change set: back on the Artist, a toast offers Undo.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import {
  AsideLayout,
  Button,
  Card,
  ChangedField,
  Changes,
  DetailPage,
  EmptyState,
  Form,
  FormFooter,
  Notice,
  Row,
  Select,
  Skeleton,
  Text,
  toast,
  useIsPhone,
  ValuePick,
  ValuePicks,
} from "kumimono";
import { CheckCheck, CloudDownload, Database, GitCompare, MicVocal } from "lucide-react";
import { useState } from "react";

import {
  type Artist,
  type ArtistField,
  type ArtistPullField,
  type ArtistValues,
  getHistory,
  type MetadataSource,
} from "@/client";
import {
  artistPullDiffOptions,
  artistPullDiffQueryKey,
  getArtistQueryKey,
  listArtistSnapshotsOptions,
  pullArtistMutation,
  undoChangeSetMutation,
} from "@/client/@tanstack/react-query.gen";
import { countryName } from "@/components/release/countries";
import { sourceNames } from "@/components/release/pull";
import { PageActions } from "@/components/shell/page-slots";
import { ErrorAlert } from "@/components/states";
import { artistTypeNames, dateNames } from "@/lib/artist-types";
import { day, errorMessage } from "@/lib/format";

type Choice = "keep" | MetadataSource;

const sources: MetadataSource[] = ["musicbrainz", "discogs"];

/** Fields set in mono: the dates. */
const monoFields = new Set<ArtistField>(["begin_date", "end_date"]);

function names(values: ArtistValues): Record<ArtistField, string> {
  const dates = dateNames(values.artist_type);
  return {
    sort_name: "Sort name",
    artist_type: "Type",
    area: "Area",
    country: "Country",
    begin_date: dates.begin,
    end_date: dates.end,
    disambiguation: "Disambiguation",
  };
}

/** A field's value, as a line, if it has one. */
function valueOf(field: ArtistField, values: ArtistValues | undefined): string | undefined {
  if (!values) return undefined;
  switch (field) {
    case "artist_type":
      return values.artist_type ? artistTypeNames[values.artist_type] : undefined;
    case "country":
      return countryName(values.country);
    default:
      return values[field] || undefined;
  }
}

function sideOf(field: ArtistPullField, source: MetadataSource) {
  return source === "musicbrainz" ? field.musicbrainz : field.discogs;
}

function pickable(field: ArtistPullField, source: MetadataSource): boolean {
  return sideOf(field, source)?.comparison === "differs";
}

function plural(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

export function ArtistPullPage({ artist }: { artist: Artist }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const phone = useIsPhone();
  const [snapshot, setSnapshot] = useState<number>();
  const diff = useQuery(
    artistPullDiffOptions({ path: { id: artist.id }, query: { musicbrainz_snapshot_id: snapshot } }),
  );
  const snapshots = useQuery(listArtistSnapshotsOptions({ path: { id: artist.id } }));
  const [picks, setPicks] = useState<Partial<Record<ArtistField, Choice>>>({});
  const data = diff.data;
  const fields = data?.fields ?? [];
  const picked = fields.filter((field) => (picks[field.field] ?? "keep") !== "keep");
  const n = picked.length;
  const shown = fields.filter((field) => sources.some((source) => pickable(field, source)));
  const same = fields.filter((field) => !sources.some((source) => pickable(field, source)));
  const labels = names(data?.current ?? {});
  // Linked to Discogs, but it couldn't be asked (#991): it has none of
  // these fields, so the comparison goes on with MusicBrainz.
  const discogsFailed = data?.failed?.find((failed) => failed.source === "discogs");

  const undo = useMutation({
    ...undoChangeSetMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: getArtistQueryKey({ path: { id: artist.id } }) });
      toast.success("Undone");
    },
    onError: (error) => toast.danger("Couldn't undo it", { description: errorMessage(error) }),
  });
  const pull = useMutation({
    ...pullArtistMutation(),
    onSuccess: async () => {
      void queryClient.invalidateQueries({ queryKey: getArtistQueryKey({ path: { id: artist.id } }) });
      void queryClient.invalidateQueries({ queryKey: artistPullDiffQueryKey({ path: { id: artist.id } }) });
      const history = await getHistory({ path: { object: "artist", id: artist.id }, query: { limit: 1 } });
      const changeSet = history.data?.change_sets[0]?.id;
      toast.success(`Pulled ${plural(n, "field", "fields")} into ${artist.name.display.value}`, {
        description: "From MusicBrainz",
        action:
          changeSet != null ? { label: "Undo", icon: "undo", onClick: () => undo.mutate({ path: { id: changeSet } }) } : undefined,
      });
      void navigate({ to: "/artists/$id", params: { id: artist.id } });
    },
  });
  const submit = () => {
    if (!data || n === 0) return;
    pull.mutate({
      path: { id: artist.id },
      body: {
        picks: Object.fromEntries(picked.map((field) => [field.field, picks[field.field] as MetadataSource])),
        musicbrainz_snapshot_id: data.musicbrainz?.snapshot.id ?? null,
        discogs_snapshot_id: data.discogs?.snapshot.id ?? null,
      },
    });
  };

  const name = artist.name.display.value;

  if (!artist.musicbrainz_id && artist.discogs_id == null) {
    return (
      <DetailPage>
        <EmptyState
          icon="unbind"
          title="Nothing to pull from yet"
          actions={
            <Button icon={MicVocal} variant="primary" link={<Link to="/artists/$id" params={{ id: artist.id }} />}>
              Open Artist
            </Button>
          }
        >
          No type, area or dates yet. Only MusicBrainz has them: link {name} to it on its Sources tab to pull them, or
          type them in.
        </EmptyState>
      </DetailPage>
    );
  }
  if (diff.isPending) {
    return (
      <DetailPage>
        <Card icon={MicVocal} title={`${name} after this Pull`}>
          {Array.from({ length: 6 }, (_, i) => (
            <Skeleton key={i} />
          ))}
        </Card>
      </DetailPage>
    );
  }
  if (diff.isError || !data) {
    return (
      <DetailPage>
        <ErrorAlert title={`Couldn't compare ${name} with its sources`} onRetry={() => void diff.refetch()}>
          {errorMessage(diff.error)}
        </ErrorAlert>
      </DetailPage>
    );
  }

  const upstream = shown.filter((field) => field.musicbrainz?.changed_upstream);
  const differ = shown.filter((field) => pickable(field, "musicbrainz"));
  const mbSnapshots = (snapshots.data?.snapshots ?? []).filter(
    (s) => s.source === "musicbrainz" && s.external_id === data.musicbrainz?.external_id,
  );
  const after = (field: ArtistField, choice: Choice) =>
    valueOf(
      field,
      choice === "keep" ? data.current : (choice === "discogs" ? data.discogs : data.musicbrainz)?.upstream,
    );
  const pullLabel = n ? `Pull ${plural(n, "field", "fields")}` : "Pull";

  return (
    <DetailPage>
      {!phone && (
        <PageActions>
          <Button icon="close" link={<Link to="/artists/$id" params={{ id: artist.id }} />}>Cancel</Button>
          <Button icon={CloudDownload} variant="primary" disabled={n === 0} busy={pull.isPending} onClick={submit}>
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
              footer="One change in the Artist's History, undone as one."
            >
              {n === 0 ? (
                <Text muted>Nothing yet. Every field keeps the Artist's value until you switch it.</Text>
              ) : (
                <Changes>
                  {picked.map(({ field }) => (
                    <ChangedField
                      key={field}
                      label={labels[field]}
                      from={valueOf(field, data.current)}
                      to={after(field, picks[field]!)}
                      mono={monoFields.has(field)}
                    />
                  ))}
                </Changes>
              )}
            </Card>
            <Card icon={Database} title="MusicBrainz">
              {!data.musicbrainz ? (
                <Text muted>Not linked.</Text>
              ) : (
                <>
                  {mbSnapshots.length > 0 && (
                    <Select
                      label="MusicBrainz's Snapshot"
                      hideLabel
                      options={mbSnapshots.map((s) => ({
                        value: String(s.id),
                        label: `Snapshot of ${day(s.fetched_at)}`,
                        detail: s.latest ? "newest" : undefined,
                      }))}
                      value={String(snapshot ?? data.musicbrainz.snapshot.id)}
                      onValueChange={(value) => value && setSnapshot(Number(value))}
                    />
                  )}
                  <Row>
                    <Button
                      icon={CheckCheck}
                      size="sm"
                      disabled={differ.length === 0}
                      onClick={() => setPicks(Object.fromEntries(differ.map((f) => [f.field, "musicbrainz"])))}
                    >
                      Take all {differ.length} that differ from MusicBrainz
                    </Button>
                  </Row>
                </>
              )}
            </Card>
            <Card icon={Database} title="Discogs">
              <Text muted>
                {data.discogs
                  ? "Linked, with no type, area, country, dates or disambiguation to offer."
                  : discogsFailed
                    ? `Linked, but it didn't answer: ${discogsFailed.reason}. It has none of these details anyway.`
                    : "Not linked. It has none of these details anyway."}
              </Text>
            </Card>
          </>
        }
      >
        {pull.error && (
          <Notice tone="danger" title="Nothing was pulled">
            {errorMessage(pull.error)}
          </Notice>
        )}
        {upstream.length > 0 && (
          <Notice tone="warning" icon={Database}>
            {upstream.map((field) => labels[field.field]).join(", ")} changed on MusicBrainz since{" "}
            {upstream.length === 1 ? "it was" : "they were"} last pulled.
          </Notice>
        )}
        <Card
          icon={MicVocal}
          title={`${name} after this Pull`}
          description={
            data.discogs || discogsFailed
              ? "Discogs has none of an Artist's details, so only MusicBrainz is offered."
              : "Each field as it will be. Switch where it comes from."
          }
          flush={shown.length > 0}
          footer={
            same.length > 0 && `${plural(same.length, "field", "fields")} with nothing to pull`
          }
        >
          {shown.length === 0 ? (
            <Text muted>{name} already says what MusicBrainz says, or MusicBrainz has nothing more.</Text>
          ) : (
            <ValuePicks label="Fields after this Pull">
              {shown.map((field) => (
                <FieldPick
                  key={field.field}
                  field={field}
                  label={labels[field.field]}
                  choice={picks[field.field] ?? "keep"}
                  after={(choice) => after(field.field, choice)}
                  onChoose={(choice) => setPicks((p) => ({ ...p, [field.field]: choice }))}
                />
              ))}
            </ValuePicks>
          )}
        </Card>
      </AsideLayout>
      {phone && (
        <Form label="Pull" dirty={n > 0} onSubmit={submit}>
          <FormFooter
            saveIcon="download"
            save={pullLabel}
            busy={pull.isPending}
            onCancel={() => void navigate({ to: "/artists/$id", params: { id: artist.id } })}
          />
        </Form>
      )}
    </DetailPage>
  );
}

function FieldPick({
  field,
  label,
  choice,
  after,
  onChoose,
}: {
  field: ArtistPullField;
  label: string;
  choice: Choice;
  /** The field's value as a choice makes it. */
  after: (choice: Choice) => string | undefined;
  onChoose: (choice: Choice) => void;
}) {
  const result = (picked: Choice) => {
    const value = after(picked);
    return (
      <Text mono={monoFields.has(field.field)} muted={!value}>
        {value ?? "None"}
      </Text>
    );
  };
  return (
    <ValuePick
      label={label}
      value={choice}
      onValueChange={(value) => onChoose(value as Choice)}
      options={[
        { value: "keep", label: "Keep", result: result("keep"), note: `Now ${after("keep") ?? "none"}` },
        ...sources
          .filter((source) => pickable(field, source))
          .map((source) => ({
            value: source,
            label: sourceNames[source],
            result: result(source),
            note: `${sourceNames[source]} says ${after(source) ?? "nothing"}${
              sideOf(field, source)?.changed_upstream ? " (changed upstream)" : ""
            }`,
          })),
      ]}
    />
  );
}
