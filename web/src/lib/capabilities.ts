// What this server can do (`GET /api/version`), for a page that needs
// something newer than the oldest server it may talk to: an open tab, or a
// dev server, can be of another build than the server.

import { useQuery } from "@tanstack/react-query";

import { getApiVersionOptions } from "@/client/@tanstack/react-query.gen";

/** Whether the server has `name`. Taken to have it until it has answered, so nothing shows late. */
export function useCapability(name: string): boolean {
  const { data } = useQuery({ ...getApiVersionOptions(), staleTime: Infinity });
  return data ? data.capabilities.includes(name) : true;
}
