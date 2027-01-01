// Asks before a page's unsaved changes are lost: to another page or another
// of its tabs, and as the browser closes the page. A Copy's Sheet opening
// over it loses nothing.

import { useBlocker } from "@tanstack/react-router";
import { DiscardConfirm } from "kumimono";
import type { RefObject } from "react";

export function LeaveGuard({
  dirty,
  name,
  leaving,
}: {
  dirty: boolean;
  name?: string;
  /** Set just before the page leaves by itself, such as once it's saved, so that doesn't ask. */
  leaving?: RefObject<boolean>;
}) {
  const unsaved = () => dirty && !leaving?.current;
  const blocker = useBlocker({
    shouldBlockFn: ({ current, next }) =>
      unsaved() && (current.pathname !== next.pathname || tabOf(current.search) !== tabOf(next.search)),
    enableBeforeUnload: unsaved,
    withResolver: true,
  });
  return (
    <DiscardConfirm
      open={blocker.status === "blocked"}
      name={name}
      onKeepEditing={() => blocker.reset?.()}
      onDiscard={() => blocker.proceed?.()}
    />
  );
}

const tabOf = (search: unknown) => (search as { tab?: string }).tab;
