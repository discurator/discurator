// The question before something that runs is stopped, where stopping loses
// work (#1221). A Scan, a Fill-in pull and a Link search don't ask: nothing
// is lost.

import { Confirm } from "kumimono";
import type { ReactNode } from "react";

export function StopConfirm({
  what,
  description,
  open,
  onOpenChange,
  busy,
  onConfirm,
}: {
  /** What it stops, by its name: "Job", "Rip". */
  what: string;
  /** What is lost, and what happens to the files. */
  description: ReactNode;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  busy: boolean;
  onConfirm: () => void;
}) {
  return (
    <Confirm
      open={open}
      onOpenChange={onOpenChange}
      title={`Stop this ${what}?`}
      description={description}
      action={`Stop ${what}`}
      actionIcon="stop"
      cancel="Cancel"
      danger
      busy={busy}
      onConfirm={onConfirm}
    />
  );
}
