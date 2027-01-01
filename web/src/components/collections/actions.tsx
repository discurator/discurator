// What can be done with a Collection from its header: browse its Copies,
// export it and delete it. On phones the last two are in the More menu.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import {
  Button,
  Confirm,
  Menu,
  MenuItem,
  MenuLabel,
  MenuSeparator,
  MoreMenu,
  Notice,
  toast,
  WebLink,
  useIsPhone,
} from "kumimono";
import { FileDown, FileJson, FileSpreadsheet, LibraryBig, Trash2 } from "lucide-react";
import { useState } from "react";

import type { Collection } from "@/client";
import { deleteCollectionMutation } from "@/client/@tanstack/react-query.gen";
import { canEdit } from "@/lib/catalogue";
import { errorMessage } from "@/lib/format";
import { useScope } from "@/lib/scope";

const notEmpty = "Only a Collection without Copies can be deleted";

export function CollectionActions({ collection }: { collection: Collection }) {
  const phone = useIsPhone();
  const { setScope } = useScope();
  const [deleting, setDeleting] = useState(false);
  const editable = canEdit(collection);
  const empty = collection.copy_count === 0;
  return (
    <>
      <Button icon={LibraryBig} link={<Link to="/browse" onClick={() => setScope(collection.id)} />}>
        Browse its Copies
      </Button>
      {phone ? (
        <MoreMenu label="Collection actions">
          <ExportItems collection={collection} />
          {editable && (
            <>
              <MenuSeparator />
              <MenuItem
                icon={Trash2}
                danger
                disabled={!empty}
                detail={empty ? undefined : notEmpty}
                onSelect={() => setDeleting(true)}
              >
                Delete Collection
              </MenuItem>
            </>
          )}
        </MoreMenu>
      ) : (
        <>
          <Menu trigger={<Button icon={FileDown}>Export</Button>}>
            <ExportItems collection={collection} />
          </Menu>
          {editable && (
            <Button
              variant="danger-subtle"
              icon={Trash2}
              aria-label="Delete Collection"
              disabledReason={empty ? undefined : notEmpty}
              onClick={() => setDeleting(true)}
            >
              Delete
            </Button>
          )}
        </>
      )}
      <DeleteConfirm collection={collection} open={deleting} onOpenChange={setDeleting} />
    </>
  );
}

/**
 * Export (#39): the whole Collection as CSV, a row per Disc, or as JSON,
 * every Release with its Copies.
 */
function ExportItems({ collection }: { collection: Collection }) {
  return (
    <>
      <MenuLabel>Export {collection.name}</MenuLabel>
      <MenuItem
        icon={FileSpreadsheet}
        detail="One row per Disc, for a spreadsheet"
        link={<WebLink href={exportPath("csv", collection)} download />}
      >
        CSV
      </MenuItem>
      <MenuItem
        icon={FileJson}
        detail="Releases with their tracklists, Variants and Copies"
        link={<WebLink href={exportPath("json", collection)} download />}
      >
        JSON
      </MenuItem>
    </>
  );
}

/** The server's own path, not a page: the link loads it, and the browser saves what it sends. */
function exportPath(format: "csv" | "json", collection: Collection): string {
  return `/api/export/${format}?collection_id=${collection.id}`;
}

function DeleteConfirm({
  collection,
  open,
  onOpenChange,
}: {
  collection: Collection;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const remove = useMutation({
    ...deleteCollectionMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries();
      toast.success(`${collection.name} is deleted`);
      // Unsaved changes to it go with it.
      void navigate({ to: "/collections", ignoreBlocker: true });
    },
  });
  return (
    <Confirm
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) remove.reset();
      }}
      title={`Delete ${collection.name}?`}
      description="Its Discogs link, Suggested Copies and Discogs conflicts go with it: the History can bring the Collection back, but not those. Nothing changes on Discogs."
      action="Delete Collection"
      cancel="Cancel"
      danger
      busy={remove.isPending}
      notice={remove.error ? <Notice tone="danger">{errorMessage(remove.error)}</Notice> : undefined}
      onConfirm={() => remove.mutate({ path: { id: collection.id } })}
    />
  );
}
