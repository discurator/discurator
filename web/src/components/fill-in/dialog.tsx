// "Fill-in pull…" (#877; design "Fill-in pull · the dialog"), from the
// Releases and Artists lists' picks bar: each field with where it comes
// from and how many it would fill (`POST /api/fill-in-pull/preview`, asked
// again as the choices change), Fetch the sources again first, and Start.
// A second one while one runs is refused here, not after; so is fetching
// Discogs again without the User's own account.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Button,
  CheckboxField,
  Dialog,
  FieldGroup,
  Form,
  Notice,
  Row,
  SegmentedControl,
  Stack,
  Strong,
  SwitchField,
  Text,
  TextLink,
  toast,
} from "kumimono";
import { Sparkles } from "lucide-react";
import { useEffect, useId, useState } from "react";

import type { FillInFieldPreview, FillInInput, FillInPreview } from "@/client";
import {
  getFillInPullQueryKey,
  previewFillInPullMutation,
  startFillInPullMutation,
} from "@/client/@tanstack/react-query.gen";
import { count, duration, n } from "@/components/suggested-links/text";
import { errorMessage } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";

import {
  artistFields,
  type FieldDef,
  type FillInList,
  needsFetch,
  objectWords,
  pickNames,
  releaseFields,
} from "./fields";
import { runningLine, useFillInPull } from "./fill-in";

type Def = FieldDef<string, string>;

/**
 * The dialog over `count` picked Releases or Artists (`list`), which
 * `selection` names as the run takes them (ids, or the list's filters).
 */
export function FillInDialog({
  open,
  onOpenChange,
  list,
  count: picked,
  selection,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  list: FillInList;
  count: number;
  selection: Pick<FillInInput, "releases" | "artists">;
}) {
  const defs: Def[] = list === "releases" ? releaseFields : artistFields;
  const form = useId();
  const [on, setOn] = useState<Record<string, boolean>>(() => Object.fromEntries(defs.map((d) => [d.key, d.on])));
  const [sources, setSources] = useState<Record<string, string>>(() =>
    Object.fromEntries(defs.map((d) => [d.key, d.source])),
  );
  const [again, setAgain] = useState(false);
  const [preview, setPreview] = useState<FillInPreview>();
  const ask = useMutation(previewFillInPullMutation());
  const queryClient = useQueryClient();
  const latest = useFillInPull();
  const { startedBy } = useUserNames();
  const w = objectWords[list];

  // Every field is previewed at its source, ticked or not, so a row shows
  // what it would fill before it's ticked.
  const usable = (d: Def) => again || !needsFetch(d.key, sources[d.key]);
  const all = Object.fromEntries(defs.map((d) => [d.key, sources[d.key]]));
  const chosen = Object.fromEntries(defs.filter((d) => on[d.key] && usable(d)).map((d) => [d.key, sources[d.key]]));
  const fieldsOf = (fields: Record<string, string>) =>
    list === "releases"
      ? { release_fields: fields as FillInInput["release_fields"] }
      : { artist_fields: fields as FillInInput["artist_fields"] };
  const previewBody: FillInInput = { ...selection, ...fieldsOf(all), fetch_again: again };
  const body: FillInInput = { ...selection, ...fieldsOf(chosen), fetch_again: again };
  const key = JSON.stringify(previewBody);
  useEffect(() => {
    if (!open) return;
    ask.mutate({ body: JSON.parse(key) as FillInInput }, { onSuccess: setPreview });
    // `ask` is stable enough: a new preview only for new choices.
  }, [open, key]);
  const start = useMutation({
    ...startFillInPullMutation(),
    onSuccess: (pull) => {
      void queryClient.invalidateQueries({ queryKey: getFillInPullQueryKey() });
      onOpenChange(false);
      toast.success("Fill-in pull started", {
        description: `${count(pull.total, w.one, w.many)}. It runs on the server, with its progress in the status bar.`,
      });
    },
    onError: (error) => toast.danger("Couldn't start the Fill-in pull", { description: errorMessage(error) }),
  });

  const byField = new Map((preview?.fields ?? []).map((f) => [f.field, f]));
  const ticked = defs.filter((d) => on[d.key] && usable(d));
  const running = preview?.running ?? (latest?.state === "running" ? latest : undefined);
  const asksDiscogs = ticked.some((d) => sources[d.key] !== "musicbrainz");
  const noDiscogs = again && asksDiscogs && preview != null && !preview.discogs_account;
  const total = preview ? (list === "releases" ? preview.releases : preview.artists) : picked;
  const off = !preview || !!running || ticked.length === 0 || noDiscogs || total === 0 || start.isPending;

  // What's skipped, over the ticked fields: per source, the most not
  // linked to it; and with Fetch off, the most without a Snapshot kept.
  const most = (pick: (f: FillInFieldPreview) => number, source?: string) =>
    Math.max(
      0,
      ...ticked
        .filter((d) => !source || sources[d.key] === source)
        .map((d) => byField.get(d.key))
        .filter((f): f is FillInFieldPreview => !!f)
        .map(pick),
    );
  const notMb = most((f) => f.not_linked, "musicbrainz");
  const notDg = most((f) => f.not_linked, "discogs");
  const notEither = most((f) => f.not_linked, "combine");
  const noSnapshot = most((f) => f.no_snapshot);
  const skipped = [
    notMb && `${n(notMb)} not linked to MusicBrainz, for its fields`,
    notDg && `${n(notDg)} not linked to Discogs, for its fields`,
    notEither && `${n(notEither)} linked to neither, for the combined lists`,
  ].filter(Boolean);
  const sourcesFetched = [
    ticked.some((d) => sources[d.key] !== "discogs") && "MusicBrainz",
    asksDiscogs && "Discogs",
  ].filter(Boolean);
  const seconds = total * Math.max(1, sourcesFetched.length);

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      size="lg"
      title={`Fill-in pull over ${count(total, w.one, w.many)}`}
      description="Only fills. An empty field gets the source’s value, a list is combined with what’s there, and a value that’s there is left alone."
      start={
        ticked.length
          ? `${ticked.length === 1 ? "1 field" : `${ticked.length} fields`} · one change, undone as one`
          : "Pick a field to fill"
      }
      action={
        <Button icon={Sparkles} variant="primary" type="submit" form={form} disabled={off} busy={start.isPending}>
          Start the Fill-in pull
        </Button>
      }
    >
      <Form id={form} onSubmit={() => !off && start.mutate({ body })}>
        {running && (
          <Notice>
            <Strong>{runningLine(running, startedBy(running))}</Strong> One runs at a time; start this one when it finishes. See it in the
            status bar.
          </Notice>
        )}
        <FieldGroup title="Fields">
          {defs.map((d) => (
            <FieldChoice
              key={d.key}
              def={d}
              on={!!on[d.key] && usable(d)}
              usable={usable(d)}
              source={sources[d.key]}
              again={again}
              preview={preview ? byField.get(d.key) : undefined}
              onToggle={(next) => setOn((prev) => ({ ...prev, [d.key]: next }))}
              onSource={(source) => setSources((prev) => ({ ...prev, [d.key]: source }))}
            />
          ))}
        </FieldGroup>
        <FieldGroup title="Sources">
          <SwitchField
            checked={again}
            onCheckedChange={setAgain}
            label="Fetch the sources again first"
            description={
              again
                ? `Fetches ${sourcesFetched.join(" and ") || "their"} Snapshots of these ${count(total, w.one, w.many)} first, in the background behind anything you do${asksDiscogs ? ", Discogs with your token" : ""}. ${duration(seconds).replace(/^./, (c) => c.toUpperCase())}: MusicBrainz allows about one request a second.`
                : `Off: uses the Snapshots already kept, from when each was linked or last pulled.${noSnapshot ? ` ${n(noSnapshot)} have none yet and are skipped.` : ""}${list === "releases" ? " Faster, but ISRCs and Discogs’ Original date need it on." : ""}`
            }
          />
          {noDiscogs && (
            <Notice tone="warning" role="alert">
              Discogs is fetched with your own Discogs account, and you haven’t linked one.{" "}
              <TextLink link={<Link to="/settings/discogs" />}>Link it in Settings › Discogs</TextLink>, fill those
              fields from MusicBrainz, or turn Fetch off.
            </Notice>
          )}
        </FieldGroup>
        <Stack gap="related">
          {preview && (
            <Text size="small" muted>
              {skipped.length ? `Skipped and counted: ${skipped.join("; ")}.` : `No ${w.many} are skipped.`}
            </Text>
          )}
          <Text size="small" muted>
            It runs in the background, with its progress in the status bar. You can stop it, and Undo reverses all of
            it as one Change in Recent Changes.
          </Text>
        </Stack>
      </Form>
    </Dialog>
  );
}

/** A field: whether to fill it, how many it would fill, and where it comes from. */
function FieldChoice({
  def,
  on,
  usable,
  source,
  again,
  preview,
  onToggle,
  onSource,
}: {
  def: Def;
  on: boolean;
  usable: boolean;
  source: string;
  again: boolean;
  preview?: FillInFieldPreview;
  onToggle: (on: boolean) => void;
  onSource: (source: string) => void;
}) {
  return (
    <Row
      align="start"
      end={
        def.sources.length > 1 ? (
          <SegmentedControl
            label={`Where ${def.name} comes from`}
            options={def.sources.map((s) => ({ value: s, label: pickNames[s as keyof typeof pickNames] }))}
            value={source}
            onValueChange={onSource}
          />
        ) : (
          <Text muted>{pickNames[source as keyof typeof pickNames]}</Text>
        )
      }
    >
      <CheckboxField
        label={def.name}
        description={
          <>
            {preview ? counts(preview, source === "combine", again) : "Counting…"}
            {def.note && ` · ${def.note}`}
          </>
        }
        unavailable={usable ? undefined : needsFetch(def.key, source)}
        checked={on}
        onCheckedChange={onToggle}
      />
    </Row>
  );
}

/** "About 21 filled · 6 have one: left alone". */
function counts(preview: FillInFieldPreview, isList: boolean, again: boolean): string {
  // With Fetch on, those without a Snapshot kept are fetched too: about.
  const fill = preview.to_fill + (again ? preview.no_snapshot : 0);
  const about = `${again && fill ? "About " : ""}${n(fill)}`;
  if (isList) return `${about} gain entries, combined with what’s there`;
  return `${about} filled · ${preview.has_value ? `${n(preview.has_value)} have one: left alone` : "none have one yet"}`;
}
