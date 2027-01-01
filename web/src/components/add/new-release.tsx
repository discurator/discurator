// "Enter it yourself" (#1017): a Release none of the sources know (a private
// pressing, a promo, a local band), made with `POST /api/releases` from what
// a Release can't do without, its title and Artist credit, and the barcode
// that found nothing. Then its page, where the usual cards fill in the rest,
// with Add Copy open when the User asked for it. It can be linked to
// MusicBrainz or Discogs later, as any Release.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Button, CheckboxField, Dialog, Field, FieldGroup, Form, Notice, TextField, toast } from "kumimono";
import { useId, useRef, useState } from "react";

import type { TextWritable } from "@/client";
import { createReleaseMutation } from "@/client/@tanstack/react-query.gen";
import { SameReleases } from "@/components/catalogue/same-name";
import { LeaveGuard } from "@/components/leave-guard";
import { type CreditDraft, CreditEditor, creditInputOf, emptyCredit } from "@/components/release/credit";
import { blankToNull } from "@/components/release/input";
import { cleanText, VariantField } from "@/components/release/variant-field";
import { errorMessage } from "@/lib/format";
import { tooLong } from "@/lib/limits";
import { on } from "@/live/invalidations";

import { staleLookups } from "./lookup";
import type { Target } from "./new-copy";

/** What Add already knows of the Release. */
export type Entering = {
  /** What was searched for. */
  title: string;
  /** The barcode that found nothing. */
  barcode?: string;
  /** Where Add's Copies go. */
  target: Target;
};

export function NewReleaseDialog({ title: searched, barcode: scanned, target, onClose }: Entering & { onClose: () => void }) {
  const form = useId();
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [title, setTitle] = useState<TextWritable>({ original: searched, variants: [] });
  const [credit, setCredit] = useState<CreditDraft>(emptyCredit);
  const [barcode, setBarcode] = useState(scanned ?? "");
  const [addCopy, setAddCopy] = useState(true);
  const [problem, setProblem] = useState<string>();
  const leaving = useRef(false);
  const artistIds = credit.entries.flatMap((entry) => (entry.artist ? [entry.artist.id] : []));
  const dirty =
    title.original !== searched ||
    title.variants.length > 0 ||
    credit.entries.length > 1 ||
    credit.entries.some((entry) => entry.artist || entry.credited_name || entry.join_phrase) ||
    barcode !== (scanned ?? "");
  const create = useMutation({
    ...createReleaseMutation(),
    onSuccess: (release) => {
      void queryClient.invalidateQueries({ queryKey: on("listReleases") });
      void queryClient.invalidateQueries({ queryKey: on("releaseSummary") });
      staleLookups(queryClient);
      toast.success(`${release.title.display.value} added`);
      leaving.current = true;
      void navigate({
        to: "/releases/$id",
        params: { id: release.id },
        state: (prev) => ({ ...prev, addCopy: addCopy ? target : undefined }),
      });
    },
  });
  const submit = () => {
    const artist_credit = creditInputOf(credit);
    setProblem(typeof artist_credit === "string" ? artist_credit : undefined);
    if (typeof artist_credit === "string") return;
    create.mutate({ body: { title: cleanText(title), artist_credit, barcode: blankToNull(barcode) } });
  };
  const refused = problem ?? (create.error ? errorMessage(create.error) : undefined);
  return (
    <>
      <Dialog
        open
        onOpenChange={(open) => !open && onClose()}
        size="lg"
        title="Enter a Release yourself"
        description="For a release MusicBrainz and Discogs don't have. Its own page has the rest: Details, Tracklist, Images and Sources."
        dirty={dirty}
        discardName="the new Release"
        notice={
          refused && (
            <Notice tone="danger" title="The Release wasn't added">
              {refused}
            </Notice>
          )
        }
        action={
          <Button icon="add" variant="primary" type="submit" form={form} busy={create.isPending}>
            Add Release
          </Button>
        }
      >
        <Form id={form} label="New Release" onSubmit={submit}>
          <VariantField checked label="Title" value={title} onChange={setTitle} />
          <SameReleases title={title} artistIds={artistIds} />
          <FieldGroup title="Artist credit">
            <CreditEditor value={credit} onChange={setCredit} />
          </FieldGroup>
          {scanned && (
            <Field
              label="Barcode"
              optional
              hint="You looked it up and nothing was found. Clear it if it isn't on this Release."
              error={tooLong(barcode, "barcode")}
            >
              <TextField mono autoComplete="off" value={barcode} onValueChange={setBarcode} />
            </Field>
          )}
          <CheckboxField
            label="Add a Copy of it next"
            checked={addCopy}
            onCheckedChange={setAddCopy}
          />
        </Form>
      </Dialog>
      <LeaveGuard dirty={dirty} name="the new Release" leaving={leaving} />
    </>
  );
}
