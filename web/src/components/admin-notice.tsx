// The one notice a shared page shows a User who isn't an Administrator (design:
// "Settings · Agents and Drives for a User who isn't an Administrator").
// Neutral, not a warning: nothing is wrong.

import { Notice, Strong } from "kumimono";
import { UserCog } from "lucide-react";
import type { ReactNode } from "react";

import { useAdminNames } from "@/lib/admin";

/** `children` says what only an Administrator may change, and what the User can still do. */
export function AdminNotice({
  children = (
    <>
      <Strong>Only an Administrator can change Agents, Drives and Media libraries.</Strong> You can see them here, and rip and
      catalogue as usual.
    </>
  ),
}: {
  children?: ReactNode;
}) {
  const admins = useAdminNames();
  return (
    <Notice icon={UserCog} role="note" data-testid="admin-notice">
      {children}
      {admins === undefined
        ? ""
        : admins
          ? ` Administrators: ${admins}.`
          : " Nobody is an Administrator yet: the server's command line makes one, and so does the sign-in provider's admin group when the server has one."}
    </Notice>
  );
}

/** Why the server refused what the page offered, and whom to ask, for the toast that says so. */
export function NoLongerAdmin() {
  const admins = useAdminNames();
  return `You're no longer an Administrator, or the page was out of date.${admins ? ` Ask ${admins}.` : ""}`;
}
