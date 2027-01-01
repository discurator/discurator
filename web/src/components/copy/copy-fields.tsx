// The Copy Sheet's fields: everything a `PUT /api/copies/{id}` takes, and
// where the Copy stands with Discogs.

import { Link } from "@tanstack/react-router";
import {
  Card,
  Field,
  FieldGroup,
  FieldPair,
  Select,
  Strong,
  Tag,
  Text,
  TextArea,
  TextButton,
  TextField,
  TextLink,
} from "kumimono";
import { useState } from "react";

import type { Collection, Copy, Medium, Pressings, Release, RipState } from "@/client";
import { LocationPicker } from "@/components/locations/location-picker";
import { canEdit, useCollections } from "@/lib/catalogue";
import { formatNames, rippable } from "@/lib/formats";
import { packagingNames } from "@/lib/packaging";

import { ConditionSelect, DiscSelect } from "./condition-select";
import { DiscogsCard, discogsState, FolderField, MoveWarning, useSleeveTypes } from "./discogs";
import { type CopyDraft, type DiscGrade, MISSING, missingLine, type Pressing, worstOf } from "./input";
import { MissingParts } from "./missing-parts";
import { Agreement, OtherPressing, PressingDetails } from "./pressings";

export function CopyFields({
  copy,
  base,
  draft,
  set,
  release,
  pressings,
  readOnly,
}: {
  /** The Copy as it is now: its push to Discogs goes on after it was opened. */
  copy: Copy;
  /** The Copy as it was opened, or as last reloaded. */
  base: Copy;
  draft: CopyDraft;
  set: (change: Partial<CopyDraft>) => void;
  release: Release | undefined;
  pressings: Pressings | undefined;
  readOnly: boolean;
}) {
  const collections = useCollections();
  const from = collections.byId.get(base.collection_id);
  const to = collections.byId.get(draft.collection_id);
  const linked = !!to?.discogs_username;
  const digital = copy.kind === "digital";
  return (
    <>
      <FieldPair>
        <Field label="Collection">
          <CollectionSelect
            // Only those it may move to: the User may change them (#83).
            collections={collections.data?.filter((c) => canEdit(c) || c.id === base.collection_id) ?? []}
            value={draft.collection_id}
            readOnly={readOnly}
            onChange={(collection_id) =>
              set({
                collection_id,
                // A folder is the account's: another Collection's has others.
                discogs_folder_id: collection_id === base.collection_id ? (base.discogs_folder_id ?? null) : null,
              })
            }
          />
        </Field>
        <Field label="Location">
          <LocationPicker
            value={draft.location_id}
            readOnly={readOnly}
            onChange={(location_id) => set({ location_id })}
          />
        </Field>
      </FieldPair>

      {draft.collection_id !== base.collection_id && <MoveWarning copy={base} from={from} to={to} />}

      {digital ? (
        <Text muted>A Digital Copy: files, with no Discs, Conditions or sleeve.</Text>
      ) : (
        <>
          <OtherPressing pressings={pressings} catalogueNumber={release?.labels[0]?.catalogue_number} />
          <Discs
            copy={base}
            release={release}
            draft={draft}
            pressings={pressings}
            readOnly={readOnly}
            onChange={(mediumId, grade) => set({ discs: { ...draft.discs, [mediumId]: grade } })}
            onPressing={(mediumId, pressing) => set({ pressings: { ...draft.pressings, [mediumId]: pressing } })}
          />
          <Sleeve
            copy={copy}
            draft={draft}
            set={set}
            release={release}
            collection={to}
            readOnly={readOnly}
          />
          {release && <Parts release={release} draft={draft} set={set} readOnly={readOnly} />}
        </>
      )}

      <Field label="Notes">
        <TextArea
          value={draft.notes}
          maxLength={10000}
          readOnly={readOnly}
          onValueChange={(notes) => set({ notes })}
        />
      </Field>

      {digital ? (
        linked && <Text muted>Digital Copies aren't sent to Discogs.</Text>
      ) : (
        <DiscogsCard
          copy={copy}
          state={discogsState(copy, from)}
          readOnly={readOnly}
          folder={
            linked && (
              <FolderField
                collectionId={draft.collection_id}
                value={draft.discogs_folder_id}
                readOnly={readOnly}
                onChange={(discogs_folder_id) => set({ discogs_folder_id })}
                // From its Location's mapping (#88), until changed by hand
                // or the Copy moves.
                fromLocation={
                  draft.discogs_folder_id === base.discogs_folder_id &&
                  draft.location_id === base.location_id &&
                  draft.collection_id === base.collection_id
                    ? base.discogs_folder_location?.name
                    : undefined
                }
              />
            )
          }
        />
      )}
    </>
  );
}

function CollectionSelect({
  collections,
  value,
  onChange,
  readOnly,
}: {
  collections: Collection[];
  value: number;
  onChange: (id: number) => void;
  readOnly: boolean;
}) {
  const options = collections.map((c) => ({ value: String(c.id), label: c.name }));
  if (!collections.some((c) => c.id === value)) options.push({ value: String(value), label: `Collection ${value}` });
  return (
    <Select
      value={String(value)}
      onValueChange={(id) => id && onChange(Number(id))}
      readOnly={readOnly}
      options={options}
    />
  );
}

const ripWords: Record<RipState, string> = {
  accurate: "Accurate Rip",
  secure: "Secure Rip",
  suspect: "Suspect Rip",
  not_ripped: "not ripped",
};

/**
 * A media condition per Disc, or missing; the Copy's is the worst of those
 * it has.
 */
function Discs({
  copy,
  release,
  draft,
  pressings,
  readOnly,
  onChange,
  onPressing,
}: {
  copy: Copy;
  release: Release | undefined;
  draft: CopyDraft;
  pressings: Pressings | undefined;
  readOnly: boolean;
  onChange: (mediumId: number, grade: DiscGrade) => void;
  onPressing: (mediumId: number, pressing: Pressing) => void;
}) {
  if (copy.discs.length === 0) {
    return <Text muted>The Release has no Media, so the Copy has no Discs to grade.</Text>;
  }
  const media = new Map<number, Medium>((release?.media ?? []).map((m) => [m.id, m]));
  const worst = worstOf(copy.discs.map((d) => draft.discs[d.medium_id] ?? null));
  const missing = missingLine(copy.discs, (position) =>
    copy.discs.some((d) => d.position === position && draft.discs[d.medium_id] === MISSING),
  );
  return (
    <FieldGroup title="Discs" question>
      {copy.discs.map((d) => {
        const medium = media.get(d.medium_id);
        const pressing = pressings?.discs.find((p) => p.medium_id === d.medium_id);
        return (
          <Card
            key={d.id}
            level={4}
            title={`Disc ${d.position}`}
            description={[
              formatNames[d.format],
              medium?.title?.display.value,
              medium && `${medium.tracks.length} ${medium.tracks.length === 1 ? "Track" : "Tracks"}`,
              rippable(d.format) && ripWords[d.rip_state],
            ]
              .filter(Boolean)
              .join(" · ")}
            actions={
              <DiscSelect
                label={`Disc ${d.position} Media Condition`}
                value={draft.discs[d.medium_id] ?? null}
                onChange={(grade) => onChange(d.medium_id, grade)}
                readOnly={readOnly}
              />
            }
          >
            <Agreement pressings={pressings} disc={pressing} />
            <PressingDetails
              position={d.position}
              value={draft.pressings[d.medium_id] ?? { matrix: "", mastering_sid: "", mould_sid: "" }}
              onChange={(details) => onPressing(d.medium_id, details)}
              pressings={pressings}
              disc={pressing}
              readOnly={readOnly}
            />
          </Card>
        );
      })}
      <Text size="small" muted>
        Copy media:{" "}
        {worst ? (
          <>
            <Tag mono>{worst}</Tag> (worst Disc)
          </>
        ) : (
          "not graded"
        )}
        {missing && ` · ${missing}`}
      </Text>
    </FieldGroup>
  );
}

/** The sleeve's condition and its type, which the Release's Packaging suggests. */
function Sleeve({
  copy,
  draft,
  set,
  release,
  collection,
  readOnly,
}: {
  copy: Copy;
  draft: CopyDraft;
  set: (change: Partial<CopyDraft>) => void;
  release: Release | undefined;
  /** The one the Copy is going into. */
  collection: Collection | undefined;
  readOnly: boolean;
}) {
  const [used, setUsed] = useState(false);
  const types = useSleeveTypes(collection);
  const suggested = copy.suggested_sleeve_type;
  let hint;
  if (suggested && !readOnly && !draft.sleeve_type.trim()) {
    hint = (
      <>
        Release Packaging: <Strong>{release?.packaging ? packagingNames[release.packaging] : suggested}</Strong> ·{" "}
        <TextButton
          onClick={() => {
            set({ sleeve_type: suggested });
            setUsed(true);
          }}
        >
          Use
        </TextButton>
      </>
    );
  } else if (used && draft.sleeve_type === suggested) {
    hint = `From the Release's Packaging. Change it if yours differs${
      collection?.discogs_username ? "; it's pushed to Discogs" : ""
    }.`;
  }
  return (
    <FieldPair>
      <Field label="Sleeve Condition">
        <ConditionSelect
          sleeve
          value={draft.sleeve_condition}
          onChange={(sleeve_condition) => set({ sleeve_condition })}
          readOnly={readOnly}
        />
      </Field>
      <Field label="Sleeve type" hint={hint}>
        <TextField
          value={draft.sleeve_type}
          maxLength={200}
          suggestions={types.length > 0 ? types : undefined}
          placeholder={readOnly ? undefined : (suggested ?? "Jewel case")}
          readOnly={readOnly}
          onValueChange={(sleeve_type) => set({ sleeve_type })}
        />
      </Field>
    </FieldPair>
  );
}

/** What the Release comes with that this Copy hasn't got. */
function Parts({
  release,
  draft,
  set,
  readOnly,
}: {
  release: Release;
  draft: CopyDraft;
  set: (change: Partial<CopyDraft>) => void;
  readOnly: boolean;
}) {
  if (release.comes_with.length > 0) {
    return (
      <MissingParts
        comesWith={release.comes_with}
        value={draft.missing_parts}
        onChange={(missing_parts) => set({ missing_parts })}
        disabled={readOnly}
      />
    );
  }
  return (
    <Text size="small" muted>
      The Release comes with nothing beyond its Packaging, so there's nothing that could be missing.{" "}
      <TextLink link={<Link to="/releases/$id" params={{ id: release.id }} search={{ edit: "comes-with" }} />}>
        Edit the Release's Comes with
      </TextLink>
    </Text>
  );
}
