// Files the Agent can't write (#1095, #1097): each Scan says, for every file,
// whether the Agent's user may change the entries of its folder, which a
// retag, a rename and a removal all do (`HoldingFile.writable`). A file in a
// folder it can't write makes those jobs fail with "Permission denied", so
// a library's Holdings tab says how many Holdings have any, in a notice the
// User can dismiss (until there are more) and in its counts, each linking
// to the Holdings list filtered to them (`unwritable`), and a Holding's
// Sheet says which folders and files. Nothing here changes a permission: the fix is on
// the Agent's machine (the guide's "Files the Agent can't write"), and the
// next Scan sees it.

import { Link } from "@tanstack/react-router";
import { Button, Code, Notice, TextList } from "kumimono";
import { FolderLock } from "lucide-react";
import { Fragment } from "react";

import type { Holding, MediaLibrary } from "@/client";
import { formatNumber } from "@/lib/format";
import { useStored } from "@/lib/stored";

function n(value: number): string {
  return formatNumber(value);
}

function files(count: number): string {
  return count === 1 ? "1 file" : `${n(count)} files`;
}

/** What to do about it, the same everywhere. */
const why =
  "Their folders don't let the Agent's user change them, so retagging, renaming or removing them fails. " +
  "Give that user write access to the folders, and the next Scan finds them writable.";

const dismissedKey = "discurator.unwritable-dismissed";

/** Each library's count when its notice was dismissed, by library id. */
type Dismissed = Record<string, number>;

function isDismissed(value: unknown): value is Dismissed {
  return (
    typeof value === "object" &&
    value !== null &&
    !Array.isArray(value) &&
    Object.values(value).every((v) => typeof v === "number")
  );
}

/**
 * On a library's Holdings tab: how many of its Holdings have files the
 * Agent can't write, and a way to them. Dismissed, it stays away in this
 * browser until more Holdings have them; the counts' link stays.
 */
export function UnwritableNotice({ library }: { library: MediaLibrary }) {
  const count = library.unwritable_holding_count;
  const [dismissed, setDismissed] = useStored<Dismissed>(dismissedKey, {}, isDismissed);
  if (!count || count <= (dismissed[library.id] ?? 0)) return null;
  return (
    <Notice
      tone="warning"
      icon={FolderLock}
      onDismiss={() => setDismissed({ ...dismissed, [library.id]: count })}
      title={`${n(count)} ${count === 1 ? "Holding has" : "Holdings have"} files the Agent can't write`}
      actions={
        <Button
          icon="show"
          link={<Link to="." search={{ unwritable: true }} />}
        >
          Show {count === 1 ? "it" : "them"}
        </Button>
      }
    >
      {why}
    </Notice>
  );
}

/**
 * The folders of a Holding that hold files the Agent can't write, each with
 * how many: relative to the Holding's folder, `""` for that folder itself.
 */
export function unwritableFolders(holding: Holding): Array<{ folder: string; count: number }> {
  const below = `${holding.folder}/`;
  const counts = new Map<string, number>();
  for (const file of holding.files) {
    if (file.writable !== false) continue;
    const path = file.path.startsWith(below) ? file.path.slice(below.length) : file.path;
    const cut = path.lastIndexOf("/");
    const folder = cut < 0 ? "" : path.slice(0, cut);
    counts.set(folder, (counts.get(folder) ?? 0) + 1);
  }
  return [...counts].map(([folder, count]) => ({ folder, count }));
}

/** On a Holding's Sheet: which of its folders the Agent can't write, and how many files are in each. */
export function UnwritableFiles({ holding }: { holding: Holding }) {
  const folders = unwritableFolders(holding);
  if (folders.length === 0) return null;
  const total = folders.reduce((sum, f) => sum + f.count, 0);
  const all = total === holding.files.length;
  return (
    <Notice
      tone="warning"
      icon={FolderLock}
      title={all ? "The Agent can't write any of its files" : `The Agent can't write ${files(total)} of ${n(holding.files.length)}`}
    >
      {why}
      <TextList
        items={folders.map(({ folder, count }) => (
          <Fragment key={folder}>
            <Code>{folder ? `${holding.folder}/${folder}/` : `${holding.folder}/`}</Code>
            {` · ${files(count)}`}
          </Fragment>
        ))}
      />
    </Notice>
  );
}
