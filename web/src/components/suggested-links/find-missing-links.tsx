// "Find missing links…" (#700; design: "Find missing links · the dialog"),
// from the Releases and Artists lists' picks bar: what a Link search would
// take and skip (`POST /api/link-search/preview`, asked again as the
// choices change), where to look, and Search. Discogs without the User's
// own account, and a second search while one runs, are refused here, not
// after. Starting links nothing.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Button,
  CheckboxField,
  Dialog,
  Form,
  Notice,
  RadioGroup,
  Skeleton,
  Stack,
  Stat,
  Stats,
  Strong,
  Text,
  TextLink,
  toast,
} from "kumimono";
import { useEffect, useId, useState } from "react";

import type { LinkSearchInput, LinkSearchPreview, LinkSearchPreviewPart, LinkSearchSource } from "@/client";
import {
  getLinkSearchQueryKey,
  previewLinkSearchMutation,
  startLinkSearchMutation,
} from "@/client/@tanstack/react-query.gen";
import { errorMessage } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";

import { runningLine, useLinkSearch } from "./link-search";
import { duration, n } from "./text";

export type Kind = "release" | "artist" | "both";

const words = {
  release: { one: "Release", many: "Releases" },
  artist: { one: "Artist", many: "Artists" },
  both: { one: "Release or Artist", many: "Releases and Artists" },
} as const;

/** Both kinds' parts as one. */
function sum(a: LinkSearchPreviewPart, b: LinkSearchPreviewPart): LinkSearchPreviewPart {
  const skipped = Object.fromEntries(
    Object.keys(a.skipped).map((key) => [
      key,
      a.skipped[key as keyof typeof a.skipped] + b.skipped[key as keyof typeof b.skipped],
    ]),
  ) as LinkSearchPreviewPart["skipped"];
  return {
    to_search: a.to_search + b.to_search,
    in_musicbrainz: a.in_musicbrainz + b.in_musicbrainz,
    in_discogs: a.in_discogs + b.in_discogs,
    skipped,
  };
}

/**
 * The dialog for `count` picked Releases or Artists (`kind`), which
 * `selection` names as the search takes them (ids, or the list's filters).
 */
export function FindMissingLinksDialog({
  open,
  onOpenChange,
  kind,
  count,
  selection,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  kind: Kind;
  count: number;
  selection: Pick<LinkSearchInput, "releases" | "artists">;
}) {
  const form = useId();
  const [source, setSource] = useState<LinkSearchSource>("either");
  const [again, setAgain] = useState(false);
  const [dismissed, setDismissed] = useState(false);
  const [preview, setPreview] = useState<LinkSearchPreview>();
  const ask = useMutation(previewLinkSearchMutation());
  const queryClient = useQueryClient();
  const running = useLinkSearch().data?.search;
  const { startedBy } = useUserNames();
  const body: LinkSearchInput = { ...selection, source, search_again: again, include_dismissed: dismissed };
  const key = JSON.stringify(body);
  useEffect(() => {
    if (!open) return;
    ask.mutate({ body: JSON.parse(key) as LinkSearchInput }, { onSuccess: setPreview });
    // `ask` is stable enough: a new preview only for new choices.
  }, [open, key]);
  const start = useMutation({
    ...startLinkSearchMutation(),
    onSuccess: (search) => {
      void queryClient.invalidateQueries({ queryKey: getLinkSearchQueryKey() });
      onOpenChange(false);
      toast.success("Link search started", {
        description: `${n(search.total)} to search. It runs on the server; what it finds waits in Suggested links.`,
      });
    },
    onError: (error) => toast.danger("Couldn't start the Link search", { description: errorMessage(error) }),
  });
  // The counts beside the two boxes are what they'd add: kept from a
  // preview with the box off, since with it on nothing is skipped for it.
  const [waiting, setWaiting] = useState(0);
  const [dismissedCount, setDismissedCount] = useState(0);
  const w = words[kind];
  const part: LinkSearchPreviewPart | undefined = preview
    ? kind === "both"
      ? sum(preview.releases, preview.artists)
      : preview[kind === "release" ? "releases" : "artists"]
    : undefined;
  const isRunning = preview?.running || running?.state === "running";
  const noDiscogs = preview ? !preview.discogs_account : false;
  const toSearch = part?.to_search ?? 0;
  if (part && !again && part.skipped.pending !== waiting) setWaiting(part.skipped.pending);
  if (part && !dismissed && part.skipped.dismissed !== dismissedCount) setDismissedCount(part.skipped.dismissed);
  const off = !preview || isRunning || toSearch === 0 || start.isPending;

  const searchWords = `Search ${n(toSearch)} ${toSearch === 1 ? w.one : w.many}`;
  const time = preview ? duration(preview.estimated_seconds) : "";

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={kind === "both" ? "Find missing links" : `Find missing links for ${n(count)} ${count === 1 ? w.one : w.many}`}
      description={`${
        kind !== "artist"
          ? "For each Release linked to one of MusicBrainz and Discogs and not the other, a Link search looks for it in the other, from the Release's own values and what its linked source says."
          : "For each Artist linked to one of MusicBrainz and Discogs and not the other, a Link search looks for it in the other, by its names and Variants and the Releases credited to it."
      } It links nothing: what it finds waits in Suggested links, for anyone here to link or dismiss.`}
      start="Nothing is linked until someone confirms it."
      action={
        <Button
          variant="primary"
          icon="search"
          type="submit"
          form={form}
          disabled={off}
          busy={start.isPending}
        >
          {searchWords}
        </Button>
      }
    >
      <Form id={form} onSubmit={() => !off && start.mutate({ body })}>
        {isRunning && running && (
          <Notice>
            <Strong>{runningLine(running, startedBy(running))}</Strong> One runs at a time for everyone here, since MusicBrainz takes one
            request a second from the whole server. Start this one once it finishes.{" "}
            <TextLink link={<Link to="/suggested-links" />}>See its progress</TextLink>
          </Notice>
        )}
        <RadioGroup
          label="Look in"
          value={source}
          onValueChange={(value) => setSource(value as LinkSearchSource)}
          options={[
            {
              value: "either",
              label: "Whichever is missing",
              description: part
                ? `${n(part.in_discogs)} lack Discogs, ${n(part.in_musicbrainz)} lack MusicBrainz`
                : "Each one in the source it isn't linked to",
            },
            {
              value: "musicbrainz",
              label: "MusicBrainz only",
              description: "The ones linked to Discogs and not MusicBrainz",
            },
            {
              value: "discogs",
              label: "Discogs only",
              description: "The ones linked to MusicBrainz and not Discogs",
              unavailable: noDiscogs ? (
                <>
                  Discogs is searched with your own Discogs account, and you haven't linked one.{" "}
                  <TextLink link={<Link to="/settings/discogs" />}>Link it in Settings › Discogs</TextLink>
                </>
              ) : undefined,
            },
          ]}
        />
        {part ? (
          <Stack gap="related">
            <Stats>
              <Stat value={n(toSearch)} label={`${w.many} to search`} />
            </Stats>
            <Skipped part={part} kind={kind} source={source} />
          </Stack>
        ) : (
          <Stack gap="related">
            <Skeleton shape="heading" width="1/4" />
            <Skeleton width="2/3" />
          </Stack>
        )}
        <CheckboxField
          checked={again}
          onCheckedChange={setAgain}
          label={`Search again the ${n(waiting)} that already have a Suggested link waiting`}
          description="Off: theirs stay as they are."
        />
        <CheckboxField
          checked={dismissed}
          onCheckedChange={setDismissed}
          label={`Include the ${n(dismissedCount)} dismissed as having no match`}
          description="Off: they stay dismissed and aren't searched."
        />
        <Text size="small" muted>
          {preview
            ? toSearch === 0
              ? "Nothing to search. "
              : `${time[0].toUpperCase()}${time.slice(1)}: a few requests each, at about one a second. `
            : ""}
          It runs on the server, so you can close this page, and Add and Pull lookups go ahead of it. Progress shows in
          the status bar.
        </Text>
      </Form>
    </Dialog>
  );
}

function Skipped({ part, kind, source }: { part: LinkSearchPreviewPart; kind: Kind; source: LinkSearchSource }) {
  const s = part.skipped;
  const many = words[kind].many;
  const reasons = [
    s.linked_to_neither && `${n(s.linked_to_neither)} linked to neither source, so there's nothing to go on`,
    s.linked_to_both && `${n(s.linked_to_both)} linked to both already`,
    s.other_source &&
      `${n(s.other_source)} missing ${source === "musicbrainz" ? "Discogs" : "MusicBrainz"} instead`,
    s.pending && `${n(s.pending)} with a Suggested link waiting`,
    s.dismissed && `${n(s.dismissed)} dismissed`,
  ].filter(Boolean);
  return (
    <Text size="small" muted>
      {kind !== "release" &&
        "Artists are checked first against the Releases credited to them that are linked to both sources, which takes no requests. "}
      {reasons.length ? `Skipped: ${reasons.join("; ")}.` : `No ${many} are skipped.`}
    </Text>
  );
}
