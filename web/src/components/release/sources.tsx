// The Sources tab: which MusicBrainz and Discogs releases this Release is
// (editable, as an ID or a pasted link), and the snapshots kept of each,
// with Pull and Fetch again. A snapshot can be deleted, after asking (#725).

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Card,
  ClashField,
  Code,
  Confirm,
  DetailColumns,
  EditCard,
  EmptyValue,
  Fact,
  Facts,
  Field,
  ItemRow,
  ItemRows,
  Notice,
  RetryButton,
  Skeleton,
  Stack,
  Text,
  TextField,
  TextLink,
  toast,
} from "kumimono";
import { CloudDownload, Database, Link2 } from "lucide-react";
import { useState } from "react";

import type { MetadataSource, Release, SnapshotInfo } from "@/client";
import {
  deleteSnapshotMutation,
  listSnapshotsOptions,
  listSnapshotsQueryKey,
  pullDiffQueryKey,
  refreshSnapshotsMutation,
} from "@/client/@tanstack/react-query.gen";
import { CardForm, type ConflictField, useCardEdit } from "@/components/release/editing";
import { sourceNames, sourceUrl } from "@/components/release/pull";
import { day, errorMessage } from "@/lib/format";
import { keepAnswer } from "@/live/stale";

const uuid = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/i;

/** A MusicBrainz release ID from an ID or a link to it; `null` for blank. */
export function parseMusicBrainzId(value: string): string | null | undefined {
  const trimmed = value.trim();
  if (!trimmed) return null;
  if (/^https?:/i.test(trimmed) && !/musicbrainz\.org\/release\//i.test(trimmed)) return undefined;
  return uuid.exec(trimmed)?.[0].toLowerCase() ?? undefined;
}

/** A Discogs release number from the number or a link to it. */
export function parseDiscogsId(value: string): number | null | undefined {
  const trimmed = value.trim();
  if (!trimmed) return null;
  const match = /^\d+$/.test(trimmed) ? [trimmed, trimmed] : /discogs\.com\/(?:[^/]+\/)?release\/(\d+)/i.exec(trimmed);
  const n = match ? Number(match[1]) : NaN;
  return Number.isSafeInteger(n) && n > 0 ? n : undefined;
}

export function SourcesTab({ release, onPull }: { release: Release; onPull: () => void }) {
  return (
    <DetailColumns
      start={<LinksSection release={release} />}
      end={<Snapshots release={release} onPull={onPull} />}
    />
  );
}

function LinksSection({ release }: { release: Release }) {
  const links = { musicbrainz: release.musicbrainz_id, discogs: release.discogs_id } as const;
  return (
    <EditCard icon={Link2} title="Links" editor={(close) => <LinksEditor release={release} done={close} />}>
      <Facts>
        {(["discogs", "musicbrainz"] as const).map((source) => {
          const id = links[source];
          return (
            <Fact key={source} label={sourceNames[source]} mono={id != null}>
              {id != null ? (
                <TextLink href={sourceUrl(source, String(id))}>{String(id)}</TextLink>
              ) : (
                <EmptyValue>Not linked</EmptyValue>
              )}
            </Fact>
          );
        })}
      </Facts>
      <Text size="small" muted>
        A linked Release can pull its fields and images from the source.
      </Text>
    </EditCard>
  );
}

type LinksDraft = { mb: string; discogs: string };

const linksDraft = (release: Release): LinksDraft => ({
  mb: release.musicbrainz_id ?? "",
  discogs: release.discogs_id != null ? String(release.discogs_id) : "",
});

const linksFields: ConflictField<LinksDraft>[] = (
  [
    ["discogs", "Discogs release"],
    ["mb", "MusicBrainz release"],
  ] as const
).map(([key, label]) => ({
  key,
  label,
  mono: true,
  get: (d) => d[key],
  put: (d, from) => ({ ...d, [key]: from[key] }),
  show: (d) => d[key],
}));

function LinksEditor({ release, done }: { release: Release; done: () => void }) {
  const edit = useCardEdit(release, linksDraft, () => linksFields);
  const { draft, setDraft, start } = edit;
  const musicbrainz_id = parseMusicBrainzId(draft.mb);
  const discogs_id = parseDiscogsId(draft.discogs);
  return (
    <CardForm
      title="Links"
      edit={edit}
      dirty={draft.mb !== start.mb || draft.discogs !== start.discogs}
      // A release linked to another Release is a 409.
      onSave={() => edit.save((input) => ({ ...input, musicbrainz_id, discogs_id }), "Links saved", done)}
    >
      <ClashField label="Discogs release" clash={edit.clash("discogs")}>
        <Field
          label="Discogs release"
          hint="Its number, or paste its link from discogs.com."
          error={discogs_id === undefined ? "That isn't a Discogs release number or a link to a release." : undefined}
        >
          <TextField mono value={draft.discogs} onValueChange={(discogs) => setDraft((d) => ({ ...d, discogs }))} />
        </Field>
      </ClashField>
      <ClashField label="MusicBrainz release" clash={edit.clash("mb")}>
        <Field
          label="MusicBrainz release"
          hint="Its ID, or paste its link from musicbrainz.org."
          error={
            musicbrainz_id === undefined ? "That isn't a MusicBrainz release ID or a link to a release." : undefined
          }
        >
          <TextField mono value={draft.mb} onValueChange={(mb) => setDraft((d) => ({ ...d, mb }))} />
        </Field>
      </ClashField>
    </CardForm>
  );
}

/** A card of snapshots for each linked source. */
function Snapshots({ release, onPull }: { release: Release; onPull: () => void }) {
  const snapshots = useQuery(listSnapshotsOptions({ path: { id: release.id } }));
  const linked: MetadataSource[] = [
    ...(release.discogs_id != null ? (["discogs"] as const) : []),
    ...(release.musicbrainz_id ? (["musicbrainz"] as const) : []),
  ];
  if (linked.length === 0) {
    return (
      <Card icon={Database} title="Snapshots">
        <Text muted>Link this Release to Discogs or MusicBrainz to pull from them.</Text>
      </Card>
    );
  }
  return (
    <Stack>
      {snapshots.isError && (
        <Notice
          tone="danger"
          title="Couldn't load the Snapshots"
          actions={<RetryButton onClick={() => void snapshots.refetch()} />}
        >
          {errorMessage(snapshots.error)}
        </Notice>
      )}
      {linked.map((source) => (
        <SourceSnapshots
          key={source}
          release={release}
          source={source}
          snapshots={snapshots.data?.snapshots.filter((s) => s.source === source)}
          failed={snapshots.isError}
          onPull={onPull}
        />
      ))}
    </Stack>
  );
}

function SourceSnapshots({
  release,
  source,
  snapshots,
  failed,
  onPull,
}: {
  release: Release;
  source: MetadataSource;
  snapshots: SnapshotInfo[] | undefined;
  /** They couldn't be loaded, which is said once, above the cards. */
  failed: boolean;
  onPull: () => void;
}) {
  const queryClient = useQueryClient();
  const [deleting, setDeleting] = useState<SnapshotInfo>();
  const name = sourceNames[source];
  const refresh = useMutation({
    ...refreshSnapshotsMutation(),
    onSuccess: (list) => {
      keepAnswer(queryClient, listSnapshotsQueryKey({ path: { id: release.id } }), list);
      void queryClient.invalidateQueries({ queryKey: pullDiffQueryKey({ path: { id: release.id, source } }) });
      toast.success(`Fetched from ${name}`);
    },
  });
  const listed = snapshots ?? [];
  return (
    <Card
      icon={Database}
      title={name}
      description="Snapshots"
      flush={listed.length > 0 && !refresh.error}
      actions={
        <>
          <Button
            size="sm"
            icon="retry"
            busy={refresh.isPending}
            onClick={() => refresh.mutate({ path: { id: release.id }, body: { source } })}
          >
            Fetch again
          </Button>
          <Button size="sm" icon={CloudDownload} onClick={onPull}>
            Pull…
          </Button>
        </>
      }
    >
      {refresh.error && (
        <Notice tone="danger" title={`Couldn't fetch from ${name}`}>
          {errorMessage(refresh.error)}
        </Notice>
      )}
      {listed.length > 0 ? (
        <ItemRows label={`${name} Snapshots`}>
          {ownFirst(listed, release).map((s) => (
            <SnapshotRow key={s.id} release={release} snapshot={s} onDelete={() => setDeleting(s)} />
          ))}
        </ItemRows>
      ) : snapshots ? (
        <Text muted>Nothing fetched yet. Pulling fetches it first.</Text>
      ) : failed ? (
        <Text muted>They couldn't be loaded.</Text>
      ) : (
        <Skeleton />
      )}
      {deleting && (
        <DeleteSnapshot release={release} source={source} snapshot={deleting} done={() => setDeleting(undefined)} />
      )}
    </Card>
  );
}

function SnapshotRow({
  release,
  snapshot: s,
  onDelete,
}: {
  release: Release;
  snapshot: SnapshotInfo;
  onDelete: () => void;
}) {
  const related = isRelated(s, release)
    ? s.source === "discogs"
      ? "its master, for the Original date"
      : "a pseudo-release, for its Variants"
    : undefined;
  return (
    <ItemRow
      title={`Fetched ${day(s.fetched_at)}`}
      badges={s.latest ? <Badge>Newest</Badge> : undefined}
      description={
        [s.checked_at !== s.fetched_at && `unchanged on ${day(s.checked_at)}`, related]
          .filter(Boolean)
          .join(" · ") || undefined
      }
      onRemove={onDelete}
      removeLabel="Delete…"
    >
      <Code>{s.external_id}</Code>
    </ItemRow>
  );
}

/**
 * Asks before deleting a snapshot. The server refuses one the Release's
 * fields were last pulled from, naming them; that shows here.
 */
function DeleteSnapshot({
  release,
  source,
  snapshot: s,
  done,
}: {
  release: Release;
  source: MetadataSource;
  snapshot: SnapshotInfo;
  done: () => void;
}) {
  const queryClient = useQueryClient();
  const name = sourceNames[source];
  const remove = useMutation({
    ...deleteSnapshotMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: listSnapshotsQueryKey({ path: { id: release.id } }) });
      void queryClient.invalidateQueries({ queryKey: pullDiffQueryKey({ path: { id: release.id, source } }) });
      toast.success("Deleted the Snapshot");
      done();
    },
  });
  return (
    <Confirm
      open
      onOpenChange={(open) => !open && done()}
      danger
      title="Delete this Snapshot?"
      description={
        <>
          What {name} said on {day(s.fetched_at)}
          {isRelated(s, release) ? (s.source === "discogs" ? " about its master" : " about a pseudo-release") : ""}. The
          Release itself doesn't change. This can't be undone.
          {s.latest &&
            " It's the newest: the one before it becomes the newest, or with none left, the next pull fetches it again."}
        </>
      }
      notice={
        remove.error ? (
          <Notice tone="danger" title="Couldn't delete it">
            {errorMessage(remove.error)}
          </Notice>
        ) : undefined
      }
      action="Delete Snapshot"
      cancel="Cancel"
      busy={remove.isPending}
      onConfirm={() => remove.mutate({ path: { id: release.id, snapshot_id: s.id } })}
    />
  );
}

/** A related snapshot: a MusicBrainz pseudo-release's, kept for the Variants it gives, or a Discogs master's, for the Original date (#860). */
function isRelated(snapshot: SnapshotInfo, release: Release): boolean {
  const own = snapshot.source === "musicbrainz" ? release.musicbrainz_id : String(release.discogs_id);
  return snapshot.external_id !== own;
}

/** The release's own snapshots first, newest first within each. */
function ownFirst(snapshots: SnapshotInfo[], release: Release): SnapshotInfo[] {
  return [...snapshots].sort((x, y) => Number(isRelated(x, release)) - Number(isRelated(y, release)));
}
