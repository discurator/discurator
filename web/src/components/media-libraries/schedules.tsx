// A Media library's schedules (#504, #740): the Scheduling card in its
// settings, the line on its page saying what is scheduled and when it next
// runs, the status bar's tasks for what a scheduled Scan or verify found,
// and the words for them. The times are the server's: the hour a schedule
// runs at is in its time zone, and the next run is shown in the User's.

import { Field, FieldGroup, FieldPair, Select, Stack, Text } from "kumimono";

import type { ReactNode } from "react";

import type { MediaLibrary, ScanSchedule, VerifySchedule, Weekday } from "@/client";
import { useCollections } from "@/lib/catalogue";
import { clock, hour, shortDay } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";

export const weekdays: Weekday[] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];

const weekdayNames: Record<Weekday, string> = {
  monday: "Monday",
  tuesday: "Tuesday",
  wednesday: "Wednesday",
  thursday: "Thursday",
  friday: "Friday",
  saturday: "Saturday",
  sunday: "Sunday",
};

/** The hour a schedule runs at unless it says otherwise. */
export const DEFAULT_HOUR = 3;

/** A schedule's settings alone, as a save sends them: without who set it, when, and when it next runs. */
export function scanSettings(schedule: ScanSchedule | null | undefined): ScanSchedule | null {
  if (!schedule) return null;
  return {
    every: schedule.every,
    ...(schedule.every === "weekly" ? { weekday: schedule.weekday ?? "sunday" } : {}),
    hour: schedule.hour ?? DEFAULT_HOUR,
    collection_id: schedule.collection_id ?? null,
  };
}

export function verifySettings(schedule: VerifySchedule | null | undefined): VerifySchedule | null {
  if (!schedule) return null;
  return {
    every: schedule.every,
    ...(schedule.every === "weekly" ? { weekday: schedule.weekday ?? "sunday" } : { day: schedule.day ?? 1 }),
    hour: schedule.hour ?? DEFAULT_HOUR,
  };
}

function hourText(scheduled: number | undefined): string {
  return hour(scheduled ?? DEFAULT_HOUR);
}

function ordinal(day: number): string {
  const tens = day % 100;
  if (tens >= 11 && tens <= 13) return `${day}th`;
  return `${day}${{ 1: "st", 2: "nd", 3: "rd" }[day % 10] ?? "th"}`;
}

/** "daily at 03:00", "Sundays at 03:00", "on the 1st of each month at 03:00". */
export function scheduleText(schedule: ScanSchedule | VerifySchedule): string {
  const at = `at ${hourText(schedule.hour)}`;
  if (schedule.every === "daily") return `daily ${at}`;
  if (schedule.every === "weekly") return `${weekdayNames[schedule.weekday ?? "sunday"]}s ${at}`;
  const day = (schedule as VerifySchedule).day ?? 1;
  return `on the ${ordinal(day)} of each month ${at}`;
}

/** When a schedule next runs, in the User's time zone: "Fri 27 Nov, 03:00". */
export function nextText(next: string | null | undefined): string | undefined {
  if (!next) return undefined;
  return `${shortDay(next, { weekday: true })}, ${clock(next)}`;
}

/** What a library has scheduled, for its page: "Scans daily at 03:00 · next Fri 27 Nov, 03:00". */
export function scheduledLines(library: MediaLibrary): string[] {
  const lines: string[] = [];
  const scan = library.scan_schedule;
  if (scan) {
    const next = nextText(scan.next_at);
    lines.push(`Scans ${scheduleText(scan)}${next ? ` · next ${next}` : ""}`);
  }
  const verify = library.verify_schedule;
  if (verify) {
    const next = nextText(verify.next_at);
    lines.push(`Verifies ${scheduleText(verify)}${next ? ` · next ${next}` : ""}`);
  }
  return lines;
}

const off = "off";

/** The Collections a Scan may propose new Digital Copies in, or none. */
export function useScanCollections(none: string) {
  const collections = useCollections();
  const { nameOf } = useUserNames();
  return [
    ...(collections.data ?? []).map((c) => ({ value: String(c.id), label: c.name, detail: nameOf(c.owner) })),
    { value: none, label: "None: Holdings only" },
  ];
}

function HourField({ value, onChange }: { value: number | undefined; onChange: (hour: number) => void }) {
  return (
    <Field label="Hour">
      <Select
        value={String(value ?? DEFAULT_HOUR)}
        onValueChange={(v) => onChange(Number(v))}
        options={Array.from({ length: 24 }, (_, hour) => ({ value: String(hour), label: hourText(hour) }))}
      />
    </Field>
  );
}

function WeekdayField({ value, onChange }: { value: Weekday | null | undefined; onChange: (day: Weekday) => void }) {
  return (
    <Field label="Day of the week">
      <Select
        value={value ?? "sunday"}
        onValueChange={(v) => onChange(v as Weekday)}
        options={weekdays.map((day) => ({ value: day, label: weekdayNames[day] }))}
      />
    </Field>
  );
}

/**
 * The Scheduling card's fields: a Scan schedule (off, daily, weekly on a
 * day) with its Collection, and a Verify schedule (off, weekly on a day,
 * monthly on a day of the month), each at an hour of the server's time.
 */
export function ScheduleFields({
  scan,
  verify,
  onScan,
  onVerify,
  library,
}: {
  scan: ScanSchedule | null;
  verify: VerifySchedule | null;
  onScan: (schedule: ScanSchedule | null) => void;
  onVerify: (schedule: VerifySchedule | null) => void;
  library?: MediaLibrary;
}) {
  const collections = useCollections();
  const scanCollections = useScanCollections(off);
  const savedScanNext = library?.scan_schedule ? nextText(library.scan_schedule.next_at) : undefined;
  const savedVerifyNext = library?.verify_schedule ? nextText(library.verify_schedule.next_at) : undefined;
  return (
    <Stack>
      <Text size="small" muted>
        Hours are the server's time. A run whose Agent is offline waits for it, and the times missed meanwhile make
        one run.
      </Text>
      <FieldGroup title="Scan schedule" question>
        <Field label="Scan">
          <Select
            value={scan?.every ?? off}
            onValueChange={(v) =>
              onScan(
                v === off
                  ? null
                  : scanSettings({
                      ...(scan ?? { hour: DEFAULT_HOUR, collection_id: collections.data?.[0]?.id ?? null }),
                      every: v as ScanSchedule["every"],
                    }),
              )
            }
            options={[
              { value: off, label: "Off" },
              { value: "daily", label: "Daily" },
              { value: "weekly", label: "Weekly" },
            ]}
          />
        </Field>
        {scan && (
          <>
            <FieldPair>
              {scan.every === "weekly" && (
                <WeekdayField value={scan.weekday} onChange={(weekday) => onScan({ ...scan, weekday })} />
              )}
              <HourField value={scan.hour} onChange={(hour) => onScan({ ...scan, hour })} />
            </FieldPair>
            <Field
              label="New Digital Copies go to"
              hint={`Its Found albums wait in Scan review, and Administrators are told.${
                savedScanNext ? ` Next run: ${savedScanNext}.` : ""
              }`}
            >
              <Select
                value={scan.collection_id == null ? off : String(scan.collection_id)}
                onValueChange={(v) => onScan({ ...scan, collection_id: v === off ? null : Number(v) })}
                options={scanCollections}
              />
            </Field>
          </>
        )}
      </FieldGroup>
      <FieldGroup title="Verify schedule" question>
        <VerifyFields verify={verify} onVerify={onVerify}>
          Damaged or missing files are told to Administrators.
          {savedVerifyNext && ` Next run: ${savedVerifyNext}.`}
        </VerifyFields>
      </FieldGroup>
    </Stack>
  );
}

/** The Verify schedule's own fields: how often, on which day and at which hour. `children` says what becomes of what it finds. */
export function VerifyFields({
  verify,
  onVerify,
  children,
}: {
  verify: VerifySchedule | null;
  onVerify: (schedule: VerifySchedule | null) => void;
  children: ReactNode;
}) {
  return (
    <>
      <Field label="Verify every Holding">
        <Select
          value={verify?.every ?? off}
          onValueChange={(v) =>
            onVerify(
              v === off
                ? null
                : verifySettings({ ...(verify ?? { hour: DEFAULT_HOUR }), every: v as VerifySchedule["every"] }),
            )
          }
          options={[
            { value: off, label: "Off" },
            { value: "weekly", label: "Weekly" },
            { value: "monthly", label: "Monthly" },
          ]}
        />
      </Field>
      {verify && (
        <>
          <FieldPair>
            {verify.every === "weekly" ? (
              <WeekdayField value={verify.weekday} onChange={(weekday) => onVerify({ ...verify, weekday })} />
            ) : (
              <Field
                label="Day of the month"
                hint={(verify.day ?? 1) > 28 && "A month without that day runs on its last."}
              >
                <Select
                  value={String(verify.day ?? 1)}
                  onValueChange={(v) => onVerify({ ...verify, day: Number(v) })}
                  options={Array.from({ length: 31 }, (_, i) => ({
                    value: String(i + 1),
                    label: `On the ${ordinal(i + 1)}`,
                  }))}
                />
              </Field>
            )}
            <HourField value={verify.hour} onChange={(hour) => onVerify({ ...verify, hour })} />
          </FieldPair>
          <Text size="small" muted>
            {children}
          </Text>
        </>
      )}
    </>
  );
}
