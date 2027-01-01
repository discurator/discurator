// The server's own limits on what is typed, said under the field before a
// save is refused for one (#1017). In characters as the server counts them,
// not in the UTF-16 units of `length`.

const limits = {
  barcode: { most: 50, what: "A barcode" },
  join_phrase: { most: 50, what: "What joins two Artists" },
  sort_name: { most: 500, what: "A sort name" },
} as const;

/** What's wrong with `value`, if it's longer than the server takes. */
export function tooLong(value: string, field: keyof typeof limits): string | undefined {
  const { most, what } = limits[field];
  // The server trims the others, and keeps a joining phrase's spaces.
  const kept = field === "join_phrase" ? value : value.trim();
  return [...kept].length > most ? `${what} is at most ${most} characters.` : undefined;
}
