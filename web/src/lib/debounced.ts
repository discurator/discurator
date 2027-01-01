import { useEffect, useState } from "react";

/** `value` once it has stayed the same for `ms`. Compared as JSON, so it may be a new object on every render. */
export function useDebounced<T>(value: T, ms: number): T {
  const [debounced, setDebounced] = useState(value);
  const key = JSON.stringify(value);
  useEffect(() => {
    const timer = setTimeout(() => setDebounced(value), ms);
    return () => clearTimeout(timer);
    // `key` stands for `value`.
  }, [key, ms]);
  return debounced;
}
