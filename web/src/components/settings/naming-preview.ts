// The server's naming preview (`POST /api/media-libraries/preview`) for
// settings not saved yet, refetched as they are typed.

import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";

import { type NamingPreview, previewNaming } from "@/client";

/** `value`, once it has stopped changing for `ms`. */
export function useDebounced<T>(value: T, ms = 300): T {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), ms);
    return () => clearTimeout(timer);
  }, [value, ms]);
  return settled;
}

/** The names `settings` would give; `undefined` settings fetch nothing. */
export function useNamingPreview(settings: NamingPreview | undefined) {
  const body = useDebounced(settings);
  return useQuery({
    queryKey: ["previewNaming", body],
    queryFn: async ({ signal }) => {
      const { data } = await previewNaming({ body: body!, signal, throwOnError: true });
      return data;
    },
    enabled: body != null,
    placeholderData: keepPreviousData,
    retry: false,
  });
}
