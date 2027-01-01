// A Disc's Pressing details in the Copy Sheet (#875, #865; the 1.6 canvas's
// "The Copy Sheet and Add"): its matrix/runout and SID codes as read off it,
// with the linked Discogs release's identifiers, those its saved details
// agree with in green (`GET /api/releases/{id}/pressings?copy_id=`, which
// says which agree). When a Disc's details agree with none, a note says the
// Copy is likely another pressing, and offers a Discogs search.

import {
  Button,
  Disclosure,
  Fact,
  Facts,
  Field,
  FieldPair,
  Notice,
  Stack,
  StatusCell,
  Subheading,
  Text,
  TextArea,
  TextField,
  WebLink,
} from "kumimono";
import { Search } from "lucide-react";

import type { DiscPressing, Pressings, PressingKind } from "@/client";

import type { Pressing } from "./input";

const kindNames: Record<PressingKind, string> = {
  matrix: "Matrix / Runout",
  mastering_sid: "Mastering SID Code",
  mould_sid: "Mould SID Code",
};

/** Whether the Disc has any details saved, which is what agreeing is worked out from. */
function hasDetails(disc: DiscPressing | undefined): boolean {
  return !!(disc?.matrix || disc?.mastering_sid || disc?.mould_sid);
}

/** How a Disc stands against the Discogs release. */
export function Agreement({ pressings, disc }: { pressings: Pressings | undefined; disc: DiscPressing | undefined }) {
  if (!pressings?.discogs_id || pressings.identifiers.length === 0 || !hasDetails(disc)) return null;
  const n = disc!.agrees.length;
  return n === 0 ? (
    <StatusCell tone="warning">None agree</StatusCell>
  ) : (
    <StatusCell tone="success">
      {n} {n === 1 ? "agrees" : "agree"} with Discogs
    </StatusCell>
  );
}

/** Above the Discs: when none of the details typed agree with the Discogs release. */
export function OtherPressing({
  pressings,
  catalogueNumber,
}: {
  pressings: Pressings | undefined;
  catalogueNumber?: string | null;
}) {
  if (!pressings?.discogs_id || pressings.identifiers.length === 0) return null;
  const read = pressings.discs.filter(hasDetails);
  if (read.length === 0 || read.some((disc) => disc.agrees.length > 0)) return null;
  const search = `https://www.discogs.com/search/?q=${encodeURIComponent(catalogueNumber ?? "")}&type=release`;
  return (
    <Notice
      tone="warning"
      data-testid="other-pressing"
      title="None of these agree with the linked Discogs release"
      actions={
        catalogueNumber && (
          <Button icon={Search} link={<WebLink href={search} />}>
            Search Discogs for {catalogueNumber}
          </Button>
        )
      }
    >
      This Copy is likely another pressing of it, such as a reissue or another plant's. Look for that pressing on
      Discogs, and link the Release to it if it is one Release, or add it as a Release of its own.
    </Notice>
  );
}

/** A Disc's details as typed, with the Discogs release's identifiers. */
export function PressingDetails({
  position,
  value,
  onChange,
  pressings,
  disc,
  readOnly,
}: {
  position: number;
  value: Pressing;
  onChange: (value: Pressing) => void;
  pressings: Pressings | undefined;
  disc: DiscPressing | undefined;
  readOnly: boolean;
}) {
  return (
    <Disclosure label={`Disc ${position} Pressing details`}>
      <Stack>
        <Field label="Matrix / runout" hint="As etched in the inner ring; several lines allowed">
          <TextArea
            mono
            maxLength={1000}
            value={value.matrix}
            readOnly={readOnly}
            onValueChange={(matrix) => onChange({ ...value, matrix })}
          />
        </Field>
        <FieldPair>
          <Field label="Mastering SID">
            <TextField
              mono
              maxLength={200}
              placeholder="Not read yet"
              value={value.mastering_sid}
              readOnly={readOnly}
              onValueChange={(mastering_sid) => onChange({ ...value, mastering_sid })}
            />
          </Field>
          <Field label="Mould SID">
            <TextField
              mono
              maxLength={200}
              placeholder="Not read yet"
              value={value.mould_sid}
              readOnly={readOnly}
              onValueChange={(mould_sid) => onChange({ ...value, mould_sid })}
            />
          </Field>
        </FieldPair>
        <Stack gap="related">
          <Subheading>On the Discogs release</Subheading>
          <Identifiers pressings={pressings} agrees={disc?.agrees ?? []} />
        </Stack>
      </Stack>
    </Disclosure>
  );
}

/** The Discogs release's identifiers. `agrees` says which of them the Disc's agree with. */
function Identifiers({ pressings, agrees }: { pressings: Pressings | undefined; agrees: number[] }) {
  if (!pressings) return <Text muted>Loading what Discogs has…</Text>;
  if (!pressings.discogs_id) {
    return (
      <Text muted>
        The Release isn't linked to Discogs, so there's nothing to compare with. What you type here is kept all the same.
      </Text>
    );
  }
  if (pressings.identifiers.length === 0) return <Text muted>The Discogs release lists no matrix or SID codes.</Text>;
  return (
    <Facts>
      {pressings.identifiers.map((identifier, i) => (
        <Fact
          key={i}
          label={[kindNames[identifier.kind], identifier.description].filter(Boolean).join(" · ")}
        >
          <Stack gap="title">
            <Text mono tone={agrees.includes(i) ? "success" : undefined}>
              {identifier.value}
            </Text>
            {agrees.includes(i) && <StatusCell tone="success">Agrees</StatusCell>}
          </Stack>
        </Fact>
      ))}
    </Facts>
  );
}
