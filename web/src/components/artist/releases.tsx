// An Artist's Releases, by date, each a link to its page (design: "Artist ·
// names, Links, MusicBrainz offers, Releases, Appears on"). Two sections:
// the Releases whose own credit names the Artist, and those it appears on,
// where only a Track credits it, each with the Tracks that do
// (`GET /api/releases?artist_id=…&artist_role=track`). Both follow the
// sidebar's Collection scope (`collection_id`).

import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Badge, Button, Card, ItemRow, ItemRows, Notice, Row, Skeleton, Stack, Text, TextLink } from "kumimono";
import { Disc3, DiscAlbum } from "lucide-react";

import type { Artist, ArtistRole, ReleaseSummary, SearchMatch } from "@/client";
import {
  listCopiesOptions,
  listReleasesInfiniteOptions,
  listReleasesOptions,
} from "@/client/@tanstack/react-query.gen";
import { coverImage } from "@/components/browse/list-parts";
import { yearOf } from "@/components/catalogue/names";
import { ErrorAlert } from "@/components/states";
import { useCollections } from "@/lib/catalogue";
import { errorMessage, formatNumber } from "@/lib/format";
import { useScope } from "@/lib/scope";

const pageSize = 50;

/** The listing query for an Artist's Releases in `role`, in the sidebar's scope. */
function useArtistQuery(artist: Artist, role: ArtistRole) {
  const { scope } = useScope();
  return {
    artist_id: [artist.id],
    ...(role === "track" ? { artist_role: role } : {}),
    ...(scope === "all" ? {} : { collection_id: [scope] }),
  };
}

/** "In All Collections", "In Alex's CDs". */
function useScopeText(): string {
  const { scope } = useScope();
  const collections = useCollections();
  if (scope === "all") return "In All Collections";
  return `In ${collections.byId.get(scope)?.name ?? "this Collection"}`;
}

/** "6 Releases · appears on 3 · 11 Copies in All Collections", for the page's header. */
export function ArtistCounts({ artist }: { artist: Artist }) {
  const own = useArtistQuery(artist, "release");
  const appears = useArtistQuery(artist, "track");
  const releases = useQuery(listReleasesOptions({ query: { ...own, limit: 1 } })).data?.total;
  const appearsOn = useQuery(listReleasesOptions({ query: { ...appears, limit: 1 } })).data?.total;
  const copies = useQuery(listCopiesOptions({ query: { ...own, limit: 1 } })).data?.total;
  const scope = useScopeText();
  if (releases == null || appearsOn == null || copies == null) return null;
  const plural = (n: number, one: string, many: string) => `${formatNumber(n)} ${n === 1 ? one : many}`;
  return (
    <Text size="small" muted>
      {[
        plural(releases, "Release", "Releases"),
        appearsOn > 0 && `appears on ${formatNumber(appearsOn)}`,
        `${plural(copies, "Copy", "Copies")} ${scope.charAt(0).toLowerCase()}${scope.slice(1)}`,
      ]
        .filter(Boolean)
        .join(" · ")}
    </Text>
  );
}

/**
 * Why an Artist nothing credits, such as one just made by hand (#1017),
 * isn't in the Artists list, and where it is.
 */
export function UncreditedNotice({ artist }: { artist: Artist }) {
  // In any Collection or none, whatever the sidebar's scope.
  const query = { artist_id: [artist.id], limit: 1 };
  const releases = useQuery(listReleasesOptions({ query })).data?.total;
  const appearsOn = useQuery(listReleasesOptions({ query: { ...query, artist_role: "track" } })).data?.total;
  if (releases !== 0 || appearsOn !== 0) return null;
  return (
    <Notice role="note">
      No Release credits {artist.name.display.value} yet, so it isn't in the Artists list. Until one does, find it under{" "}
      <TextLink link={<Link to="/artists" search={{ uncredited: true }} />}>Artists nothing credits</TextLink>.
    </Notice>
  );
}

export function ReleasesSection({ artist, role = "release" }: { artist: Artist; role?: ArtistRole }) {
  const query = useArtistQuery(artist, role);
  const scope = useScopeText();
  const releases = useInfiniteQuery({
    ...listReleasesInfiniteOptions({ query: { ...query, sort: "date", limit: pageSize } }),
    initialPageParam: 0,
    getNextPageParam: (last, pages) => {
      const loaded = pages.reduce((n, page) => n + page.releases.length, 0);
      return loaded < last.total && last.releases.length > 0 ? loaded : undefined;
    },
  });
  const total = releases.data?.pages[0]?.total;
  const rows = releases.data?.pages.flatMap((page) => page.releases) ?? [];
  const title = role === "track" ? "Appears on" : "Releases";
  const scoped = query.collection_id != null;
  return (
    <Card
      icon={DiscAlbum}
      title={title}
      badges={total !== undefined ? <Badge>{formatNumber(total)}</Badge> : undefined}
      description={role === "track" ? `On a Track, not the Release · ${scope.replace(/^In /, "")}` : scope}
      flush={rows.length > 0}
      footer={
        releases.hasNextPage && (
          <Row>
            <Button icon="chevronDown" size="sm" busy={releases.isFetchingNextPage} onClick={() => void releases.fetchNextPage()}>
              Show more
            </Button>
          </Row>
        )
      }
    >
      {releases.isPending ? (
        <>
          <Skeleton />
          <Skeleton width="2/3" />
        </>
      ) : releases.isError ? (
        <ErrorAlert
          title={`Couldn't load ${title === "Releases" ? "the Releases" : "Appears on"}`}
          onRetry={() => void releases.refetch()}
        >
          {errorMessage(releases.error)}
        </ErrorAlert>
      ) : rows.length === 0 ? (
        <Text muted>
          {role === "track"
            ? `No Track of another Release credits this Artist${scoped ? " in this Collection" : ""}.`
            : scoped
              ? "This Collection has no Copy of a Release credited to this Artist."
              : "No Release is credited to this Artist. Credit it from a Release's Artist credit."}
        </Text>
      ) : (
        <ItemRows label={title}>
          {rows.map((release) => (
            <ReleaseRow key={release.id} release={release} artist={artist} tracks={role === "track"} />
          ))}
        </ItemRows>
      )}
    </Card>
  );
}

function ReleaseRow({ release, artist, tracks }: { release: ReleaseSummary; artist: Artist; tracks: boolean }) {
  // The credit says more than the Artist's name only when it has others in it.
  const credit = release.artist_credit;
  const shared =
    tracks ||
    credit.entries.length > 1 ||
    credit.entries[0]?.artist.id !== artist.id ||
    !!credit.entries[0]?.credited_name;
  const { title } = release;
  const crediting = tracks ? (release.matched ?? []).filter((m) => m.track) : [];
  return (
    <ItemRow
      link={<Link to="/releases/$id" params={{ id: release.id }} />}
      picture={{ image: coverImage(release.front_image), placeholder: Disc3 }}
      title={title.display.value}
      description={
        [title.display.tag && title.original, shared && credit.display, yearOf(release.date), release.label]
          .filter(Boolean)
          .join(" · ") || undefined
      }
    >
      {crediting.length > 0 && (
        <Stack gap="title">
          {crediting.map((match) => (
            <CreditingTrack key={match.track!.id} match={match} artist={artist} media={release.medium_count} />
          ))}
        </Stack>
      )}
    </ItemRow>
  );
}

/** "Track 7 · Kazaguruma", "Disc 2 · Track 1 · …", and "as feat. Mina K." when credited so. */
function CreditingTrack({ match, artist, media }: { match: SearchMatch; artist: Artist; media: number }) {
  const track = match.track!;
  const entries = track.artist_credit?.entries ?? [];
  const index = entries.findIndex((e) => e.artist.id === artist.id);
  const entry = entries[index];
  const as = entry?.credited_name
    ? [index > 0 ? entries[index - 1].join_phrase.trim() : "", entry.credited_name.display.value]
        .filter(Boolean)
        .join(" ")
    : undefined;
  return (
    <Text size="small" muted>
      {[media > 1 && `Disc ${match.medium_position}`, `Track ${track.number}`, track.title.display.value, as && `as ${as}`]
        .filter(Boolean)
        .join(" · ")}
    </Text>
  );
}
