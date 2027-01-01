// What a Collection takes from its Discogs account (#359): its import
// filter, by format ("CD only") and by folder
// (`PUT /api/collections/{id}/discogs/import-filter`, replaced whole). The
// import suggests only the items it takes; saving it withdraws the
// suggestions it no longer takes. Copies stay linked whatever it says.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CheckboxGroup,
  EditCard,
  EditForm,
  Fact,
  Facts,
  Field,
  Notice,
  Skeleton,
  Stack,
  TagField,
  Text,
  toast,
} from "kumimono";
import { CloudDownload } from "lucide-react";
import { useState } from "react";

import type { Collection, DiscogsFolder, DiscogsKeptImportFilter } from "@/client";
import {
  getDiscogsImportFilterOptions,
  listDiscogsFoldersOptions,
  setDiscogsImportFilterMutation,
} from "@/client/@tanstack/react-query.gen";
import { StaleNotice } from "@/components/stale-notice";
import { canEdit } from "@/lib/catalogue";
import { errorMessage, formatNumber } from "@/lib/format";
import { ifMatch, isStale } from "@/lib/revision";

/** Discogs' commonest format names, offered as a format is typed. Any other can be too. */
export const commonFormats = [
  "CD",
  "CDr",
  "SACD",
  "Vinyl",
  "Cassette",
  "DVD",
  "Blu-ray",
  "Minidisc",
  "File",
  "Box Set",
  "All Media",
] as const;

const same = (a: string, b: string) => a.toLocaleLowerCase() === b.toLocaleLowerCase();

/** "CD only", "CD or SACD", "Any Format". */
export function formatsText(formats: readonly string[]): string {
  if (formats.length === 0) return "Any Format";
  if (formats.length === 1) return `${formats[0]} only`;
  return `${formats.slice(0, -1).join(", ")} or ${formats[formats.length - 1]}`;
}

function folderName(folders: readonly DiscogsFolder[] | undefined, id: number): string {
  return folders?.find((f) => f.id === id)?.name ?? `Folder ${id} (gone from Discogs)`;
}

export function ImportFilterCard({ collection }: { collection: Collection }) {
  const id = collection.id;
  const filter = useQuery(getDiscogsImportFilterOptions({ path: { id } }));
  const folders = useQuery(listDiscogsFoldersOptions({ path: { id } }));
  const folderIds = filter.data?.folder_ids ?? [];
  return (
    <EditCard
      icon={CloudDownload}
      title="What it imports"
      // One the User may only see shows what it imports (#416).
      editor={
        filter.isSuccess && canEdit(collection)
          ? (close) =>
              folders.isSuccess ? (
                <FilterForm
                  collection={collection}
                  kept={filter.data}
                  folders={folders.data.folders.filter((f) => f.id !== 0)}
                  close={close}
                />
              ) : (
                <EditForm onSubmit={() => undefined} dirty={false}>
                  {folders.isError ? <Notice tone="danger">{errorMessage(folders.error)}</Notice> : <Loading />}
                </EditForm>
              )
          : undefined
      }
    >
      {filter.isPending ? (
        <Loading />
      ) : filter.isError ? (
        <Text tone="danger">{errorMessage(filter.error)}</Text>
      ) : (
        <>
          <Facts>
            <Fact label="Formats">{formatsText(filter.data.formats ?? [])}</Fact>
            <Fact label="Folders">
              {folderIds.length === 0
                ? "Any folder"
                : folderIds.map((f) => folderName(folders.data?.folders, f)).join(", ")}
            </Fact>
          </Facts>
          <Text size="small" muted>
            Only these items of {collection.discogs_username ?? "the account"}'s collection are suggested as Copies.
            Copies already linked stay linked whatever this says.
          </Text>
        </>
      )}
    </EditCard>
  );
}

function Loading() {
  return (
    <Stack>
      <Skeleton width="2/3" />
      <Skeleton width="1/2" />
    </Stack>
  );
}

/** More folders than this are picked by typing, not from boxes to tick. */
const mostBoxes = 10;

function FilterForm({
  collection,
  kept,
  folders,
  close,
}: {
  collection: Collection;
  kept: DiscogsKeptImportFilter;
  folders: DiscogsFolder[];
  close: () => void;
}) {
  const [formats, setFormats] = useState<string[]>(kept.formats ?? []);
  const [folderIds, setFolderIds] = useState<number[]>(kept.folder_ids ?? []);
  // The revision the edit started from: a save is refused if anyone saved
  // the filter meanwhile. Reload moves it on to theirs, keeping the draft.
  const [revision, setRevision] = useState(kept.revision);
  const [touched, setTouched] = useState(false);
  const queryClient = useQueryClient();
  const save = useMutation({
    ...setDiscogsImportFilterMutation(),
    onSuccess: (saved) => {
      void queryClient.invalidateQueries();
      toast.success("Import filter saved", {
        description:
          saved.withdrawn > 0
            ? `${formatNumber(saved.withdrawn)} Suggested ${saved.withdrawn === 1 ? "Copy it doesn't take was" : "Copies it doesn't take were"} withdrawn.`
            : "The next import suggests only what it takes.",
      });
      close();
    },
  });
  const reload = async () => {
    const fresh = await queryClient.fetchQuery({
      ...getDiscogsImportFilterOptions({ path: { id: collection.id } }),
      staleTime: 0,
    });
    setRevision(fresh.revision);
    save.reset();
  };
  const stale = isStale(save.error);

  const pickFormats = (next: string[]) => {
    setTouched(true);
    // Discogs doesn't mind case, so "vinyl" is the "Vinyl" there already.
    setFormats(next.filter((format, i) => next.findIndex((f) => same(f, format)) === i));
  };
  const listed = [...new Set([...folders.map((f) => f.id), ...(kept.folder_ids ?? [])])].map((id) => ({
    id,
    name: folderName(folders, id),
  }));
  const pickFolders = (ids: number[]) => {
    setTouched(true);
    setFolderIds(ids);
  };

  return (
    <EditForm
      dirty={touched}
      hold={stale}
      busy={save.isPending}
      status={`${formatsText(formats)}, ${folderIds.length === 0 ? "any folder" : `${folderIds.length} ${folderIds.length === 1 ? "folder" : "folders"}`}`}
      notice={save.isError && !stale ? <Notice tone="danger">{errorMessage(save.error)}</Notice> : undefined}
      onSubmit={() =>
        save.mutate({
          path: { id: collection.id },
          headers: ifMatch(revision),
          body: { formats, folder_ids: folderIds },
        })
      }
    >
      {stale && <StaleNotice what="import filter" onReload={reload} />}
      <Text size="small" muted>
        The import suggests only items of these Formats, in these folders. Leave a list empty to take everything. Saving
        withdraws the Suggested Copies it no longer takes; Copies already linked stay linked.
      </Text>
      <Field
        label="Formats"
        hint="An item is taken when any of its Formats is listed: a box set of CDs is “Box Set” and “CD”."
      >
        <TagField value={formats} onValueChange={pickFormats} suggestions={commonFormats} placeholder="Any Format" />
      </Field>
      {listed.length === 0 ? (
        <Text size="small" muted>
          The account has no folders.
        </Text>
      ) : listed.length <= mostBoxes ? (
        <CheckboxGroup
          label="Folders"
          options={listed.map(({ id, name }) => ({ value: String(id), label: name }))}
          value={folderIds.map(String)}
          onValueChange={(ids) => pickFolders(ids.map(Number))}
        />
      ) : (
        <Field label="Folders">
          <TagField
            value={folderIds.map((id) => folderName(folders, id))}
            onValueChange={(names) => pickFolders(listed.filter((f) => names.includes(f.name)).map((f) => f.id))}
            suggestions={listed.map((f) => f.name)}
            onlySuggestions
            placeholder="Any folder"
          />
        </Field>
      )}
    </EditForm>
  );
}
