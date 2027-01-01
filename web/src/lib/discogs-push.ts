// Whether this server pushes Copies to Discogs (`discogs_push` on
// `GET /api/me`, the server's `DISCURATOR_DISCOGS_PUSH`). A test instance
// running on a copy of production's database turns it off. Discogs is then
// read-only: imports and pulls still read it, saves leave their pushes
// waiting, and the server refuses Push now and Retry with a 409, so the app
// says so where it would push and hides those buttons.

import { useQuery } from "@tanstack/react-query";

import { meOptions } from "@/client/@tanstack/react-query.gen";

/** Whether the server pushes to Discogs. Taken as on until `me` loads. */
export function useDiscogsPushes(): boolean {
  return useQuery(meOptions()).data?.discogs_push ?? true;
}

/** What the app says where it would push, when pushing is off. */
export const PUSHES_OFF =
  "Pushing to Discogs is off on this server, so nothing changed here reaches Discogs. Imports and pulls still read it.";
