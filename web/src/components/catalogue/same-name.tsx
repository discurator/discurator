// "Already in Discurator" while an Artist or a Release is entered by hand
// (#1017): those here with the same name, in any of its forms, each a link
// to it. A notice only: another Artist may well share a name, and another
// edition its title, so it never stops the User from adding theirs.

import { useQueries } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Notice, Stack, Text, TextLink } from "kumimono";
import type { ReactNode } from "react";

import type { TextWritable } from "@/client";
import { listArtistsOptions, listReleasesOptions } from "@/client/@tanstack/react-query.gen";
import { code, FactsLine } from "@/components/catalogue/facts";
import { yearOf } from "@/components/catalogue/names";
import { useDebounced } from "@/lib/debounced";
import { formatNumber } from "@/lib/format";
import { artistGoesBy, releaseGoesBy, searchFor, textForms } from "@/lib/same-name";

/** How many are shown. */
const shown = 5;
/** How many a search is asked for: it also finds names that are only alike. */
const limit = 50;
/** How long typing has stopped before they are looked for. */
const settledMs = 300;

/** The Artists here that go by `name`. */
export function SameArtists({ name }: { name: TextWritable }) {
  const forms = textForms(name);
  const settled = useDebounced(forms, settledMs);
  const lists = useQueries({
    queries: settled.map((form) => listArtistsOptions({ query: { q: searchFor(form), limit } })),
  });
  const found = lists.flatMap(
    ({ data }) => data?.artists.map((artist, i) => ({ id: artist.id, artist, counts: data.counts[i] })) ?? [],
  );
  const same = firstOfEach(found.filter(({ artist }) => artistGoesBy(artist, forms)));
  return (
    <SameNotice title={same.length === 1 ? "An Artist here has the same name" : "Artists here have the same name"}>
      {same.map(({ artist, counts }) => (
        <SameLine
          key={artist.id}
          link={
            <TextLink link={<Link to="/artists/$id" params={{ id: artist.id }} />}>{artist.name.display.value}</TextLink>
          }
          facts={[
            artist.name.display.tag && artist.name.original,
            artist.disambiguation,
            `${formatNumber(counts.releases)} ${counts.releases === 1 ? "Release" : "Releases"}`,
          ]}
        />
      ))}
    </SameNotice>
  );
}

/** The Releases here titled `title`, those that credit one of `artistIds` first. */
export function SameReleases({ title, artistIds }: { title: TextWritable; artistIds: number[] }) {
  const forms = textForms(title);
  const settled = useDebounced(forms, settledMs);
  const search = (credited: number[]) =>
    settled.map((form) =>
      listReleasesOptions({
        query: { q: searchFor(form), limit, ...(credited.length ? { artist_id: credited } : {}) },
      }),
    );
  // The credited Artists' are asked for apart, so that a common title's
  // many others can't push them off the page.
  const credited = useQueries({ queries: artistIds.length ? search(artistIds) : [] });
  const any = useQueries({ queries: search([]) });
  const found = [...credited, ...any].flatMap(({ data }) => data?.releases ?? []);
  const same = firstOfEach(found.filter((release) => releaseGoesBy(release, forms)));
  return (
    <SameNotice title={same.length === 1 ? "A Release here has the same title" : "Releases here have the same title"}>
      {same.map((release) => (
        <SameLine
          key={release.id}
          link={
            <TextLink link={<Link to="/releases/$id" params={{ id: release.id }} />}>
              {release.title.display.value}
            </TextLink>
          }
          facts={[
            release.title.display.tag && release.title.original,
            release.artist_credit.display,
            yearOf(release.date),
            release.country,
            release.label,
            code(release.catalogue_number),
          ]}
        />
      ))}
    </SameNotice>
  );
}

function firstOfEach<T extends { id: number }>(found: T[]): T[] {
  return [...new Map(found.map((one) => [one.id, one])).values()].slice(0, shown);
}

function SameNotice({ title, children }: { title: string; children: ReactNode[] }) {
  if (children.length === 0) return null;
  return (
    <Notice tone="info" title={title}>
      <Stack gap="title">{children}</Stack>
    </Notice>
  );
}

function SameLine({ link, facts }: { link: ReactNode; facts: ReactNode[] }) {
  return (
    <Text size="small">
      <FactsLine parts={[link, ...facts]} />
    </Text>
  );
}
