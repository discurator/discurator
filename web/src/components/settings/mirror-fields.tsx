// The fields only a Mirror has, in the form that makes one and in its
// settings (#1200; design: "New Media library · A Mirror of another" and
// "Its settings"): how fast and when it may copy, how long it keeps what its
// source removes, and when it's verified.

import { CheckboxField, Field, FieldPair, NumberField, Select, Stack, Text } from "kumimono";

import type { CopyingHours, VerifySchedule } from "@/client";
import { count, hoursADay } from "@/components/media-libraries/mirrors";
import { VerifyFields } from "@/components/media-libraries/schedules";
import { bytes, hour } from "@/lib/format";

/** The limits a highest speed has (`following/speed.rs`), and what turning it on starts from. */
const SPEED = { min: 2, max: 10_000, first: 20 };

/** The night: what turning the hours on starts from. */
const NIGHT: CopyingHours = { from: 22, to: 6 };

/** The trash's days when a Mirror is made. */
export const MIRROR_TRASH_DAYS = 30;

export type Copying = { max_mbit_per_second: number | null; copying_hours: CopyingHours | null };

const DAY = 24 * 3600;

/** "6 days", "5 hours": how long `seconds` is, to a round number. */
function long(seconds: number): string {
  if (seconds >= 2 * DAY) return count(Math.round(seconds / DAY), "day");
  if (seconds >= 2 * 3600) return count(Math.round(seconds / 3600), "hour");
  return count(Math.max(1, Math.round(seconds / 60)), "minute");
}

const hours = Array.from({ length: 24 }, (_, at) => ({ value: String(at), label: hour(at) }));

/**
 * A highest speed and the hours it may copy in, for a Mirror on another
 * Agent. `first` is the size of its first copy, to say how long that takes.
 */
export function CopyingFields({
  value,
  onChange,
  first,
}: {
  value: Copying;
  onChange: (value: Copying) => void;
  first?: number;
}) {
  const { max_mbit_per_second: speed, copying_hours: open } = value;
  const seconds = first && speed ? (first * 8) / (speed * 1_000_000) : undefined;
  const openHours = open && hoursADay(open);
  const night = open && open.from > open.to;
  const nights = seconds && openHours ? Math.max(1, Math.ceil(seconds / (openHours * 3600))) : undefined;
  return (
    <>
      <CheckboxField
        label="Limit its speed"
        description={speed == null ? "Off: it copies as fast as the line allows." : undefined}
        checked={speed != null}
        onCheckedChange={(on) => onChange({ ...value, max_mbit_per_second: on ? SPEED.first : null })}
        fields={
          <Field
            label="Highest speed"
            hint={first && seconds ? `The first copy, ${bytes(first)}, takes about ${long(seconds)} at this speed.` : undefined}
          >
            <NumberField
              value={speed ?? SPEED.first}
              min={SPEED.min}
              max={SPEED.max}
              unit="Mbit/s"
              onValueChange={(mbit) => onChange({ ...value, max_mbit_per_second: mbit ?? SPEED.min })}
            />
          </Field>
        }
      />
      <CheckboxField
        label="Only copy at certain hours"
        description={open == null ? "Off: it copies at any time." : undefined}
        checked={open != null}
        onCheckedChange={(on) => onChange({ ...value, copying_hours: on ? NIGHT : null })}
        fields={
          open && (
            <Stack gap="related">
              <FieldPair>
                <Field label="From">
                  <Select
                    value={String(open.from)}
                    onValueChange={(from) => onChange({ ...value, copying_hours: { ...open, from: Number(from) } })}
                    options={hours}
                  />
                </Field>
                <Field label="To" error={open.from === open.to ? "Pick another hour than it starts at." : undefined} live>
                  <Select
                    value={String(open.to)}
                    onValueChange={(to) => onChange({ ...value, copying_hours: { ...open, to: Number(to) } })}
                    options={hours}
                  />
                </Field>
              </FieldPair>
              <Text size="small" muted>
                The server's time.{" "}
                {nights &&
                  `With ${openHours === 1 ? "this 1 hour" : `these ${openHours} hours`} a ${night ? "night" : "day"}, the first copy takes about ${count(nights, night ? "night" : "day")}. `}
                Renames and removals send no files, so they aren't held back.
              </Text>
            </Stack>
          )
        }
      />
    </>
  );
}

/** How long its trash keeps what its source removed; a Mirror always empties it by itself. */
export function KeepForField({
  from,
  value,
  onChange,
}: {
  from: string;
  value: number | null;
  onChange: (days: number) => void;
}) {
  return (
    <Field
      label={`Keep what ${from} removes for`}
      hint="This is how long you have to notice a mistake and restore it."
    >
      <NumberField
        value={value ?? MIRROR_TRASH_DAYS}
        min={1}
        max={3650}
        unit="days"
        onValueChange={(days) => onChange(days ?? 1)}
      />
    </Field>
  );
}

export function MirrorVerifyFields({
  from,
  value,
  onChange,
}: {
  from: string;
  value: VerifySchedule | null;
  onChange: (schedule: VerifySchedule | null) => void;
}) {
  return (
    <VerifyFields verify={value} onVerify={onChange}>
      Files found damaged or missing are copied again from {from}. Administrators are only told about those it couldn't repair.
    </VerifyFields>
  );
}
