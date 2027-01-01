// What a User's row and page both say of them (#1338): how they can sign in,
// and why something can't be done to them. The server refuses it too, so what
// is worked out here only says so before anyone tries.

import { useQuery } from "@tanstack/react-query";

import type { ManagedUser, SignInOptions } from "@/client";
import { getSignInOptionsOptions, listManagedUsersOptions } from "@/client/@tanstack/react-query.gen";

/** How Users can sign in to this server, once it has said. */
export function useSignInOptions(): SignInOptions | undefined {
  return useQuery(getSignInOptionsOptions()).data;
}

/** The identity provider by its name, or as something a sentence can call it. */
export function providerName(options: SignInOptions | undefined): string {
  return options?.identity_provider?.name || "the identity provider";
}

/** Whether a User's password is a Temporary one that no longer works. */
export function hasExpired(user: ManagedUser): boolean {
  const { password } = user;
  return !!password?.temporary && !!password.expires_at && Date.parse(password.expires_at) <= Date.now();
}

/** "Password and Authentik": the ways in a User has, with those this server has turned off. */
export function waysIn(user: ManagedUser, options: SignInOptions | undefined): string {
  const off = (on: boolean) => (options && !on ? " (off on this server)" : "");
  const ways = [
    user.password && `${user.password.temporary ? "Temporary password" : "Password"}${off(!!options?.password)}`,
    user.identity_provider &&
      `${options?.identity_provider?.name || "Single sign-on"}${off(!!options?.identity_provider)}`,
  ];
  return ways.filter(Boolean).join(" and ");
}

/** Whether a User could sign in now, as far as this page can tell. */
function canSignIn(user: ManagedUser, options: SignInOptions): boolean {
  return (
    !user.disabled_at &&
    ((options.password && !!user.password && !hasExpired(user)) ||
      (!!options.identity_provider && user.identity_provider))
  );
}

/** Why something can't be done to a User. Left out when it can. */
export type Refusals = { password?: string; admin?: string; disable?: string; remove?: string; twoFactor?: string };

/** For a User's page, which has only the one. */
export function useRefusals(user: ManagedUser, me: number | undefined): Refusals {
  return refusalsOf(user, me, useSignInOptions(), useQuery(listManagedUsersOptions()).data);
}

export function refusalsOf(
  user: ManagedUser,
  me: number | undefined,
  options: SignInOptions | undefined,
  users: ManagedUser[] | undefined,
): Refusals {
  const admins = options && users?.filter((one) => one.is_admin && canSignIn(one, options));
  const last =
    admins?.length === 1 && admins[0].id === user.id
      ? "The last Administrator who can sign in. Make another User one first."
      : undefined;
  return {
    password:
      user.id === me
        ? user.password
          ? "Change your own password in Settings › Security."
          : "Only another Administrator can give you a password."
        : options && !options.password
          ? "Signing in with a password is off on this server."
          : undefined,
    admin: user.admin_from_group
      ? `An Administrator through ${providerName(options)}'s admin group. Take them out of it there, and it ends at their next sign-in.`
      : user.is_admin
        ? last
        : undefined,
    disable: last,
    remove: last,
    twoFactor: user.id === me ? "Turn off your own in Settings › Security." : undefined,
  };
}
