// What only an Administrator may do (#193): manage Agents, Drives and Media
// libraries, and start jobs and file operations by hand. The server refuses
// everyone else with 403; the app hides those actions from them instead of
// disabling them, and says once per page who the Administrators are.

import { useQuery } from "@tanstack/react-query";

import { listAdminsOptions, meOptions } from "@/client/@tanstack/react-query.gen";
import { errorCode, serverMessage } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";

/** The server's message to a User who isn't an Administrator (`auth::ADMIN_ONLY`). */
const ADMIN_ONLY = "only an Administrator can do that";

/** Whether an error is the server refusing what only an Administrator may do. */
export function isAdminOnly(error: unknown): boolean {
  return errorCode(error) === "forbidden" && serverMessage(error) === ADMIN_ONLY;
}

/** Whether the signed-in User is an Administrator. */
export function useIsAdmin(): boolean {
  return useQuery(meOptions()).data?.is_admin ?? false;
}

/** "Alex", "Alex and Sam", "Alex, Sam and Kim". */
export function nameList(names: string[]): string {
  if (names.length < 2) return names.join("");
  return `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;
}

/** The Administrators' names as a list, "" when there are none, undefined until loaded. */
export function useAdminNames(): string | undefined {
  const admins = useQuery(listAdminsOptions());
  const { nameOf, byName } = useUserNames();
  return admins.data && nameList(byName(admins.data).map(nameOf));
}
