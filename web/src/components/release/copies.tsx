// The Release's Copies, across every Collection the User may see. Each row
// opens the Copy's Sheet over the page. "Add Copy" makes a Copy in a
// Collection and opens its Sheet, to grade it and give it a Location.

import { Link } from "@tanstack/react-router";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Button,
  Card,
  Dialog,
  EmptyValue,
  Field,
  Form,
  ItemRow,
  ItemRows,
  Notice,
  RetryButton,
  Row,
  Select,
  Skeleton,
  Strong,
  Tag,
  Text,
  useIsPhone,
} from "kumimono";
import { LibraryBig, Plus } from "lucide-react";
import { useId, useState } from "react";

import type { Copy, Release, ReleasePart } from "@/client";
import { createCopyMutation, getReleaseSleeveTypeOptions, listReleaseCopiesOptions } from "@/client/@tanstack/react-query.gen";
import { staleLookups } from "@/components/add/lookup";
import type { Target } from "@/components/add/new-copy";
import { copyKindNames, ripStateNames } from "@/components/browse/rips";
import { VerdictBadge } from "@/components/catalogue/verdicts";
import { discogsLine, discogsState } from "@/components/copy/discogs";
import { copyMissingLine } from "@/components/copy/input";
import { MissingParts } from "@/components/copy/missing-parts";
import { copyLink, useCopySheet } from "@/components/copy/open";
import { LocationPicker } from "@/components/locations/location-picker";
import { pathText, useCollections, useLocations } from "@/lib/catalogue";
import { errorMessage } from "@/lib/format";
import { useScope } from "@/lib/scope";

export function useReleaseCopies(release: Release) {
  return useQuery(listReleaseCopiesOptions({ path: { id: release.id } }));
}

export function CopiesSection({ release, onAdd }: { release: Release; onAdd: () => void }) {
  const copies = useReleaseCopies(release);
  const collections = useCollections();
  const locations = useLocations();
  const listed = copies.data ?? [];
  return (
    <Card
      icon={LibraryBig}
      title="Copies"
      flush={listed.length > 0}
      actions={
        <Button size="sm" icon={Plus} onClick={onAdd}>
          Add Copy
        </Button>
      }
    >
      {copies.isPending ? (
        <>
          <Skeleton />
          <Skeleton width="2/3" />
        </>
      ) : copies.isError ? (
        <Notice
          tone="danger"
          title="Couldn't load the Copies"
          actions={<RetryButton onClick={() => void copies.refetch()} />}
        >
          {errorMessage(copies.error)}
        </Notice>
      ) : listed.length === 0 ? (
        <Text muted>Nobody has a Copy of this Release yet. Add one when it's on the shelf.</Text>
      ) : (
        <ItemRows label="Copies">
          {listed.map((copy) => {
            const location = copy.location_id == null ? undefined : locations.byId.get(copy.location_id);
            const collection = collections.byId.get(copy.collection_id);
            return (
              <ItemRow
                key={copy.id}
                link={<Link {...copyLink(copy.id)} />}
                title={collection?.name ?? "A Collection"}
                description={[
                  location ? pathText(location) : "No Location",
                  discogsLine(discogsState(copy, collection)),
                  copyMissingLine(copy),
                ]
                  .filter(Boolean)
                  .join(" · ")}
                status={<CopyStatus copy={copy} />}
              >
                {discGrades(copy)}
              </ItemRow>
            );
          })}
        </ItemRows>
      )}
    </Card>
  );
}

/** A Copy's media condition, its worst Disc's, and its rip state, which a phone's row has no room for. */
function CopyStatus({ copy }: { copy: Copy }) {
  const phone = useIsPhone();
  if (copy.kind === "digital") return <EmptyValue>{copyKindNames.digital}</EmptyValue>;
  const state = copy.rip_state;
  return (
    <Row>
      {copy.media_condition ? <Tag mono>{copy.media_condition}</Tag> : <EmptyValue>Not graded</EmptyValue>}
      {phone || !state ? null : state === "not_ripped" ? (
        <EmptyValue>{ripStateNames.not_ripped}</EmptyValue>
      ) : (
        <VerdictBadge verdict={state} />
      )}
    </Row>
  );
}

/** Each Disc's grade, where they differ. */
function discGrades(copy: Copy): string | null {
  const grade = (d: Copy["discs"][number]) => (d.missing ? "missing" : (d.media_condition ?? "not graded"));
  if (copy.kind === "digital" || new Set(copy.discs.map(grade)).size < 2) return null;
  return copy.discs.map((d) => `Disc ${d.position}: ${grade(d)}`).join(" · ");
}

/** The best Verdict any Copy has, for the Release's header. */
export function bestRipState(copies: Copy[] | undefined): Copy["rip_state"] | undefined {
  if (!copies?.length) return undefined;
  const order: Copy["rip_state"][] = ["accurate", "secure", "suspect", "not_ripped"];
  return order.find((state) => copies.some((c) => c.rip_state === state));
}

export function AddCopyDialog({
  release,
  open,
  onOpenChange,
  target,
  onAdded,
}: {
  release: Release;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Where Add's Copies go, for a Release just entered by hand there (#1017). */
  target?: Target;
  onAdded?: () => void;
}) {
  const queryClient = useQueryClient();
  const collections = useCollections();
  const { scope } = useScope();
  const sheet = useCopySheet();
  const form = useId();
  const [collectionId, setCollectionId] = useState(target?.collectionId?.toString());
  const [locationId, setLocationId] = useState(target?.locationId ?? null);
  // What the new Copy hasn't got of what the Release comes with (#945).
  const [missing, setMissing] = useState<ReleasePart[]>([]);
  const create = useMutation({
    ...createCopyMutation(),
    onSuccess: (copy) => {
      staleLookups(queryClient);
      onAdded?.();
      close(false);
      sheet.open(copy.id);
    },
  });
  const close = (next: boolean) => {
    create.reset();
    setMissing([]);
    onOpenChange(next);
  };
  // Only those the User may add Copies to (#83).
  const list = collections.editable;
  const inScope = scope !== "all" && list.some((c) => c.id === scope);
  const chosen = collectionId ?? (inScope ? String(scope) : list.length === 1 ? String(list[0].id) : undefined);
  // The Sleeve type the Release's Packaging suggests, as the Collection's
  // Discogs account spells it (#866, #875): filled in, marked, and the
  // Copy's Sheet opens on it to change.
  const suggestion = useQuery({
    ...getReleaseSleeveTypeOptions({
      path: { id: release.id },
      query: chosen ? { collection_id: Number(chosen) } : undefined,
    }),
    enabled: open && release.packaging != null,
  });
  const sleeveType = suggestion.data?.sleeve_type ?? null;
  return (
    <Dialog
      open={open}
      onOpenChange={close}
      title="Add Copy"
      description={`${
        release.media.length === 0
          ? `A Copy of ${release.title.display.value}, which has no Media yet: each Medium its Tracklist gains gives the Copy a Disc.`
          : `A Copy of ${release.title.display.value}, with a Disc for each of its ${release.media.length} ${
              release.media.length === 1 ? "Medium" : "Media"
            }.`
      } You can grade it${target ? "" : " and give it a Location"} next.`}
      notice={
        create.error ? (
          <Notice tone="danger" title="The Copy wasn't added">
            {errorMessage(create.error)}
          </Notice>
        ) : undefined
      }
      action={
        <Button icon="add" type="submit" form={form} variant="primary" disabled={!chosen} busy={create.isPending}>
          Add Copy
        </Button>
      }
    >
      <Form
        id={form}
        onSubmit={() => {
          if (!chosen) return;
          create.mutate({
            body: {
              release_id: release.id,
              collection_id: Number(chosen),
              location_id: target ? locationId : null,
              sleeve_type: sleeveType,
              missing_parts: missing,
            },
          });
        }}
      >
        <Field
          label="Collection"
          hint={
            collections.isSuccess && list.length === 0
              ? collections.data?.length
                ? "You can't add Copies to any Collection here. Make one of your own in Collections first."
                : "There's no Collection yet. Make one in Collections first."
              : undefined
          }
        >
          <Select
            placeholder="Pick a Collection"
            value={chosen}
            onValueChange={setCollectionId}
            options={list.map((c) => ({ value: String(c.id), label: c.name }))}
          />
        </Field>
        {target && (
          <Field label="Location">
            <LocationPicker value={locationId} onChange={setLocationId} />
          </Field>
        )}
        {sleeveType && (
          <Text size="small" muted>
            Sleeve type <Strong>{sleeveType}</Strong>, filled in from the Release's Packaging. Change it in the Copy's
            Sheet if yours differs.
          </Text>
        )}
        {release.comes_with.length > 0 && (
          <MissingParts comesWith={release.comes_with} value={missing} onChange={setMissing} />
        )}
      </Form>
    </Dialog>
  );
}
