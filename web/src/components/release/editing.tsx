// Saving what's edited in place on the Release page and the Artist page, one
// card at a time. The Kit's `EditCard` and `EditForm` draw the editing; this
// is the draft behind one, and what happens when someone else saved the
// Release or Artist meanwhile.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Button, EditForm, type FieldClash, Notice, toast } from "kumimono";
import { type ReactNode, useState } from "react";

import { type Release, type ReleaseInputWritable, replaceRelease, type TextWritable } from "@/client";
import { getReleaseOptions, getReleaseQueryKey } from "@/client/@tanstack/react-query.gen";
import { releaseInput } from "@/components/release/input";
import { errorMessage } from "@/lib/format";
import { ifMatch, isStale } from "@/lib/revision";
import { keepAnswer } from "@/live/stale";

/**
 * One field of a card's draft, for comparing drafts after a refused save:
 * how to read it, how to copy it from another draft, and how it reads as
 * "Theirs: …".
 */
export type ConflictField<D> = {
  key: string;
  label: string;
  /** Its value, compared as JSON. */
  get: (draft: D) => unknown;
  /** `draft` with this field as `from` has it. */
  put: (draft: D, from: D) => D;
  show: (draft: D) => string;
  mono?: boolean;
};

type Pick = "mine" | "theirs";

/** A field the other save changed, and the User's pick for it. */
type Conflict<D> = {
  field: ConflictField<D>;
  /** This edit changed it too: no pick until the User makes one. */
  both: boolean;
  mine: D;
  theirs: D;
  pick?: Pick;
};

/** A Text as "Theirs: …" shows it: the Original, then each Variant with its tag. */
export function showText(text: TextWritable | null): string {
  if (!text) return "";
  return [text.original, ...text.variants.map((v) => `${v.tag} ${v.value}`)].join(" · ");
}

const same = (a: unknown, b: unknown) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

/** What a card edits, how to fetch it again, and how to save it. */
export type Edited<T extends { revision: number }, I> = {
  /** What it's called: "Release". */
  what: string;
  object: T;
  /** It as the server has it now. */
  fetch: () => Promise<T>;
  /** It as a save's body, which puts all of it back. */
  input: (object: T) => I;
  /** Saves it, and keeps the answer. */
  put: (headers: ReturnType<typeof ifMatch>, body: I) => Promise<unknown>;
  /** What a refused save says. By default, the server's message. */
  refusal?: (error: unknown) => ReactNode;
};

/**
 * A card's draft, saved without ever overwriting someone else's save unasked
 * (#257). The draft starts from the object as it is when the editor opens.
 *
 * Each save puts the object back as the server last sent it, with the card's
 * change applied, and names the revision the edit started from (`If-Match`).
 * Live updates refetch the object, so the rest of the body is current, but
 * if anyone saved meanwhile the server refuses. Then `reload` fetches it and
 * compares each field (`fieldsOf`) of three drafts: where this edit started,
 * the reloaded object, and this draft. A field the other save didn't change,
 * or changed to what this draft has, isn't asked about. One only the other
 * save changed takes their value, which the User can undo; one both changed
 * waits for the User to pick, and so does Save. When the other save changed
 * only other cards, nothing is asked.
 */
export function useEdit<T extends { revision: number }, I, D>(
  { what, object, fetch, input, put, refusal = errorMessage }: Edited<T, I>,
  toDraft: (object: T) => D,
  fieldsOf: (start: D, theirs: D, mine: D) => ConflictField<D>[],
) {
  const [start, setStart] = useState(() => toDraft(object));
  const [draft, setDraft] = useState(start);
  const [base, setBase] = useState(object.revision);
  const [conflicts, setConflicts] = useState<Conflict<D>[]>([]);
  const mutation = useMutation({
    mutationFn: (change: (body: I) => I) => put(ifMatch(base), change(input(object))),
  });
  const reloading = useMutation({
    mutationFn: fetch,
    onSuccess: (fresh) => {
      const theirs = toDraft(fresh);
      let next = draft;
      const found = fieldsOf(start, theirs, draft)
        .filter((f) => !same(f.get(theirs), f.get(start)) && !same(f.get(draft), f.get(theirs)))
        .map((field): Conflict<D> => {
          const both = !same(field.get(draft), field.get(start));
          if (!both) next = field.put(next, theirs);
          return { field, both, mine: draft, theirs, pick: both ? undefined : "theirs" };
        });
      setBase(fresh.revision);
      setStart(theirs);
      setDraft(next);
      setConflicts(found);
      mutation.reset();
    },
    onError: (error) => toast.danger(errorMessage(error)),
  });
  const stale = isStale(mutation.error);

  const pick = (key: string, choice: Pick) => {
    const conflict = conflicts.find((c) => c.field.key === key);
    if (!conflict) return;
    setDraft((d) => conflict.field.put(d, choice === "theirs" ? conflict.theirs : conflict.mine));
    setConflicts((all) => all.map((c) => (c === conflict ? { ...c, pick: choice } : c)));
  };

  return {
    what,
    draft,
    setDraft,
    /** Where this edit started: the object when the editor opened, or as last reloaded. */
    start,
    /** Saves, then runs `saved`. A refusal shows in the form. */
    save: (change: (input: I) => I, message: string, saved: () => void) =>
      mutation.mutate(change, {
        onSuccess: () => {
          toast.success(message);
          saved();
        },
      }),
    saving: mutation.isPending,
    error: mutation.error && !stale ? refusal(mutation.error) : undefined,
    /** The object changed meanwhile, so nothing can be saved until it's reloaded. */
    stale,
    reload: () => reloading.mutate(),
    reloading: reloading.isPending,
    conflicts,
    /** What the other save did to the field `key`, when it's asked about. */
    clash: (key: string): FieldClash | undefined => {
      const conflict = conflicts.find((c) => c.field.key === key);
      if (!conflict) return undefined;
      return {
        theirs: conflict.field.show(conflict.theirs),
        mono: conflict.field.mono,
        onlyTheirs: !conflict.both,
        value: conflict.pick,
        onValueChange: (choice) => pick(key, choice),
      };
    },
  };
}

/** `useEdit` for one of a Release's cards. */
export function useCardEdit<D>(
  release: Release,
  toDraft: (release: Release) => D,
  fieldsOf: (start: D, theirs: D, mine: D) => ConflictField<D>[],
) {
  const queryClient = useQueryClient();
  const path = { id: release.id };
  return useEdit<Release, ReleaseInputWritable, D>(
    {
      what: "Release",
      object: release,
      fetch: () => queryClient.fetchQuery({ ...getReleaseOptions({ path }), staleTime: 0 }),
      input: releaseInput,
      put: async (headers, body) => {
        const { data } = await replaceRelease({ path, headers, body, throwOnError: true });
        keepAnswer(queryClient, getReleaseQueryKey({ path }), data);
      },
    },
    toDraft,
    fieldsOf,
  );
}

/** The form of a card being edited, over its `useEdit`. */
export function CardForm({
  title,
  edit,
  dirty,
  problem,
  onSave,
  children,
}: {
  /** What was saved elsewhere, such as "Details". */
  title: string;
  edit: {
    what: string;
    saving: boolean;
    error: ReactNode;
    stale: boolean;
    reload: () => void;
    reloading: boolean;
    conflicts: readonly unknown[];
  };
  dirty: boolean;
  /** What stops the save that no field says itself. */
  problem?: ReactNode;
  onSave: () => void;
  children: ReactNode;
}) {
  const error = problem ?? edit.error;
  const asked = edit.conflicts.length;
  return (
    <EditForm
      dirty={dirty}
      hold={edit.stale}
      busy={edit.saving}
      onSubmit={onSave}
      notice={error ? <Notice tone="danger">{error}</Notice> : undefined}
    >
      {edit.stale ? (
        <Notice
          tone="warning"
          title={`This ${edit.what} was saved elsewhere while you were editing`}
          actions={
            <Button icon="retry" busy={edit.reloading} onClick={edit.reload}>
              Reload
            </Button>
          }
        >
          Reload to see what changed. Your draft stays.
        </Notice>
      ) : asked > 0 ? (
        <Notice tone="warning" title={`${title} was saved elsewhere`}>
          {asked === 1 ? "1 field differs" : `${asked} fields differ`} from what you started with. Pick for each one;
          nothing is saved until you do.
        </Notice>
      ) : null}
      {children}
    </EditForm>
  );
}

/** `list` with the one at `from` at `to`. */
export function moved<T>(list: readonly T[], from: number, to: number): T[] {
  const copy = [...list];
  copy.splice(to, 0, ...copy.splice(from, 1));
  return copy;
}
