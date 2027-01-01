// What an Administrator can do to a User (#1338), for the list's "…" menus and
// the User's page alike: the dialogs that ask, Enable, which doesn't, and the
// menu's items, each saying why when it can't be done.

import { useMutation, useQuery } from "@tanstack/react-query";
import { MenuItem, MenuSeparator, toast } from "kumimono";
import { KeyRound, Smartphone, Trash2, UserCheck, UserCog, UserX } from "lucide-react";
import { Fragment, type ReactNode, useState } from "react";

import type { ManagedUser } from "@/client";
import { meOptions, updateUserMutation } from "@/client/@tanstack/react-query.gen";
import {
  AdminDialog,
  DeleteUserDialog,
  DisableDialog,
  PasswordDialog,
  ResetTwoFactorDialog,
  useRefreshUsers,
} from "@/components/settings/user-dialogs";
import { type Refusals } from "@/components/settings/users";
import { errorMessage } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";

/** An action that asks first. */
type Asks = "password" | "two-factor" | "admin" | "disable" | "delete";

export type UserActions = {
  ask: (what: Asks, user: ManagedUser) => void;
  enable: (user: ManagedUser) => void;
  enabling: boolean;
  /** To put on the page, once. */
  dialogs: ReactNode;
};

/** `users` are as the server has them now, so an open dialog follows a change. */
export function useUserActions(users: ManagedUser[], onDeleted?: () => void): UserActions {
  const me = useQuery(meOptions()).data;
  const refresh = useRefreshUsers();
  const { nameOf } = useUserNames();
  const [asked, setAsked] = useState<{ what: Asks; user: ManagedUser }>();
  // It keeps its User while it closes.
  const [open, setOpen] = useState(false);
  // Nothing is lost by it, so it doesn't ask.
  const enable = useMutation({
    ...updateUserMutation(),
    onSuccess: (user) => toast.success(`${nameOf(user)} can sign in again`),
    onError: (error) => toast.danger("Couldn't enable the User", { description: errorMessage(error) }),
    onSettled: refresh,
  });
  const user = asked && (users.find((one) => one.id === asked.user.id) ?? asked.user);
  const dialog = (what: Asks) => ({ open: open && asked?.what === what, onClose: () => setOpen(false) });
  const self = !!user && user.id === me?.id;
  return {
    ask: (what, user) => {
      setAsked({ what, user });
      setOpen(true);
    },
    enable: ({ id }) => enable.mutate({ path: { id }, body: { disabled: false } }),
    enabling: enable.isPending,
    dialogs: user && (
      <Fragment key={user.id}>
        <PasswordDialog user={user} {...dialog("password")} />
        <ResetTwoFactorDialog user={user} {...dialog("two-factor")} />
        <AdminDialog user={user} self={self} {...dialog("admin")} />
        <DisableDialog user={user} self={self} {...dialog("disable")} />
        <DeleteUserDialog
          user={user}
          self={self}
          {...dialog("delete")}
          onDeleted={() => {
            setOpen(false);
            onDeleted?.();
          }}
        />
      </Fragment>
    ),
  };
}

export const passwordLabel = (user: ManagedUser) => (user.password ? "Reset password" : "Set a password");
export const adminLabel = (user: ManagedUser) => (user.is_admin ? "Remove as Administrator" : "Make Administrator");

/** The "…" menu's items. `beside` is the one that is a button beside it, as on a phone. */
export function UserMenuItems({
  user,
  refusals,
  actions,
  beside,
}: {
  user: ManagedUser;
  refusals: Refusals;
  actions: UserActions;
  beside?: "password" | "enable";
}) {
  return (
    <>
      {beside !== "password" && (
        <MenuItem
          icon={KeyRound}
          disabled={!!refusals.password}
          detail={refusals.password}
          onSelect={() => actions.ask("password", user)}
        >
          {passwordLabel(user)}
        </MenuItem>
      )}
      {user.two_factor && (
        <MenuItem
          icon={Smartphone}
          disabled={!!refusals.twoFactor}
          detail={refusals.twoFactor}
          onSelect={() => actions.ask("two-factor", user)}
        >
          Reset two-factor
        </MenuItem>
      )}
      <MenuItem
        icon={UserCog}
        disabled={!!refusals.admin}
        detail={refusals.admin}
        onSelect={() => actions.ask("admin", user)}
      >
        {adminLabel(user)}
      </MenuItem>
      {user.disabled_at && beside !== "enable" && (
        <MenuItem icon={UserCheck} disabled={actions.enabling} onSelect={() => actions.enable(user)}>
          Enable
        </MenuItem>
      )}
      <MenuSeparator />
      {!user.disabled_at && (
        <MenuItem
          icon={UserX}
          danger
          disabled={!!refusals.disable}
          detail={refusals.disable}
          onSelect={() => actions.ask("disable", user)}
        >
          Disable
        </MenuItem>
      )}
      <MenuItem
        icon={Trash2}
        danger
        disabled={!!refusals.remove}
        detail={refusals.remove}
        onSelect={() => actions.ask("delete", user)}
      >
        Delete User
      </MenuItem>
    </>
  );
}
