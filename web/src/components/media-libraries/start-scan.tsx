// Starting a Scan (#79; design: "Scan · starting one"): the Collection new
// Digital Copies are proposed in (or none, for Holdings only), and whether
// matching looks albums up on MusicBrainz and Discogs. Starts with the last
// Scan's choices. An Administrator's.

import { useMutation, useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Button, CheckboxField, Code, Dialog, Field, Form, Select, toast } from "kumimono";
import { ScanSearch } from "lucide-react";
import { Fragment, useEffect, useId, useState } from "react";

import type { MediaLibrary } from "@/client";
import { listMediaLibraryScansOptions, startMediaLibraryScanMutation } from "@/client/@tanstack/react-query.gen";
import { isAdminOnly } from "@/lib/admin";
import { useCollections } from "@/lib/catalogue";
import { errorCode, errorMessage } from "@/lib/format";

import { useScanCollections } from "./schedules";

const none = "none";

export function StartScanDialog({
  library,
  open,
  onOpenChange,
}: {
  library: MediaLibrary;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const navigate = useNavigate();
  const form = useId();
  const collections = useCollections();
  const choices = useScanCollections(none);
  const last = useQuery({
    ...listMediaLibraryScansOptions({ path: { id: library.id }, query: { limit: 1 } }),
    enabled: open,
  }).data?.[0];
  const [collection, setCollection] = useState<string>();
  const [lookUp, setLookUp] = useState(true);
  // Each time it opens: the last Scan's choices, else the first Collection.
  useEffect(() => {
    if (!open) return;
    setCollection(undefined);
    setLookUp(last?.look_up ?? true);
  }, [open, last?.look_up]);
  const fallback = last
    ? last.collection_id == null
      ? none
      : String(last.collection_id)
    : collections.data?.[0]
      ? String(collections.data[0].id)
      : none;
  const picked = collection ?? fallback;
  const start = useMutation({
    ...startMediaLibraryScanMutation(),
    onSuccess: () => {
      onOpenChange(false);
      void navigate({ to: "/media-libraries/$id/scan", params: { id: library.id } });
    },
    onError: (error) => {
      if (isAdminOnly(error)) return;
      toast.danger(
        errorCode(error) === "conflict" ? "A Scan of this Media library is running already" : "Couldn't start the Scan",
        { description: errorMessage(error) },
      );
    },
  });
  const excluded = library.excluded_paths;
  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={`Scan ${library.name}`}
      description={
        <>
          Its Agent reads every file under <Code>{library.root_path}</Code>
          {excluded.length > 0 && (
            <>
              {" "}
              but the Excluded paths (
              {excluded.map((path, i) => (
                <Fragment key={path}>
                  {i > 0 && ", "}
                  <Code>{path}</Code>
                </Fragment>
              ))}
              )
            </>
          )}
          , and the server groups them into Found albums for you to confirm or ignore. Nothing on the disk changes.
        </>
      }
      action={
        <Button variant="primary" icon={ScanSearch} type="submit" form={form} busy={start.isPending}>
          Start Scan
        </Button>
      }
    >
      <Form
        id={form}
        onSubmit={() =>
          start.mutate({
            path: { id: library.id },
            body: { collection_id: picked === none ? null : Number(picked), look_up: lookUp },
          })
        }
      >
        <Field
          label="New Digital Copies go to"
          hint="A Found album that no physical Copy has is proposed as a Digital Copy there. You can change each before confirming."
        >
          <Select value={picked} onValueChange={setCollection} options={choices} />
        </Field>
        <CheckboxField
          checked={lookUp}
          onCheckedChange={setLookUp}
          label="Look them up on MusicBrainz and Discogs"
          description="Within their rate limits, so a large tree takes hours to match; you can review what's matched meanwhile. Off: only Releases already here are matched, and you make the rest from their tags."
        />
      </Form>
    </Dialog>
  );
}
