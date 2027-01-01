// An Agent's Drives: model, device, read offset (looked up, overridden or
// unknown), read speed and presence, with a dialog to name one, override
// its offset or change its read settings, which shows its usual read rates,
// and what the native engine detected about it, with its two overrides and
// Detect again (#817).

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Dialog,
  Fact,
  Facts,
  Field,
  FieldGroup,
  FieldPair,
  Form,
  IconButton,
  ItemRow,
  ItemRows,
  Notice,
  Presence,
  RadioGroup,
  Row,
  Stack,
  Text,
  TextField,
} from "kumimono";
import { Disc3, Settings } from "lucide-react";
import { useId, useState } from "react";

import type { C2Mode, CacheMode, DetectedFeatures, Drive, DriveUpdate, ReadRates } from "@/client";
import {
  detectDriveMutation,
  getDriveOffsetListOptions,
  getDriveReadRatesOptions,
  listAgentDrivesQueryKey,
  listRipSessionsOptions,
  updateDriveMutation,
} from "@/client/@tanstack/react-query.gen";
import { day, errorMessage } from "@/lib/format";

/** "+6", "0", "-12". */
function signed(offset: number): string {
  return offset > 0 ? `+${offset}` : String(offset);
}

export function driveName(drive: Drive): string {
  return drive.name ?? `${drive.vendor} ${drive.model}`.trim();
}

/** 4 → "4", 2.5 → "2.5", 7.23 → "7.2". */
function trimmed(times: number): string {
  return String(Math.round(times * 10) / 10);
}

/** A sector as minutes and seconds into the disc: 22500 → "5:00". */
function position(sector: number): string {
  const seconds = Math.floor(sector / 75);
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

/** The speeds the Agent can ask for, as the server takes them. */
function speedValid(text: string): boolean {
  const speed = text.trim().toLowerCase();
  if (["none", "full", "max", "drive"].includes(speed)) return true;
  const match = /^([1-9]\d{0,2})x?$/.exec(speed);
  return !!match && Number(match[1]) <= 370;
}

/** An empty field as null, else a number (NaN when it isn't one). */
function optionalNumber(text: string): number | null {
  return text.trim() === "" ? null : Number(text.trim().replace(/[x×%]$/i, ""));
}

/**
 * A Drive's settings dialog. Each opening is a dialog of its own (`key`), so
 * its draft starts afresh, and the one that's closing keeps its words.
 */
export function useDriveSettings() {
  const [editing, setEditing] = useState<{ drive: Drive; key: number }>();
  const [open, setOpen] = useState(false);
  return {
    edit: (drive: Drive) => {
      setEditing((was) => ({ drive, key: (was?.key ?? 0) + 1 }));
      setOpen(true);
    },
    dialog: editing && (
      <EditDriveDialog key={editing.key} drive={editing.drive} open={open} onClose={() => setOpen(false)} />
    ),
  };
}

/** A cog that opens a Drive's settings, for an Administrator. */
export function DriveSettingsButton({ drive }: { drive: Drive }) {
  const { edit, dialog } = useDriveSettings();
  return (
    <>
      <IconButton size="sm" icon={Settings} label={`${driveName(drive)} settings`} onClick={() => edit(drive)} />
      {dialog}
    </>
  );
}

/** `editable` (an Administrator's view) adds a Settings button to each row. */
export function DriveRows({ label, drives, editable }: { label: string; drives: Drive[]; editable: boolean }) {
  const { edit, dialog } = useDriveSettings();
  return (
    <>
      <ItemRows label={label}>
        {drives.map((drive) => {
          const model = `${drive.vendor} ${drive.model}`;
          return (
            <ItemRow
              key={drive.id}
              icon={Disc3}
              title={driveName(drive)}
              badges={drive.offset == null && <Badge tone="warning">Read offset unknown</Badge>}
              description={[drive.name && model, drive.device, drive.port].filter(Boolean).join(" · ")}
              status={
                <Presence online={drive.present}>
                  {drive.present ? "Present" : `Absent since ${day(drive.last_seen_at)}`}
                </Presence>
              }
              action={editable ? { label: "Settings", icon: "settings", onSelect: () => edit(drive) } : undefined}
            >
              {[offsetLine(drive), `Read speed ${drive.read_speed}`].filter(Boolean).join(" · ")}
            </ItemRow>
          );
        })}
      </ItemRows>
      {dialog}
    </>
  );
}

/** "Read offset +6", "Read offset +32, set by hand", or nothing while it's unknown. */
function offsetLine(drive: Drive): string | undefined {
  if (drive.offset == null) return undefined;
  return `Read offset ${signed(drive.offset)}${drive.offset_source === "overridden" ? ", set by hand" : ""}`;
}

function EditDriveDialog({ drive, open, onClose }: { drive: Drive; open: boolean; onClose: () => void }) {
  const form = useId();
  const [name, setName] = useState<string>();
  const [offset, setOffset] = useState<string>();
  const [speed, setSpeed] = useState<string>();
  const [percent, setPercent] = useState<string>();
  const [times, setTimes] = useState<string>();
  const [cacheMode, setCacheMode] = useState<CacheMode>();
  const [cacheKib, setCacheKib] = useState<string>();
  const [c2, setC2] = useState<C2Mode>();
  const queryClient = useQueryClient();
  const update = useMutation({
    ...updateDriveMutation(),
    onSuccess: (saved) => {
      // What the save answered is what's saved: the list shows it at once,
      // so Edit opened again before the refetch answers starts from it (#902).
      const drives = listAgentDrivesQueryKey({ path: { id: saved.agent_id } });
      queryClient.setQueryData<Drive[]>(drives, (list) => list?.map((d) => (d.id === saved.id ? saved : d)));
      void queryClient.invalidateQueries({ queryKey: drives });
      onClose();
    },
  });
  const lookedUp = drive.looked_up_offset;
  // Says why the offset isn't known: the list hasn't been fetched, or doesn't have the Drive.
  const offsets = useQuery({ ...getDriveOffsetListOptions(), enabled: open && lookedUp == null });
  const nameValue = name ?? drive.name ?? "";
  const offsetValue = offset ?? (drive.offset_override == null ? "" : String(drive.offset_override));
  const parsed = offsetValue.trim() === "" ? null : Number(offsetValue.trim().replace(/^\+/, ""));
  const offsetValid = parsed === null || (Number.isInteger(parsed) && Math.abs(parsed) <= 10000);
  const speedValue = speed ?? drive.read_speed;
  const percentValue = percent ?? (drive.slow_below_percent == null ? "" : String(drive.slow_below_percent));
  const timesValue = times ?? (drive.slow_below_times == null ? "" : String(drive.slow_below_times));
  const newPercent = optionalNumber(percentValue);
  const newTimes = optionalNumber(timesValue);
  const percentValid = newPercent === null || (Number.isInteger(newPercent) && newPercent >= 1 && newPercent <= 100);
  const timesValid = newTimes === null || (Number.isFinite(newTimes) && newTimes > 0 && newTimes <= 370);
  const cacheModeValue = cacheMode ?? drive.cache.mode;
  const cacheKibValue = cacheKib ?? (drive.cache.kib == null ? "" : String(drive.cache.kib));
  const newCacheKib = optionalNumber(cacheKibValue);
  const cacheValid =
    cacheModeValue !== "size" ||
    (newCacheKib !== null && Number.isInteger(newCacheKib) && newCacheKib >= 1 && newCacheKib <= 1048576);
  const c2Value = c2 ?? drive.c2;
  const valid = offsetValid && speedValid(speedValue) && percentValid && timesValid && cacheValid;
  const save = () => {
    if (!valid) return;
    // Only what this dialog changed: a field it sent unchanged would
    // put back what it opened with over someone else's change (#283).
    const body: DriveUpdate = {};
    const newName = nameValue.trim() || null;
    if (name !== undefined && newName !== (drive.name ?? null)) body.name = newName;
    if (offset !== undefined && parsed !== (drive.offset_override ?? null)) body.offset_override = parsed;
    const newSpeed = speedValue.trim().toLowerCase().replace(/x$/, "");
    if (speed !== undefined && newSpeed !== drive.read_speed) body.read_speed = newSpeed;
    if (percent !== undefined && newPercent !== (drive.slow_below_percent ?? null)) body.slow_below_percent = newPercent;
    if (times !== undefined && newTimes !== (drive.slow_below_times ?? null)) body.slow_below_times = newTimes;
    if (cacheMode !== undefined || cacheKib !== undefined) {
      const kib = cacheModeValue === "size" ? (newCacheKib ?? undefined) : undefined;
      if (cacheModeValue !== drive.cache.mode || (kib ?? null) !== (drive.cache.kib ?? null))
        body.cache = { mode: cacheModeValue, ...(kib === undefined ? {} : { kib }) };
    }
    if (c2 !== undefined && c2 !== drive.c2) body.c2 = c2;
    if (Object.keys(body).length === 0) return onClose();
    update.mutate({ path: { id: drive.id }, body });
  };
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && onClose()}
      title={driveName(drive)}
      description={[`${drive.vendor} ${drive.model}`, drive.serial].filter(Boolean).join(" · ")}
      notice={update.isError ? <Notice tone="danger">{errorMessage(update.error)}</Notice> : undefined}
      action={
        <Button icon="check" variant="primary" type="submit" form={form} disabled={!valid} busy={update.isPending}>
          Save
        </Button>
      }
    >
      <Form id={form} onSubmit={save}>
        <Field label="Name" optional>
          <TextField value={nameValue} maxLength={100} placeholder="Top bay" onValueChange={setName} />
        </Field>
        <Field
          label={lookedUp == null ? "Read offset" : "Read offset override"}
          optional={lookedUp != null}
          error={offsetValid ? undefined : "A whole number of samples, from -10000 to +10000."}
          warning={lookedUp == null && parsed === null ? "This Drive can't rip until its read offset is set." : undefined}
          live
          hint={
            lookedUp != null
              ? `Empty uses AccurateRip's ${signed(lookedUp)}. Override it only if you've measured it: a wrong offset makes every Rip fail AccurateRip.`
              : offsets.data && !offsets.data.list
                ? "AccurateRip's list of drives has the offset of most. Fetch it on Agents and Drives, or set the offset you've measured here."
                : "AccurateRip's list doesn't have this Drive. Set the offset you've measured: a wrong one makes every Rip fail AccurateRip."
          }
        >
          <TextField
            mono
            value={offsetValue}
            inputMode="numeric"
            unit="samples"
            placeholder={lookedUp == null ? undefined : signed(lookedUp)}
            onValueChange={setOffset}
          />
        </Field>
        <FieldGroup title="Reading">
          <Field
            label="Read speed"
            error={speedValid(speedValue) ? undefined : "max, drive, full, none, or a speed from 1 to 370."}
            live
            hint="Asked of the drive before every pass: max (the default), drive (the fastest it says it reads), full, none, or times 1×, such as 24."
          >
            <TextField mono value={speedValue} onValueChange={setSpeed} />
          </Field>
          <FieldPair>
            <Field
              label="Slow under, of its usual"
              optional
              error={percentValid ? undefined : "A whole percent, from 1 to 100."}
              live
            >
              <TextField
                mono
                value={percentValue}
                inputMode="numeric"
                unit="%"
                placeholder="off"
                onValueChange={setPercent}
              />
            </Field>
            <Field
              label="Slow under, without history"
              optional
              error={timesValid ? undefined : "A speed up to 370."}
              live
            >
              <TextField
                mono
                value={timesValue}
                inputMode="decimal"
                unit="×"
                placeholder="off"
                onValueChange={setTimes}
              />
            </Field>
          </FieldPair>
          <Text size="small" muted>
            A pass reading clean audio slower than this asks the drive for its speed again. Where the Drive has its
            usual rate from its Rips, the limit is that percent of it; elsewhere it is the lower limit at the start of
            the disc, higher further out. Empty turns either off. A slow Rip is still a correct one.
          </Text>
          <UsualRates driveId={drive.id} />
        </FieldGroup>
        <FieldGroup title="Native engine">
          <Features features={drive.features} />
          <RadioGroup
            label="Cache"
            value={cacheModeValue}
            onValueChange={(value) => setCacheMode(value as CacheMode)}
            options={[
              { value: "detect", label: "Detect" },
              { value: "none", label: "Doesn't cache" },
              {
                value: "size",
                label: "Caches",
                fields: (
                  <Field
                    label="Cache size"
                    error={
                      cacheValid || !cacheKibValue.trim() ? undefined : "A whole number of KiB, from 1 to 1048576."
                    }
                    live
                  >
                    <TextField
                      mono
                      value={cacheKibValue}
                      inputMode="numeric"
                      unit="KiB"
                      placeholder="4096"
                      onValueChange={setCacheKib}
                    />
                  </Field>
                ),
              },
            ]}
          />
          <RadioGroup
            label="C2 pointers"
            inline
            value={c2Value}
            onValueChange={(value) => setC2(value as C2Mode)}
            options={[
              { value: "detect", label: "Detect" },
              { value: "off", label: "Don't use" },
            ]}
            hint="The native engine detects these on the Drive's first Rip with it, and again when its model or firmware changes. A cache set by hand is always defeated by reading elsewhere; C2 pointers are only ever a hint."
          />
          <DetectAgain drive={drive} />
        </FieldGroup>
      </Form>
    </Dialog>
  );
}

/** "about 4096 KiB, FUA empties it", "none", "not sure": a detected cache. */
function cacheText(cache: NonNullable<DetectedFeatures["cache"]>): string {
  if (!cache.sure) return "not sure (taken as 4096 KiB)";
  if (!cache.caches) return "none";
  return `about ${cache.kib} KiB, ${cache.fua_empties ? "FUA empties it" : "FUA doesn't empty it"}`;
}

/** What the native engine last detected about a Drive. */
function Features({ features }: { features: DetectedFeatures | null | undefined }) {
  if (!features) {
    return (
      <Text size="small" muted>
        Not detected yet: the native engine detects these on the Drive's first Rip with it.
      </Text>
    );
  }
  const yes = (value: boolean | null | undefined) => (value == null ? "unknown" : value ? "yes" : "no");
  const c2 = features.c2;
  const rows: [string, string][] = [
    ["Accurate stream", yes(features.accurate_stream)],
    [
      "C2 pointers",
      c2 == null
        ? "unknown"
        : !c2.supported
          ? "none"
          : c2.layout === "subchannel_first"
            ? "yes, after the subchannel"
            : c2.layout === "c2_first"
              ? "yes, before the subchannel"
              : "yes",
    ],
    ["Cache", features.cache ? cacheText(features.cache) : "unknown"],
  ];
  if (features.overread) {
    const { lead_in, lead_out } = features.overread;
    rows.push([
      "Overread",
      lead_in && lead_out ? "lead-in and lead-out" : lead_in ? "lead-in" : lead_out ? "lead-out" : "no",
    ]);
  }
  return (
    <Stack gap="related">
      <Facts>
        {rows.map(([label, value]) => (
          <Fact key={label} label={label}>
            {value}
          </Fact>
        ))}
      </Facts>
      <Text size="small" muted>
        Detected {day(features.detected_at)} with {features.engine} {features.engine_version}, firmware{" "}
        {features.firmware}
      </Text>
    </Stack>
  );
}

/** Detect again: only with a disc in, and not while the Drive rips. */
function DetectAgain({ drive }: { drive: Drive }) {
  // As it is now, not as an earlier open of the dialog left it: whether a
  // disc is in decides the button (#887).
  const sessions = useQuery({ ...listRipSessionsOptions(), refetchOnMount: "always" });
  const queryClient = useQueryClient();
  const detect = useMutation({
    ...detectDriveMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: [{ _id: "listAgentDrives", path: { id: drive.agent_id } }] });
    },
  });
  const session = sessions.data?.find((session) => session.drive_id === drive.id);
  const ripping = session?.state === "ripping";
  const why = !drive.present
    ? "The Drive isn't connected."
    : ripping
      ? "The Drive is ripping."
      : !session
        ? "Put a disc in to detect again."
        : null;
  return (
    <Stack gap="related">
      <Row>
        <Button
          icon="retry"
          disabled={why !== null}
          busy={detect.isPending}
          onClick={() => detect.mutate({ path: { id: drive.id } })}
        >
          Detect again
        </Button>
        {(why || detect.isSuccess) && (
          <Text size="small" muted>
            {why ?? "Detected."}
          </Text>
        )}
      </Row>
      {detect.isError && <Notice tone="danger">{errorMessage(detect.error)}</Notice>}
    </Stack>
  );
}

/** The Drive's read rates by band of the disc, from its latest Rips. */
function UsualRates({ driveId }: { driveId: number }) {
  const rates = useQuery(getDriveReadRatesOptions({ path: { id: driveId } }));
  if (rates.isPending) return null;
  if (rates.isError) return <Notice tone="danger">{errorMessage(rates.error)}</Notice>;
  return <UsualRatesList rates={rates.data} />;
}

function UsualRatesList({ rates }: { rates: ReadRates }) {
  if (rates.bands.length === 0) {
    return (
      <Text size="small" muted>
        No Rip has measured this Drive's read rates yet, so passes are judged by the lower limit.
      </Text>
    );
  }
  return (
    <Stack gap="related">
      <Stack gap="title">
        <Text strong>Usual read rates</Text>
        <Text size="small" muted>
          From {rates.rips} {rates.rips === 1 ? "Rip" : "Rips"}; a band needs {rates.min_rips}.
        </Text>
      </Stack>
      <Facts>
        {rates.bands.map((band) => (
          <Fact key={band.start_sector} label={`${position(band.start_sector)}–${position(band.end_sector)}`}>
            {trimmed(band.times)}× ·{" "}
            {band.usual
              ? `${band.rips} ${band.rips === 1 ? "Rip" : "Rips"}`
              : `${band.rips} of ${rates.min_rips} Rips: not yet`}
          </Fact>
        ))}
      </Facts>
    </Stack>
  );
}
