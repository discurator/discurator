import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { CommandDialog, CommandGroup, CommandItem } from "kumimono";
import { DiscAlbum, MicVocal, Search } from "lucide-react";
import { useEffect, useState } from "react";

import type { Text } from "@/client";
import { listArtistsOptions, listReleasesOptions } from "@/client/@tanstack/react-query.gen";
import { yearOf } from "@/components/catalogue/names";
import { nav } from "@/components/shell/nav";
import { formatNumber } from "@/lib/format";

/** How many Releases and Artists the palette shows for a search. */
const SHOWN = 5;

/** The search, once it has stopped changing for a moment. */
function useSettled(value: string, ms = 200): string {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), ms);
    return () => clearTimeout(timer);
  }, [value, ms]);
  return settled;
}

/** A Text's Original, for the line under its displayed form when a Variant is shown. */
function original(text: Text): string | undefined {
  return text.display.tag ? text.original : undefined;
}

/**
 * Global search, from the header's search button or ⌘K (Ctrl+K elsewhere):
 * the pages by name, and the catalogue's Artists and Releases (Artists first:
 * a name finds every Release credited to it too), searched on the server as
 * their lists' filter boxes search them (#992), with a way on to the whole
 * list.
 */
export function SearchCommand({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const [search, setSearch] = useState("");
  const q = useSettled(search.trim());
  const searching = open && q.length >= 2;

  const releases = useQuery({
    ...listReleasesOptions({ query: { q, limit: SHOWN } }),
    enabled: searching,
    placeholderData: keepPreviousData,
  });
  const artists = useQuery({
    ...listArtistsOptions({ query: { q, limit: SHOWN } }),
    enabled: searching,
    placeholderData: keepPreviousData,
  });

  const typed = search.trim().toLowerCase();
  const pages = nav.filter(({ label }) => label.toLowerCase().includes(typed));
  const foundReleases = searching ? (releases.data?.releases ?? []) : [];
  const foundArtists = searching ? (artists.data?.artists ?? []) : [];
  const busy = searching && (releases.isFetching || artists.isFetching);
  const failed = searching && (releases.isError || artists.isError);

  return (
    <CommandDialog
      open={open}
      onOpenChange={onOpenChange}
      description="Search Releases and Artists, or go to a page"
      placeholder="Search everything"
      value={search}
      onValueChange={setSearch}
      busy={busy}
      error={failed ? "Couldn't search Releases and Artists." : undefined}
    >
      {pages.length > 0 && (
        <CommandGroup heading="Go to">
          {pages.map(({ to, label, icon }) => (
            <CommandItem key={to} icon={icon} link={<Link to={to} />}>
              {label}
            </CommandItem>
          ))}
        </CommandGroup>
      )}
      {foundArtists.length > 0 && (
        <CommandGroup heading="Artists">
          {foundArtists.map((artist) => (
            <CommandItem
              key={artist.id}
              icon={MicVocal}
              link={<Link to="/artists/$id" params={{ id: artist.id }} />}
              detail={original(artist.name)}
            >
              {artist.name.display.value}
            </CommandItem>
          ))}
          {(artists.data?.total ?? 0) > foundArtists.length && (
            <CommandItem icon={Search} link={<Link to="/artists" search={{ q }} />}>
              All {formatNumber(artists.data?.total ?? 0)} Artists matching “{q}”
            </CommandItem>
          )}
        </CommandGroup>
      )}
      {foundReleases.length > 0 && (
        <CommandGroup heading="Releases">
          {foundReleases.map((release) => (
            <CommandItem
              key={release.id}
              icon={DiscAlbum}
              link={<Link to="/releases/$id" params={{ id: release.id }} />}
              detail={[original(release.title), release.artist_credit.display, yearOf(release.date)]
                .filter(Boolean)
                .join(" · ")}
            >
              {release.title.display.value}
            </CommandItem>
          ))}
          {(releases.data?.total ?? 0) > foundReleases.length && (
            <CommandItem icon={Search} link={<Link to="/releases" search={{ q }} />}>
              All {formatNumber(releases.data?.total ?? 0)} Releases matching “{q}”
            </CommandItem>
          )}
        </CommandGroup>
      )}
    </CommandDialog>
  );
}
