// Creating the Copy (design: "Add · 3 create the Copy", the New Copy card of
// "Add · compare candidates", "Add · already owned"): where it goes, its
// conditions, and what it is a Copy of, sent as one `POST /api/copies/add`.
// The Collection and Location carry over to the next Copy (`useTarget`).

import { Link } from "@tanstack/react-router";
import { useMutation, useQuery } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Card,
  Field,
  FieldPair,
  Form,
  FormFooter,
  Notice,
  ObjectLine,
  Row,
  SegmentedField,
  Select,
  Text,
  TextArea,
  TextField,
} from "kumimono";
import { LibraryBig, ScanBarcode } from "lucide-react";
import { type ReactElement, useEffect, useRef, useState } from "react";

import type { AddedCopy, AddCopyRequest, Condition, Copy, CopyKind, ReleasePart, SleeveCondition } from "@/client";
import { addCopyMutation, getReleaseOptions, getReleaseSleeveTypeOptions } from "@/client/@tanstack/react-query.gen";
import { conditions } from "@/components/browse/search";
import { useSleeveTypes } from "@/components/copy/discogs";
import { sleeveConditionNames, sleeveConditions } from "@/components/copy/input";
import { MissingParts } from "@/components/copy/missing-parts";
import { copyLink } from "@/components/copy/open";
import { LocationPicker } from "@/components/locations/location-picker";
import { ErrorAlert } from "@/components/states";
import { canEdit, pathText, useCollections, useLocations } from "@/lib/catalogue";
import { day, errorMessage } from "@/lib/format";
import { useScope } from "@/lib/scope";
import { readStored, writeStored } from "@/lib/stored";

import { discogsMediaCount } from "./lookup";
import type { Pick } from "./matches";

/** Where Copies go: kept from one Copy to the next, and in this browser. */
export type Target = { collectionId: number | null; locationId: number | null };

const targetKey = "discurator.add.target";

function isTarget(value: unknown): value is Target {
  if (!value || typeof value !== "object") return false;
  const { collectionId, locationId } = value as Record<string, unknown>;
  const id = (v: unknown) => v === null || (typeof v === "number" && Number.isSafeInteger(v));
  return id(collectionId) && id(locationId);
}

/**
 * The Collection and Location the next Copy goes in: the last ones used,
 * else the scope's Collection, else the first one there is, of those the
 * User may change (#83).
 */
export function useTarget(): [Target, (target: Target) => void] {
  const { scope } = useScope();
  const collections = useCollections();
  const [stored, setStored] = useState<Target>(() =>
    readStored(targetKey, { collectionId: null, locationId: null }, isTarget),
  );
  const set = (target: Target) => {
    setStored(target);
    writeStored(targetKey, target);
  };
  const known = (id: number | null) => id != null && canEdit(collections.byId.get(id));
  const collectionId = known(stored.collectionId)
    ? stored.collectionId
    : scope !== "all" && known(scope)
      ? scope
      : (collections.editable[0]?.id ?? null);
  return [{ collectionId, locationId: stored.locationId }, set];
}

/** How many Media the picked Release has, as far as is known before it's made. */
export function mediaCount(pick: Pick): number {
  if (pick.known) return pick.known.release.medium_count;
  if (pick.musicbrainz) return Math.max(pick.musicbrainz.media.length, 1);
  if (pick.discogs) return discogsMediaCount(pick.discogs);
  return 0;
}

/** The title of what was picked, as the toast and the card say it. */
export function pickTitle(pick: Pick): string {
  return pick.known?.release.title.display.value ?? pick.musicbrainz?.title ?? pick.discogs?.title ?? "";
}

/** The Release a pick already is in Discurator, if any. */
export function existingRelease(pick: Pick): number | undefined {
  return pick.known?.release.id ?? pick.musicbrainz?.release_id ?? pick.discogs?.release_id ?? undefined;
}

type Draft = {
  /** A physical Copy, or a Digital one (#498): files, with no Discs or Conditions. */
  kind: CopyKind;
  discs: (Condition | null)[];
  sleeve_condition: SleeveCondition | null;
  sleeve_type: string;
  /** What it hasn't got of what its Release comes with (#945). */
  missing_parts: ReleasePart[];
  notes: string;
};

function requestOf(pick: Pick, target: Target, draft: Draft, comesWith: ReleasePart[]): AddCopyRequest {
  const what: Partial<AddCopyRequest> = pick.known
    ? { release_id: pick.known.release.id }
    : { musicbrainz_id: pick.musicbrainz?.id, discogs_id: pick.discogs?.id };
  if (draft.kind === "digital") {
    return {
      ...what,
      kind: "digital",
      collection_id: target.collectionId ?? 0,
      location_id: target.locationId,
      notes: draft.notes.trim() || null,
    };
  }
  return {
    ...what,
    collection_id: target.collectionId ?? 0,
    location_id: target.locationId,
    discs: draft.discs.flatMap((media_condition, i) => (media_condition ? [{ position: i + 1, media_condition }] : [])),
    sleeve_condition: draft.sleeve_condition,
    sleeve_type: draft.sleeve_type.trim() || null,
    missing_parts: draft.missing_parts.filter((part) => comesWith.includes(part)),
    notes: draft.notes.trim() || null,
  };
}

/**
 * The New Copy form for `pick`, going in `target`. `owned` are the Copies
 * of the picked Release already in that Collection.
 */
export function NewCopyForm({
  pick,
  target,
  onTargetChange,
  owned,
  onAdded,
  onScanAnother,
  inCard,
  note,
}: {
  pick: Pick;
  target: Target;
  onTargetChange: (target: Target) => void;
  owned: Copy[];
  onAdded: (added: AddedCopy) => void;
  onScanAnother: () => void;
  /** A card of its own, beside the matches; on a phone it's the whole step. */
  inCard: boolean;
  /** By the Add button, such as "The camera opens again for the next CD." */
  note?: string;
}) {
  const collections = useCollections();
  const locations = useLocations();
  const collection = target.collectionId == null ? undefined : collections.byId.get(target.collectionId);
  const sleeveTypes = useSleeveTypes(collection);
  const media = mediaCount(pick);
  const [draft, setDraft] = useState<Draft>({
    kind: "physical",
    discs: [],
    sleeve_condition: null,
    sleeve_type: "",
    missing_parts: [],
    notes: "",
  });
  const digital = draft.kind === "digital";
  // The Sleeve type the Release's Packaging suggests (#866), filled in
  // until the User types one: the server never sets it by itself.
  const releaseId = existingRelease(pick);
  const suggestion = useQuery({
    ...getReleaseSleeveTypeOptions({
      path: { id: releaseId ?? 0 },
      query: target.collectionId == null ? undefined : { collection_id: target.collectionId },
    }),
    enabled: releaseId != null,
  });
  const suggested = suggestion.data?.sleeve_type ?? null;
  const [sleeveTyped, setSleeveTyped] = useState(false);
  const prefilled = !sleeveTyped && !!suggested && draft.sleeve_type === suggested;
  useEffect(() => {
    if (!sleeveTyped && suggested) setDraft((d) => ({ ...d, sleeve_type: suggested }));
  }, [suggested, sleeveTyped]);
  // What the Release comes with, for its Missing parts (#945): only an
  // existing Release's, as for the Sleeve type, since one still to be made
  // from a source has no Comes with until it exists.
  const fetched = useQuery({
    ...getReleaseOptions({ path: { id: releaseId ?? 0 } }),
    enabled: releaseId != null && !pick.known,
  });
  const comesWith: ReleasePart[] =
    releaseId == null ? [] : (pick.known?.release.comes_with ?? fetched.data?.comes_with ?? []);
  const [notesOpen, setNotesOpen] = useState(false);
  const notes = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (notesOpen) notes.current?.focus();
  }, [notesOpen]);
  const add = useMutation({ ...addCopyMutation(), onSuccess: onAdded });
  const set = (change: Partial<Draft>) => setDraft((d) => ({ ...d, ...change }));

  const submit = () => {
    if (add.isPending || target.collectionId == null) return;
    add.mutate({ body: requestOf(pick, target, draft, comesWith) });
  };

  const existing = existingRelease(pick);
  const linksDiscogs = !!(pick.discogs || pick.known?.release.discogs_id);
  const owner = collection?.discogs_username;
  const label = digital ? "Add Digital Copy" : owned.length ? "Add a second Copy" : "Add Copy";

  const grades: ReactElement[] = [
    ...Array.from({ length: media }, (_, i) => (
      <Field key={i} label={`Disc ${i + 1}`}>
        <GradeSelect
          value={draft.discs[i] ?? null}
          onChange={(grade) => {
            const discs = [...draft.discs];
            discs[i] = grade;
            set({ discs });
          }}
        />
      </Field>
    )),
    <Field key="sleeve" label="Sleeve">
      <GradeSelect
        sleeve
        value={draft.sleeve_condition}
        onChange={(sleeve_condition) => set({ sleeve_condition })}
      />
    </Field>,
  ];

  const footer = (
    <FormFooter
      saveIcon="add"
      save={label}
      busy={add.isPending}
      status={note}
      notice={add.error && <ErrorAlert title="The Copy wasn't added">{errorMessage(add.error)}</ErrorAlert>}
    />
  );
  const fields = (
    <>
      <What pick={pick} existing={existing != null} />

      {owned.length > 0 && (
        <Notice
          tone="warning"
          title={`${collection?.name ?? "This Collection"} already has this`}
          actions={
            <>
              <Button icon={LibraryBig} size="sm" link={<Link {...copyLink(owned[0].id)} />}>
                Open Copy
              </Button>
              <Button icon={ScanBarcode} size="sm" onClick={onScanAnother}>
                Scan another
              </Button>
            </>
          }
        >
          {owned.length === 1 ? "One Copy" : `${owned.length} Copies`} of this Release
          {owned[0].location_id != null && locations.byId.get(owned[0].location_id)
            ? `, in ${pathText(locations.byId.get(owned[0].location_id)!)}`
            : ""}
          , added {day(owned[0].created_at)}.
        </Notice>
      )}

      <TargetFields target={target} onTargetChange={onTargetChange} />

      <SegmentedField
        label="Kind of Copy"
        options={[
          { value: "physical", label: "Physical" },
          { value: "digital", label: "Digital" },
        ]}
        value={draft.kind}
        onValueChange={(kind) => set({ kind: kind as CopyKind })}
        hint={digital && "Files, such as a download or a rip of somebody else's disc: no Discs or Conditions."}
      />

      {!digital && (
        <>
          {pairs(grades).map((pair, i) => (
            <FieldPair key={i}>{pair}</FieldPair>
          ))}
          <Field
            label="Sleeve type"
            hint={
              prefilled &&
              `Filled in from the Release's Packaging${
                collection?.discogs_username ? `, as ${collection.name}'s Discogs account spells it` : ""
              }. Change it if yours differs.`
            }
          >
            <TextField
              value={draft.sleeve_type}
              maxLength={200}
              suggestions={sleeveTypes}
              placeholder="Jewel case"
              onValueChange={(sleeve_type) => {
                setSleeveTyped(true);
                set({ sleeve_type });
              }}
            />
          </Field>
          {comesWith.length > 0 && (
            <MissingParts
              comesWith={comesWith}
              value={draft.missing_parts}
              onChange={(missing_parts) => set({ missing_parts })}
            />
          )}
        </>
      )}

      {notesOpen ? (
        <Field label="Notes">
          <TextArea ref={notes} value={draft.notes} maxLength={10000} onValueChange={(v) => set({ notes: v })} />
        </Field>
      ) : (
        <Row>
          <Button icon="add" size="sm" onClick={() => setNotesOpen(true)}>
            Add notes
          </Button>
        </Row>
      )}

      {owner && (
        <Text size="small" muted>
          {digital
            ? "Digital Copies aren't sent to Discogs."
            : linksDiscogs
              ? `It'll be added to ${owner}'s Discogs collection.`
              : "No Discogs release is linked, so this Copy won't appear on Discogs yet. You can link one later on the Release page."}
        </Text>
      )}
    </>
  );

  return (
    // There's always something to add, once there's a Collection for it.
    <Form label="New Copy" dirty={target.collectionId != null} onSubmit={submit}>
      {inCard ? (
        <Card title="New Copy" footer={footer}>
          {fields}
        </Card>
      ) : (
        <>
          {fields}
          {footer}
        </>
      )}
    </Form>
  );
}

/** Fields two by two, a last odd one on its own. */
function pairs(fields: ReactElement[]): ReactElement[][] {
  return Array.from({ length: Math.ceil(fields.length / 2) }, (_, i) => fields.slice(2 * i, 2 * i + 2));
}

/** A grade, best first, or "Not graded". Sleeves also get Generic and No Cover. */
export function GradeSelect<T extends Condition | SleeveCondition>({
  sleeve = false,
  value,
  onChange,
}: {
  sleeve?: boolean;
  value: T | null;
  onChange: (value: T | null) => void;
}) {
  return (
    <Select
      mono
      options={(sleeve ? sleeveConditions : conditions).map((grade) => ({
        value: grade,
        label: grade,
        detail: sleeveConditionNames[grade],
      }))}
      value={value ?? undefined}
      onValueChange={(grade) => onChange((grade as T | undefined) ?? null)}
      placeholder="Not graded"
    />
  );
}

/** The Collection and Location fields, for the form and the scan screen's "Adding to". */
export function TargetFields({
  target,
  onTargetChange,
}: {
  target: Target;
  onTargetChange: (target: Target) => void;
}) {
  const collections = useCollections();
  return (
    <>
      <Field label="Collection">
        <Select
          options={collections.editable.map((c) => ({ value: String(c.id), label: c.name }))}
          value={target.collectionId == null ? undefined : String(target.collectionId)}
          onValueChange={(id) => id !== undefined && onTargetChange({ ...target, collectionId: Number(id) })}
        />
      </Field>
      <Field label="Location">
        <LocationPicker
          value={target.locationId}
          onChange={(locationId) => onTargetChange({ ...target, locationId })}
        />
      </Field>
    </>
  );
}

/** What it is a Copy of: an existing Release, or the new one and where it comes from. */
function What({ pick, existing }: { pick: Pick; existing: boolean }) {
  let badge: string;
  let line: string;
  if (existing) {
    badge = "Existing Release";
    line =
      pick.musicbrainz && pick.discogs
        ? "A Copy of a Release already in Discurator. The other source's release is linked to it if it has none."
        : "A Copy of a Release already in Discurator.";
  } else if (pick.musicbrainz && pick.discogs) {
    badge = "New Release";
    line = "From MusicBrainz, linked to Discogs. Other fields can be pulled from Discogs later.";
  } else if (pick.musicbrainz) {
    badge = "New Release from MusicBrainz";
    line = "Its fields come from MusicBrainz.";
  } else {
    badge = "New Release from Discogs";
    line = "Its fields come from Discogs.";
  }
  return <ObjectLine title={pickTitle(pick)} badges={<Badge tone="info">{badge}</Badge>} description={line} />;
}
