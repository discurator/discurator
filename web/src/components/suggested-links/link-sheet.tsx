// A Suggested link's Sheet (#700; design: "A Release opened", "An Artist
// opened", "Discogs didn't answer"): the candidates, the picked one beside
// the Release's or Artist's own values (differences marked, and which Tracks'
// lengths differ), an Artist's evidence, a candidate another one has (not
// pickable; Merge into for an Artist), a source that didn't answer (Search
// again), the Sheet's own search and "ID or link", graded the same way, and
// Link and Dismiss. Previous and Next move through the page.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Button,
  ComparedField,
  Comparison,
  EmptyLine,
  Field,
  Form,
  Notice,
  RadioCards,
  SectionHeading,
  Sheet,
  Stack,
  StatusCell,
  Text,
  TextField,
  TextLink,
  toast,
} from "kumimono";
import { CloudDownload, DiscAlbum, MicVocal, Search } from "lucide-react";
import { useState } from "react";

import type { SheetCandidates, SuggestedLink, SuggestedLinkCandidate, TrackAgreement } from "@/client";
import {
  getLinkSearchQueryKey,
  getReleaseOptions,
  gradeSuggestedLinkCandidateMutation,
  listSuggestedLinksQueryKey,
  searchSuggestedLinkSourceMutation,
  startLinkSearchMutation,
} from "@/client/@tanstack/react-query.gen";
import { code, FactsLine } from "@/components/catalogue/facts";
import { errorMessage } from "@/lib/format";

import type { useLinkActions } from "./actions";
import { StrengthMark } from "./marks";
import { at, candidateFacts, count, n, objectName, otherSource, sentence, sourceNames, sourceShort } from "./text";

type Actions = ReturnType<typeof useLinkActions>;

interface LinkSheetProps {
  actions: Actions;
  onClose: () => void;
  onPrev?: () => void;
  onNext?: () => void;
  /** "6 of 214 to review". */
  position?: string;
}

export function LinkSheet({ link, ...props }: LinkSheetProps & { link: SuggestedLink | undefined }) {
  // The one that closes stays as it was until it's gone.
  const [last, setLast] = useState(link);
  if (link && link !== last) setLast(link);
  const shown = link ?? last;
  return shown ? <Detail link={shown} open={!!link} {...props} /> : null;
}

function Detail({
  link,
  open,
  actions,
  onClose,
  onPrev,
  onNext,
  position,
}: LinkSheetProps & { link: SuggestedLink; open: boolean }) {
  const [asked, setAsked] = useState<SuggestedLinkCandidate[]>([]);
  const [picked, setPicked] = useState<string | undefined>(link.preselected ?? undefined);
  // Each starts anew, in the same Sheet, so moving to the next doesn't slide
  // another one in. One opened again starts anew too.
  const [about, setAbout] = useState({ id: link.id, open });
  if (about.id !== link.id || about.open !== open) {
    setAbout({ id: link.id, open });
    if (about.id !== link.id || open) {
      setAsked([]);
      setPicked(link.preselected ?? undefined);
    }
  }
  const all = [...asked, ...link.candidates.filter((c) => !asked.some((a) => a.external_id === c.external_id))];
  const chosen = all.find((c) => c.external_id === picked && !c.linked_to);
  const source = sourceNames[link.source];
  const { release, artist } = link;
  // An Artist's evidence shows for the first candidate until one is picked.
  const evident = link.kind === "artist" ? (all.find((c) => c.external_id === picked) ?? all[0]) : undefined;

  return (
    <Sheet
      open={open}
      onOpenChange={(next) => !next && onClose()}
      back="Suggested links"
      label={position ? `Suggested link · ${position}` : "Suggested link"}
      title={objectName(link)}
      detail={
        <FactsLine
          parts={[
            release ? "Release" : "Artist",
            release?.artist_credit.display,
            release?.date?.slice(0, 4),
            code(release?.catalogue_number),
            `linked to ${sourceShort[otherSource(link.source)]}`,
            `looking in ${sourceShort[link.source]}`,
          ]}
        />
      }
      actions={
        release ? (
          <Button icon={DiscAlbum} size="sm" link={<Link to="/releases/$id" params={{ id: release.id }} />}>
            Open Release
          </Button>
        ) : (
          artist && (
            <Button icon={MicVocal} size="sm" link={<Link to="/artists/$id" params={{ id: artist.id }} />}>
              Open Artist
            </Button>
          )
        )
      }
      onPrevious={onPrev}
      onNext={onNext}
      startAction={
        link.dismissed ? (
          <Button icon="undo" disabled={actions.busy} onClick={() => void actions.dismiss([link], false, onNext ?? onClose)}>
            Bring back
          </Button>
        ) : (
          <Button icon="close" disabled={actions.busy} onClick={() => void actions.dismiss([link], true, onNext ?? onClose)}>
            Dismiss: no match on {source}
          </Button>
        )
      }
      start="Linking pulls nothing"
      cancel={false}
      action={
        <Button
          icon="link"
          variant="primary"
          disabled={!chosen || actions.busy}
          onClick={() => chosen && actions.link(link, chosen.external_id, onNext ?? onClose)}
        >
          {chosen ? `Link to this ${source} ${link.kind}` : "Pick a candidate to link"}
        </Button>
      }
    >
      <Stack gap="groups">
        {link.lookup_failed && <Failed link={link} />}
        <Stack>
          <SectionHeading
            title={`On ${source}`}
            level={3}
            note={all.length > 0 ? `${count(all.length, "candidate", "candidates")}${link.preselected ? "" : " · nothing preselected"}` : undefined}
          />
          {all.length === 0 ? (
            <EmptyLine>Nothing found yet.</EmptyLine>
          ) : (
            <RadioCards
              label="Candidate to link"
              value={chosen?.external_id}
              onValueChange={setPicked}
              options={all.map((candidate) => ({
                value: candidate.external_id,
                label: candidate.title,
                badge: <StrengthMark strength={candidate.strength} />,
                description: [candidateLine(candidate), sentence(candidate.why)].filter(Boolean).join(". "),
                unavailable: candidate.linked_to && <Elsewhere link={link} candidate={candidate} />,
                action: <TextLink href={candidate.url}>{source}</TextLink>,
              }))}
            />
          )}
        </Stack>

        {chosen && release && <ReleaseBeside link={link} candidate={chosen} />}
        {chosen && artist && <ArtistBeside link={link} candidate={chosen} />}
        {evident?.artist?.evidence.length ? <Evidence candidate={evident} /> : null}

        <NoneOfThese
          key={link.id}
          link={link}
          onFound={(found) => {
            setAsked((had) => [
              ...found.candidates,
              ...had.filter((h) => !found.candidates.some((f) => f.external_id === h.external_id)),
            ]);
            if (found.candidates[0] && !found.candidates[0].linked_to) setPicked(found.candidates[0].external_id);
          }}
        />
      </Stack>
    </Sheet>
  );
}

/** "Link Ensemble · 2014 · Sweden · NRS-220 · CD · 2 Tracks". */
function candidateLine(candidate: SuggestedLinkCandidate): string {
  return [
    candidate.artist_credit,
    candidateFacts(candidate),
    candidate.track_count != null && count(candidate.track_count, "Track", "Tracks"),
  ]
    .filter(Boolean)
    .join(" · ");
}

/** Why a candidate that another Release or Artist is linked to can't be picked. */
function Elsewhere({ link, candidate }: { link: SuggestedLink; candidate: SuggestedLinkCandidate }) {
  const elsewhere = candidate.linked_to!;
  const line = candidateLine(candidate);
  if (link.kind === "release") {
    return (
      <>
        {line && `${line}. `}Already linked to the Release{" "}
        <TextLink link={<Link to="/releases/$id" params={{ id: elsewhere.id }} />}>{elsewhere.name}</TextLink>. One
        Release twice? Open it to compare.
      </>
    );
  }
  return (
    <>
      {line && `${line}. `}Another Artist here,{" "}
      <TextLink link={<Link to="/artists/$id" params={{ id: elsewhere.id }} />}>{elsewhere.name}</TextLink>, is linked
      to it already: most likely one Artist twice.
      {elsewhere.has_linked_source === false &&
        ` It has no ${sourceNames[otherSource(link.source)]} link, so merging this one into it keeps both.`}{" "}
      {link.artist && (
        <TextLink link={<Link to="/artists/$id" params={{ id: link.artist.id }} />}>
          Merge into {elsewhere.name}…
        </TextLink>
      )}
    </>
  );
}

function norm(value: string): string {
  return value.toLowerCase().replace(/[^\p{L}\p{N}]/gu, "");
}

/** A field whose two values are compared, letter for letter. */
function Compared({ field, own, theirs, mono }: { field: string; own: string; theirs: string; mono?: boolean }) {
  return <ComparedField label={field} yours={own} theirs={theirs} differs={norm(own) !== norm(theirs)} mono={mono} />;
}

function ReleaseBeside({ link, candidate }: { link: SuggestedLink; candidate: SuggestedLinkCandidate }) {
  const release = link.release!;
  const full = useQuery(getReleaseOptions({ path: { id: release.id } })).data;
  const formats = full ? [...new Set(full.media.map((m) => m.format).filter(Boolean))].join(", ").toUpperCase() : "";
  const counts = (media: number | null | undefined, tracks: number | null | undefined) =>
    media == null ? "" : `${count(media, "Medium", "Media")} · ${count(tracks ?? 0, "Track", "Tracks")}`;
  return (
    <Stack>
      <SectionHeading title="Beside this Release" level={3} />
      <Comparison
        label="Beside this Release"
        yours="This Release"
        theirs={`${candidate.title} · ${sourceNames[link.source]}`}
      >
        <Compared field="Title" own={release.title.display.value} theirs={candidate.title} />
        <Compared field="Artist credit" own={release.artist_credit.display} theirs={candidate.artist_credit} />
        <Compared field="Label" own={release.label ?? ""} theirs={candidate.label ?? ""} />
        <Compared mono field="Catalogue no." own={release.catalogue_number ?? ""} theirs={candidate.catalogue_number ?? ""} />
        <Compared mono field="Barcode" own={release.barcode ?? ""} theirs={candidate.barcode ?? ""} />
        <Compared field="Country" own={release.country ?? ""} theirs={candidate.country ?? ""} />
        <Compared field="Date" own={release.date ?? ""} theirs={candidate.date ?? ""} />
        <Compared field="Formats" own={formats} theirs={candidate.formats.join(", ").toUpperCase()} />
        <Compared
          field="Media and Tracks"
          own={counts(release.medium_count, release.track_count)}
          theirs={counts(candidate.medium_count, candidate.track_count)}
        />
        <ComparedField label="Track lengths" both={<TrackLengths comparison={candidate.track_comparison} />} />
      </Comparison>
    </Stack>
  );
}

/** How many Tracks agree within 5 s, and which differ or are on one side only. */
function TrackLengths({ comparison }: { comparison: TrackAgreement[][] | null | undefined }) {
  if (!comparison) {
    return <Text muted>Not compared: it wasn't fetched whole</Text>;
  }
  // "3", or "2-3" where there's more than one Medium.
  const tracks = comparison.flatMap((medium, m) =>
    medium.map((agreement, t) => ({ agreement, name: comparison.length > 1 ? `${m + 1}-${t + 1}` : `${t + 1}` })),
  );
  const which = (agreement: TrackAgreement) => tracks.filter((t) => t.agreement === agreement).map((t) => t.name);
  const [differ, missing] = [which("differs"), which("missing")];
  const named = (names: string[]) => `${names.length === 1 ? "Track" : "Tracks"} ${names.join(", ")}`;
  return (
    <>
      <Text numbers>
        {n(which("agrees").length)} of {n(tracks.length)} within 5 s
      </Text>
      {differ.length > 0 && (
        <Text numbers tone="warning">
          {named(differ)} more than 5 s apart
        </Text>
      )}
      {missing.length > 0 && (
        <Text numbers muted>
          {named(missing)} on one side only
        </Text>
      )}
    </>
  );
}

function ArtistBeside({ link, candidate }: { link: SuggestedLink; candidate: SuggestedLinkCandidate }) {
  const artist = link.artist!;
  const source = sourceNames[link.source];
  const a = candidate.artist;
  const variants = (artist.name.variants ?? []).map((v) => v.value).join(", ");
  return (
    <Stack>
      <SectionHeading title="Beside this Artist" level={3} />
      <Comparison label="Beside this Artist" yours="This Artist" theirs={`${candidate.title} · ${source}`}>
        <Compared field="Name" own={artist.name.display.value} theirs={candidate.title} />
        <ComparedField label="Variants" yours={variants} theirs={a?.aliases.join(", ")} />
        <ComparedField label="Where and when" theirs={a && (candidateFacts(candidate) || "No dates")} />
        {a?.releases != null && (
          <ComparedField
            label="Releases"
            theirs={`${n(a.releases)} on ${source}${
              a.releases_here != null
                ? `, ${n(a.releases_here)} of ${a.releases_browsed != null && a.releases_browsed < a.releases ? `the first ${n(a.releases_browsed)}` : "them"} here`
                : ""
            }`}
          />
        )}
      </Comparison>
    </Stack>
  );
}

function Evidence({ candidate }: { candidate: SuggestedLinkCandidate }) {
  const evidence = candidate.artist?.evidence ?? [];
  return (
    <Stack>
      <SectionHeading
        title="The evidence"
        level={3}
        description="Releases credited to it that are linked to both sources"
      />
      <Comparison label="The evidence" yours="MusicBrainz credits" theirs="Discogs credits" result="Result">
        {evidence.map((e) => (
          <ComparedField
            key={e.release_id}
            label={
              <TextLink plain link={<Link to="/releases/$id" params={{ id: e.release_id }} />}>
                {e.title}
              </TextLink>
            }
            yours={e.musicbrainz_name}
            theirs={e.discogs_name}
            result={
              <StatusCell tone={e.agrees ? "success" : "warning"}>{e.agrees ? "Agrees" : "Another artist"}</StatusCell>
            }
          />
        ))}
      </Comparison>
      <Text size="small" muted>
        Paired by their place in each Release's Artist credit. No requests: this comes from the Releases' Snapshots.
      </Text>
    </Stack>
  );
}

function Failed({ link }: { link: SuggestedLink }) {
  const queryClient = useQueryClient();
  const again = useMutation({
    ...startLinkSearchMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: getLinkSearchQueryKey() });
      toast.success("Searching it again", { description: "It runs on the server, as any Link search does." });
    },
    onError: (error) => toast.danger("Couldn't search it again", { description: errorMessage(error) }),
  });
  const ids = [link.release?.id ?? link.artist?.id ?? 0];
  return (
    <Notice
      tone="warning"
      title={`${sourceNames[link.source]} didn't answer for this one.`}
      actions={
        <Button
          icon="retry"
          disabled={again.isPending}
          onClick={() =>
            again.mutate({
              body: {
                [link.kind === "release" ? "releases" : "artists"]: { ids },
                source: link.source,
                search_again: true,
                include_dismissed: true,
              },
            })
          }
        >
          Search again
        </Button>
      }
    >
      {link.lookup_failed} · searched {at(link.searched_at)}, so nothing was found or ruled out yet.
    </Notice>
  );
}

function NoneOfThese({ link, onFound }: { link: SuggestedLink; onFound: (found: SheetCandidates) => void }) {
  const queryClient = useQueryClient();
  const source = sourceNames[link.source];
  const release = link.release;
  const [query, setQuery] = useState(
    release ? [release.artist_credit.display, release.title.display.value].join(" ") : (link.artist?.name.display.value ?? ""),
  );
  const [given, setGiven] = useState("");
  const kept = (found: SheetCandidates) => {
    onFound(found);
    void queryClient.invalidateQueries({ queryKey: listSuggestedLinksQueryKey().slice(0, 1) });
    if (found.candidates.length === 0) toast.info("Nothing found");
  };
  const search = useMutation({
    ...searchSuggestedLinkSourceMutation(),
    onSuccess: kept,
    onError: (error) => toast.danger(`Couldn't search ${source}`, { description: errorMessage(error) }),
  });
  const grade = useMutation({
    ...gradeSuggestedLinkCandidateMutation(),
    onSuccess: kept,
    onError: (error) => toast.danger(`Couldn't fetch it from ${source}`, { description: errorMessage(error) }),
  });
  const ask = () => {
    const text = query.trim();
    if (!text) return;
    // A code alone searches as one: digits as a barcode, else as text.
    const body = release && /^\d{8,14}$/.test(text.replace(/[\s-]/g, "")) ? { barcode: text, keep: true } : { text, keep: true };
    search.mutate({ path: { id: link.id }, body });
  };
  return (
    <Stack gap="parts">
      <SectionHeading title="None of these?" level={3} />
      <Form label={`Search ${source}`} onSubmit={ask}>
        <Field
          label={`Search ${source}`}
          hint={
            release
              ? "By barcode, or Artist and title; results show above as candidates, graded against this Release."
              : "An artist's name; results show above as candidates."
          }
          actions={
            <Button type="submit" icon={Search} busy={search.isPending}>
              Search
            </Button>
          }
        >
          <TextField value={query} onValueChange={setQuery} />
        </Field>
      </Form>
      <Form
        label={`${source} ID or link`}
        onSubmit={() => {
          if (given.trim()) grade.mutate({ path: { id: link.id }, body: { external_id: given.trim(), keep: true } });
        }}
      >
        <Field
          label={`${source} ID or link`}
          hint={`Fetched when you give it, then shown above beside the ${release ? "Release" : "Artist"} like a candidate.`}
          actions={
            <Button icon={CloudDownload} type="submit" busy={grade.isPending}>
              Fetch
            </Button>
          }
        >
          <TextField
            value={given}
            onValueChange={setGiven}
            placeholder={`https://${link.source === "musicbrainz" ? "musicbrainz.org" : "www.discogs.com"}/${link.kind}/…`}
          />
        </Field>
      </Form>
    </Stack>
  );
}
