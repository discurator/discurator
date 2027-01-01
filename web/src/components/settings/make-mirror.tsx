// "Make it a Mirror…" in a Media library's settings (#1200, #1176; design:
// "Make a library you have a Mirror"): which library it copies from then on,
// and what keeps it from becoming one yet. Its dry run is next
// (`follow-dry-run.tsx`), and nothing changes before that is confirmed. The
// page of a library that another took over from has it too (#1203).

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Button, Dialog, Field, Form, Notice, Select, Stack, Text } from "kumimono";
import { FlaskConical, FolderSync } from "lucide-react";
import { useId, useState } from "react";

import type { MediaLibrary } from "@/client";
import { getFollowDryRunQueryKey, listJobsOptions, startFollowDryRunMutation } from "@/client/@tanstack/react-query.gen";
import { useMediaLibraries } from "@/components/jobs/hooks";
import { count, isMirror } from "@/components/media-libraries/mirrors";
import { useCollections } from "@/lib/catalogue";
import { errorMessage } from "@/lib/format";
import { keepAnswer } from "@/live/stale";

export function MakeMirror({ library, beforeLeave }: { library: MediaLibrary; beforeLeave: () => void }) {
  const [open, setOpen] = useState(false);
  const others = useOthers(library);
  return (
    <>
      <Button
        icon={FolderSync}
        disabledReason={others.length === 0 ? "There's no other Media library to make it a Mirror of" : undefined}
        onClick={() => setOpen(true)}
      >
        Make it a Mirror…
      </Button>
      {open && (
        <MakeMirrorDialog library={library} others={others} beforeLeave={beforeLeave} onClose={() => setOpen(false)} />
      )}
    </>
  );
}

/** The libraries it can copy: a Mirror has no Mirrors. */
function useOthers(library: MediaLibrary): MediaLibrary[] {
  return [...useMediaLibraries().values()].filter((other) => other.id !== library.id && !isMirror(other));
}

export function MakeMirrorDialog({
  library,
  others,
  beforeLeave,
  onClose,
}: {
  library: MediaLibrary;
  /** What it can be a Mirror of; the only one is picked. */
  others: MediaLibrary[];
  /** Its dry run is there, and the library's settings show that. */
  beforeLeave: () => void;
  onClose: () => void;
}) {
  const form = useId();
  const cache = useQueryClient();
  const [picked, setPicked] = useState(others.length === 1 ? String(others[0].id) : undefined);
  const source = others.find((other) => String(other.id) === picked);
  const from = source?.name ?? "that one";
  const inTheWay = useInTheWay(library);
  const start = useMutation({
    ...startFollowDryRunMutation(),
    onSuccess: async (run) => {
      keepAnswer(cache, getFollowDryRunQueryKey({ path: { id: library.id } }), run);
      // Its settings give way to the dry run, with nothing left to save.
      beforeLeave();
      void cache.invalidateQueries({ queryKey: [{ _id: "listMediaLibraries" }] });
      await cache.invalidateQueries({ queryKey: [{ _id: "getMediaLibrary", path: { id: library.id } }] });
    },
  });
  return (
    <Dialog
      open
      onOpenChange={(open) => !open && onClose()}
      title={`Make ${library.name} a Mirror?`}
      description="It becomes an exact copy of another Media library. First you see what happens to each of its files."
      action={
        <Button
          variant="primary"
          icon={FlaskConical}
          type="submit"
          form={form}
          busy={start.isPending}
          disabledReason={
            inTheWay.length > 0 ? "Something is in the way" : source ? undefined : "Pick the Media library it copies"
          }
        >
          Do a dry run
        </Button>
      }
    >
      <Form
        id={form}
        onSubmit={() =>
          source &&
          start.mutate({ path: { id: library.id }, body: { kind: "mirror", source_media_library_id: source.id } })
        }
      >
        <Field label="Mirror of">
          <Select
            value={picked}
            onValueChange={setPicked}
            placeholder="Pick a Media library"
            options={others.map((other) => ({ value: String(other.id), label: other.name }))}
          />
        </Field>
        {inTheWay.length > 0 ? (
          <Notice tone="warning" title="It can't become a Mirror yet">
            <Stack gap="title">
              {inTheWay.map((what) => (
                <Text key={what}>{what}</Text>
              ))}
            </Stack>
          </Notice>
        ) : (
          <Text size="small" muted>
            Rips, Scans, renames and tag fixes then happen in {from}. Its own naming patterns and tag settings are kept,
            unused, in case it stops being a Mirror.
          </Text>
        )}
        {start.isError && <Notice tone="danger">{errorMessage(start.error)}</Notice>}
      </Form>
    </Dialog>
  );
}

/** What keeps it from following another now, as far as the app knows; the server checks it all, and says the rest. */
function useInTheWay(library: MediaLibrary): string[] {
  const libraries = useMediaLibraries();
  const collections = useCollections();
  const jobs = useQuery(
    listJobsOptions({ query: { media_library_id: library.id, state: ["planned", "queued", "running"], limit: 1 } }),
  ).data?.total;
  const mirrors = [...libraries.values()].filter((other) => other.follows?.source_media_library_id === library.id);
  const defaults = (collections.data ?? []).filter((collection) => collection.default_media_library_id === library.id);
  const names = (named: { name: string }[]) => named.map(({ name }) => name).join(", ");
  return [
    mirrors.length > 0 && `${names(mirrors)} ${mirrors.length === 1 ? "is its Mirror" : "are its Mirrors"}, and a Mirror can't have any.`,
    defaults.length > 0 &&
      `It's the default Media library of the ${defaults.length === 1 ? "Collection" : "Collections"} ${names(defaults)}. Pick another there.`,
    !!jobs && `${count(jobs, "Job")} ${jobs === 1 ? "is" : "are"} under way in it. Wait for ${jobs === 1 ? "it" : "them"} or stop ${jobs === 1 ? "it" : "them"}.`,
  ].filter((what) => typeof what === "string");
}
