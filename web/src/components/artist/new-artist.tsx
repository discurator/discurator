// "New Artist" on the Artists list (#1017): an Artist made by hand with
// `POST /api/artists`, from its name and sort name as the Name card takes
// them. Then its page, where the other cards and its links fill in the rest.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Button, Dialog, Form, Notice, toast } from "kumimono";
import { useId, useRef, useState } from "react";

import type { TextWritable } from "@/client";
import { createArtistMutation } from "@/client/@tanstack/react-query.gen";
import { SortNameField } from "@/components/artist/sections";
import { SameArtists } from "@/components/catalogue/same-name";
import { LeaveGuard } from "@/components/leave-guard";
import { blankToNull } from "@/components/release/input";
import { cleanText, VariantField } from "@/components/release/variant-field";
import { errorMessage } from "@/lib/format";
import { on } from "@/live/invalidations";

export function NewArtistDialog({ onClose }: { onClose: () => void }) {
  const form = useId();
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [name, setName] = useState<TextWritable>({ original: "", variants: [] });
  const [sortName, setSortName] = useState("");
  const leaving = useRef(false);
  const dirty = name.original !== "" || name.variants.length > 0 || sortName !== "";
  const create = useMutation({
    ...createArtistMutation(),
    onSuccess: (artist) => {
      void queryClient.invalidateQueries({ queryKey: on("listArtists") });
      void queryClient.invalidateQueries({ queryKey: on("artistSummary") });
      toast.success(`${artist.name.display.value} added`);
      leaving.current = true;
      void navigate({ to: "/artists/$id", params: { id: artist.id } });
    },
  });
  return (
    <>
      <Dialog
        open
        onOpenChange={(open) => !open && onClose()}
        title="New Artist"
        description="Its own page has the rest: Details, and its links to MusicBrainz and Discogs."
        dirty={dirty}
        discardName="the new Artist"
        notice={
          create.error ? (
            <Notice tone="danger" title="The Artist wasn't added">
              {errorMessage(create.error)}
            </Notice>
          ) : undefined
        }
        action={
          <Button icon="add" variant="primary" type="submit" form={form} busy={create.isPending}>
            Add Artist
          </Button>
        }
      >
        <Form
          id={form}
          label="New Artist"
          onSubmit={() => create.mutate({ body: { name: cleanText(name), sort_name: blankToNull(sortName) } })}
        >
          <VariantField checked label="Name" value={name} onChange={setName} />
          <SameArtists name={name} />
          <SortNameField value={sortName} original={name.original} onChange={setSortName} />
        </Form>
      </Dialog>
      <LeaveGuard dirty={dirty} name="the new Artist" leaving={leaving} />
    </>
  );
}
