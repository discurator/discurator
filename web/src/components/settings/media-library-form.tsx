// A Media library to create or edit: where it is, how it names folders and
// files, which form of each name goes into paths and into tags, covers, and
// its trash. The preview beside it asks the server to name a real Release
// with the settings as typed. A Mirror (#1200) is made here too, and has its
// source's names, tags and covers, so it has settings of its own in their
// place (`mirror-fields.tsx`).

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import {
  Button,
  Card,
  CheckboxField,
  Code,
  Confirm,
  Fact,
  Facts,
  Field,
  FieldGroup,
  FieldPair,
  FilesPreview,
  Form,
  FormFooter,
  LinkTab,
  LinkTabs,
  NarrowPage,
  Notice,
  NumberField,
  PreviewLayout,
  RadioCards,
  Row,
  SectionHeading,
  Select,
  Stack,
  Text,
  TextArea,
  TextField,
  TextLink,
  toast,
  ToneText,
} from "kumimono";
import {
  CalendarClock,
  Eye,
  FolderTree,
  Languages,
  type LucideIcon,
  RefreshCw,
  TextCursorInput,
  Trash2,
} from "lucide-react";
import { type ReactNode, type RefObject, useMemo, useRef, useState } from "react";

import type { Agent, Emptying, MediaLibrary, MediaLibraryInput, Preview, ScanSchedule, VerifySchedule } from "@/client";
import {
  cancelJobMutation,
  createMediaLibraryMutation,
  emptyMediaLibraryTrashMutation,
  executeJobMutation,
  getMediaLibraryOptions,
  getMediaLibraryQueryKey,
  listAgentsOptions,
  replaceMediaLibraryMutation,
} from "@/client/@tanstack/react-query.gen";
import { code } from "@/components/catalogue/facts";
import { useMediaLibraries } from "@/components/jobs/hooks";
import { LeaveGuard } from "@/components/leave-guard";
import { OpenLibrary } from "@/components/media-libraries/library";
import { count, SameMachineNotice, tooOldForMirrors } from "@/components/media-libraries/mirrors";
import { ScheduleFields, scanSettings, verifySettings } from "@/components/media-libraries/schedules";
import {
  type Copying,
  CopyingFields,
  KeepForField,
  MIRROR_TRASH_DAYS,
  MirrorVerifyFields,
} from "@/components/settings/mirror-fields";
import { DeleteLibrary } from "@/components/settings/delete-library";
import { MakeMirror } from "@/components/settings/make-mirror";
import { useNamingPreview } from "@/components/settings/naming-preview";
import { ReleasePicker, usePreviewRelease } from "@/components/settings/release-picker";
import { VariantPreferenceList, withoutOriginal } from "@/components/settings/variant-preferences";
import { StaleNotice } from "@/components/stale-notice";
import { bytes, day, errorMessage, formatNumber } from "@/lib/format";
import { ifMatch, isStale } from "@/lib/revision";

// The schedules are their settings alone (`scanSettings`), so a saved one
// compares equal to the draft.
type Draft = Required<Omit<MediaLibraryInput, "agent_id" | "follows" | "scan_schedule" | "verify_schedule">> & {
  agent_id: number | null;
  scan_schedule: ScanSchedule | null;
  verify_schedule: VerifySchedule | null;
  /** A Mirror's source, `null` until one is picked; left out for a library with its own music. */
  mirror_of?: number | null;
} & Copying;

const defaults: Omit<Draft, "name" | "agent_id" | "root_path"> = {
  folder_pattern: "{album_artist}/<{year} - >{album}",
  medium_pattern: "CD{disc}",
  track_pattern: "{track:02} - {title}",
  path_variants: [],
  tag_variants: [],
  embed_front_cover: true,
  write_cover_sidecar: true,
  trash_retention_days: null,
  excluded_paths: [],
  scan_schedule: null,
  verify_schedule: null,
  max_mbit_per_second: null,
  copying_hours: null,
};

/** What a new Mirror starts with, as the server's defaults: it keeps its trash for a while and is verified monthly. */
const mirrorDefaults = {
  trash_retention_days: MIRROR_TRASH_DAYS,
  verify_schedule: verifySettings({ every: "monthly" }),
} satisfies Partial<Draft>;

/** How many days the trash is kept when emptying it by itself is turned on. */
const RETENTION_DAYS = 30;

function draftOf(library: MediaLibrary | undefined): Draft {
  if (!library) return { name: "", agent_id: null, root_path: "", ...defaults };
  const { follows } = library;
  return {
    name: library.name,
    agent_id: library.agent_id,
    root_path: library.root_path,
    folder_pattern: library.folder_pattern,
    medium_pattern: library.medium_pattern,
    track_pattern: library.track_pattern,
    path_variants: withoutOriginal(library.path_variants),
    tag_variants: withoutOriginal(library.tag_variants),
    embed_front_cover: library.embed_front_cover,
    write_cover_sidecar: library.write_cover_sidecar,
    trash_retention_days: library.trash_retention_days ?? null,
    excluded_paths: library.excluded_paths,
    scan_schedule: scanSettings(library.scan_schedule),
    verify_schedule: verifySettings(library.verify_schedule),
    ...(follows ? { mirror_of: follows.source_media_library_id } : {}),
    max_mbit_per_second: follows?.max_mbit_per_second ?? null,
    copying_hours: follows?.copying_hours ?? null,
  };
}

type Pattern = "folder_pattern" | "medium_pattern" | "track_pattern";

/** The fields each pattern takes (`naming.rs`). */
const anywhere = [
  "album_artist",
  "album",
  "year",
  "date",
  "label",
  "catalogue_number",
  "country",
  "genre",
  "type",
  "disc_count",
];
const placeholders: Record<Pattern, string[]> = {
  folder_pattern: [...anywhere, "holding"],
  medium_pattern: ["disc", "disc_title", "track_count", ...anywhere],
  track_pattern: ["track:02", "title", "artist", "disc", "disc_title", "track_number", "track_count", ...anywhere],
};

/** Whether `path` is one of `roots` or inside one, compared as text, as the server does. */
function allowedBy(path: string, roots: string[]): boolean {
  const clean = (p: string) => p.replace(/\/+/g, "/").replace(/(.)\/$/, "$1");
  const target = clean(path.trim());
  return roots.some((root) => {
    const r = clean(root);
    return target === r || target.startsWith(r === "/" ? "/" : `${r}/`);
  });
}

const same = (a: string[], b: string[]) => a.join("\n") === b.join("\n");

type Key = keyof Draft;

/** The settings each card has, and saves. */
const libraryKeys: Key[] = ["name", "agent_id", "root_path", "excluded_paths"];
const copyingKeys: Key[] = ["max_mbit_per_second", "copying_hours"];
const trashKeys: Key[] = ["trash_retention_days"];
const scheduleKeys: Key[] = ["scan_schedule", "verify_schedule"];
const patternKeys: Key[] = ["folder_pattern", "medium_pattern", "track_pattern"];
const nameKeys: Key[] = ["path_variants", "tag_variants", "embed_front_cover", "write_cover_sidecar"];

/** `draft` with `keys` as `from` has them. */
function withKeys(draft: Draft, from: Draft, keys: Key[]): Draft {
  return { ...draft, ...Object.fromEntries(keys.map((key) => [key, from[key]])) };
}

/** The form's tabs: the library itself, or how it names and tags files. */
export type FormPart = "naming" | undefined;

/** Keeps the first tab from looking current on the other. */
const exactly = { explicitUndefined: true };

export function MediaLibraryForm({
  library,
  part,
  mirrorOf,
}: {
  library?: MediaLibrary;
  part: FormPart;
  /** For a new one: the library to make a Mirror of. */
  mirrorOf?: number;
}) {
  const saved = useMemo(() => draftOf(library), [library]);
  const [draft, setDraft] = useState<Draft>(() =>
    mirrorOf == null ? saved : { ...saved, ...mirrorDefaults, mirror_of: mirrorOf },
  );
  const set = <K extends keyof Draft>(key: K, value: Draft[K]) => setDraft((d) => ({ ...d, [key]: value }));
  const agents = useQuery(listAgentsOptions());
  const hosts = (agents.data ?? []).filter((a) => a.can_host_media_libraries || a.id === draft.agent_id);
  const agent = agents.data?.find((a) => a.id === draft.agent_id);
  const libraries = useMediaLibraries();
  const mirror = draft.mirror_of !== undefined;
  const source = draft.mirror_of == null ? undefined : libraries.get(draft.mirror_of);
  const from = source?.name ?? "its source";
  /** On its source's own machine, where nothing goes over a line. */
  const together = !!source && source.agent_id === draft.agent_id;
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const refresh = () =>
    queryClient.invalidateQueries({
      queryKey: [{ _id: "listMediaLibraries" }],
    });

  const release = usePreviewRelease();
  const preview = useNamingPreview(
    release.id == null
      ? undefined
      : {
          release_id: release.id,
          folder_pattern: draft.folder_pattern,
          medium_pattern: draft.medium_pattern,
          track_pattern: draft.track_pattern,
          path_variants: draft.path_variants,
          tag_variants: draft.tag_variants,
        },
  );

  // Set just before the form leaves the page itself (made or deleted), so
  // the guard doesn't ask.
  const leaving = useRef(false);
  const create = useMutation({
    ...createMediaLibraryMutation(),
    onSuccess: (created) => {
      void refresh();
      // A Mirror isn't one until its folder has been looked at.
      if (!created.follows) toast.success(`Made ${created.name}`);
      leaving.current = true;
      // A Mirror's folder is looked at first, which its settings' place shows
      // until it starts; then its page opens (`$id.tsx`).
      queryClient.setQueryData(getMediaLibraryQueryKey({ path: { id: created.id } }), created);
      void navigate({ to: "/settings/media-libraries/$id", params: { id: String(created.id) } });
    },
  });
  // The revision the edit started from (`If-Match`), so a save never puts
  // back what this form saw over someone else's.
  const [base, setBase] = useState(library?.revision);
  const replace = useMutation({
    ...replaceMediaLibraryMutation(),
    onSuccess: (changed) => {
      setBase(changed.revision);
      void refresh();
      // What was saved is the page's library now, in the same render as the
      // draft, so the guard sees nothing unsaved. Waiting for the refetch
      // left a moment when leaving asked to discard the saved changes (#247).
      queryClient.setQueryData(getMediaLibraryQueryKey({ path: { id: changed.id } }), changed);
      void queryClient.invalidateQueries({
        queryKey: getMediaLibraryQueryKey({ path: { id: changed.id } }),
      });
      // What other cards have typed in them stays.
      setDraft((d) => withKeys(d, draftOf(changed), savingKeys.current));
      toast.success(`Saved ${changed.name}`);
    },
  });
  /** The card last saved, whose button and error show. */
  const [savedCard, setSavedCard] = useState<string>();
  const savingKeys = useRef<Key[]>([]);
  const saveError = create.error ?? replace.error;
  /** Saves a card: the library as it was, with this card's settings. */
  const save = (title: string, keys: Key[]) => {
    // A new one has a single card, with all of it.
    const { mirror_of, max_mbit_per_second, copying_hours, ...next } = library ? withKeys(saved, draft, keys) : draft;
    // One at a time: the next starts from what this one saves.
    if (next.agent_id == null || mirror_of === null || replace.isPending || create.isPending) return;
    const input: MediaLibraryInput = {
      ...next,
      ...(mirror_of === undefined
        ? {}
        : {
            follows: {
              kind: "mirror",
              source_media_library_id: mirror_of,
              // The server refuses either on one machine; left out, what it had stays.
              ...(libraries.get(mirror_of)?.agent_id === next.agent_id ? {} : { max_mbit_per_second, copying_hours }),
            },
          }),
      agent_id: next.agent_id,
      excluded_paths: next.excluded_paths.map((path) => path.trim()).filter(Boolean),
    };
    setSavedCard(title);
    savingKeys.current = keys;
    if (library)
      replace.mutate({
        path: { id: library.id },
        headers: ifMatch(base ?? library.revision),
        body: input,
      });
    else create.mutate({ body: input });
  };
  const changed = JSON.stringify(draft) !== JSON.stringify(saved);
  // Theirs is what the save starts from after this; the draft stays.
  const reload = async (id: number) => {
    const fresh = await queryClient.fetchQuery({
      ...getMediaLibraryOptions({ path: { id } }),
      staleTime: 0,
    });
    setBase(fresh.revision);
    replace.reset();
  };

  const pathsChange =
    draft.folder_pattern !== saved.folder_pattern ||
    draft.medium_pattern !== saved.medium_pattern ||
    draft.track_pattern !== saved.track_pattern ||
    !same(draft.path_variants, saved.path_variants);
  const tagsChange =
    !same(draft.tag_variants, saved.tag_variants) || draft.embed_front_cover !== saved.embed_front_cover;

  // Placeholders go into the pattern last focused, at the caret.
  const refs: Record<Pattern, RefObject<HTMLInputElement | null>> = {
    folder_pattern: useRef(null),
    medium_pattern: useRef(null),
    track_pattern: useRef(null),
  };
  const [focused, setFocused] = useState<Pattern>("folder_pattern");
  const insert = (field: string) => {
    const input = refs[focused].current;
    const text = `{${field}}`;
    const value = draft[focused];
    const start = input?.selectionStart ?? value.length;
    const end = input?.selectionEnd ?? value.length;
    set(focused, value.slice(0, start) + text + value.slice(end));
    requestAnimationFrame(() => {
      input?.focus();
      input?.setSelectionRange(start + text.length, start + text.length);
    });
  };
  const previewError = preview.isError ? errorMessage(preview.error) : undefined;
  const holdings = library && count(library.holding_count, "Holding");
  const changes = pathsChange && tagsChange ? "the paths and tags" : pathsChange ? "the paths" : "the tags";
  const renames = library && library.holding_count > 0 && (pathsChange || tagsChange) && (
    <Notice tone="warning">
      Saving changes {changes} for {holdings}. Files already in the library aren't renamed or retagged.
    </Notice>
  );

  /** A card that saves its own settings. */
  const card = (title: string, icon: LucideIcon, keys: Key[], fields: ReactNode, actions?: ReactNode) => (
    <Form
      label={title}
      dirty={JSON.stringify(withKeys(saved, draft, keys)) !== JSON.stringify(saved)}
      onSubmit={() => save(title, keys)}
    >
      <Card
        icon={icon}
        title={title}
        actions={actions}
        footer={
          <FormFooter
            saveIcon={library ? "check" : "add"}
            save={library ? "Save" : mirror ? "Create Mirror" : "Create Media library"}
            busy={savedCard === title && (create.isPending || replace.isPending)}
            onCancel={() =>
              library ? setDraft((d) => withKeys(d, saved, keys)) : void navigate({ to: "/settings/media-libraries" })
            }
            notice={
              savedCard !== title || !saveError ? undefined : library && isStale(saveError) ? (
                <StaleNotice what="Media library" onReload={() => reload(library.id)} />
              ) : (
                <Notice tone="danger">{errorMessage(saveError)}</Notice>
              )
            }
          />
        }
      >
        {fields}
      </Card>
    </Form>
  );

  return (
    <>
      {library && <OpenLibrary library={library} />}
      <SectionHeading
        title={library ? library.name : "New Media library"}
        description={library && mirror ? `Mirror of ${from} · ${holdings}` : holdings}
        actions={
          library && (
            <>
              {!mirror && <MakeMirror library={library} beforeLeave={() => (leaving.current = true)} />}
              <DeleteLibrary library={library} beforeLeave={() => (leaving.current = true)} />
            </>
          )
        }
      />
      {library && !mirror && (
        <LinkTabs label={library.name}>
          <LinkTab link={<Link to="." search={{ part: undefined }} activeOptions={exactly} replace />}>Media library</LinkTab>
          <LinkTab link={<Link to="." search={{ part: "naming" }} activeOptions={exactly} replace />}>
            Naming and tags
          </LinkTab>
        </LinkTabs>
      )}
      {library && !mirror && part === "naming" ? (
        <PreviewLayout
          icon={Eye}
          summary={previewError ?? code(preview.data?.folder)}
          preview={
            release.id === null ? (
              <Text size="small" muted>
                Add a Release to preview how this library names it.
              </Text>
            ) : (
              <>
                {release.id != null && <ReleasePicker release={release} />}
                {previewError ? (
                  <Notice tone="danger">{previewError}</Notice>
                ) : preview.data ? (
                  <NamingPreview
                    root={draft.root_path.trim() || "/…"}
                    preview={preview.data}
                    cover={draft.write_cover_sidecar}
                  />
                ) : (
                  <Text size="small" muted>
                    Naming it…
                  </Text>
                )}
              </>
            )
          }
        >
          {card(
            "Folders and files",
            TextCursorInput,
            patternKeys,
            <>
              <PatternField
                label="Folder"
                inputRef={refs.folder_pattern}
                value={draft.folder_pattern}
                onChange={(value) => set("folder_pattern", value)}
                onFocus={() => setFocused("folder_pattern")}
                hint="/ makes subfolders. Text in < > is left out when a placeholder in it is empty."
              />
              <PatternField
                label="Medium subfolder"
                inputRef={refs.medium_pattern}
                value={draft.medium_pattern}
                onChange={(value) => set("medium_pattern", value)}
                onFocus={() => setFocused("medium_pattern")}
                hint="Only for Releases with more than one Medium. Leave it empty to keep them in one folder; the track file then needs {disc}."
              />
              <PatternField
                label="Track file"
                inputRef={refs.track_pattern}
                value={draft.track_pattern}
                onChange={(value) => set("track_pattern", value)}
                onFocus={() => setFocused("track_pattern")}
                hint="Without the extension: every file is .flac."
              />
              <Stack gap="related">
                <Text size="small" muted>
                  Placeholders for the{" "}
                  {focused === "folder_pattern"
                    ? "folder"
                    : focused === "medium_pattern"
                      ? "Medium subfolder"
                      : "track file"}
                </Text>
                <Row gap="title">
                  {placeholders[focused].map((field) => (
                    <Button
                      key={field}
                      size="sm"
                      // The pattern keeps the focus, and so its caret.
                      onMouseDown={(event) => event.preventDefault()}
                      onClick={() => insert(field)}
                    >
                      {`{${field}}`}
                    </Button>
                  ))}
                </Row>
              </Stack>
            </>,
          )}

          {card(
            "Names and covers",
            Languages,
            nameKeys,
            <>
              <VariantPreferenceList
                label="In paths"
                value={draft.path_variants}
                onChange={(entries) => set("path_variants", entries)}
              />
              <VariantPreferenceList
                label="In tags"
                value={draft.tag_variants}
                onChange={(entries) => set("tag_variants", entries)}
                last={draft.tag_variants.length ? undefined : "Originals only"}
              />
              <CheckboxField
                label="Embed the front cover in each file"
                checked={draft.embed_front_cover}
                onCheckedChange={(on) => set("embed_front_cover", on)}
              />
              <CheckboxField
                label="Write the front cover beside the files"
                description="As cover.jpg (or .png) in each Holding's folder."
                checked={draft.write_cover_sidecar}
                onCheckedChange={(on) => set("write_cover_sidecar", on)}
              />
            </>,
          )}
          {renames}
        </PreviewLayout>
      ) : (
        <NarrowPage>
          {card(
            "Media library",
            FolderTree,
            libraryKeys,
            <>
              {!library && (
                <WhatGoesIn
                  libraries={[...libraries.values()].filter((one) => !one.follows)}
                  value={draft.mirror_of}
                  onChange={(mirror_of) =>
                    setDraft((d) => ({
                      ...d,
                      // Each kind starts from its own defaults.
                      ...((mirror_of === undefined) === (d.mirror_of === undefined)
                        ? {}
                        : mirror_of === undefined
                          ? {
                              trash_retention_days: defaults.trash_retention_days,
                              verify_schedule: defaults.verify_schedule,
                            }
                          : { ...mirrorDefaults, excluded_paths: defaults.excluded_paths }),
                      mirror_of,
                    }))
                  }
                  from={source?.name}
                />
              )}
              <FieldPair>
                <Field label="Name" error={draft.name.trim() ? undefined : "Give it a name."}>
                  <TextField
                    value={draft.name}
                    maxLength={100}
                    placeholder={mirror ? "Lossless at the cabin" : "Lossless"}
                    onValueChange={(name) => set("name", name)}
                  />
                </Field>
                <Field
                  label="Agent"
                  error={draft.agent_id == null ? "Pick an Agent." : undefined}
                  warning={
                    mirror && tooOldForMirrors(agent)
                      ? "Its version is too old to keep a Mirror. The Mirror stays behind until you upgrade it to 1.9."
                      : undefined
                  }
                  hint={
                    agent
                      ? undefined
                      : hosts.length
                        ? "The one whose machine holds the files."
                        : "No Agent can host Media libraries yet: turn it on for one in Agents and Drives."
                  }
                >
                  <Select
                    value={draft.agent_id == null ? undefined : String(draft.agent_id)}
                    onValueChange={(value) => set("agent_id", value === undefined ? null : Number(value))}
                    placeholder="Pick an Agent"
                    options={hosts.map((host) => ({
                      value: String(host.id),
                      label: host.name,
                      detail: host.online ? "Online" : "Offline",
                    }))}
                  />
                </Field>
              </FieldPair>
              <Field
                label="Root"
                error={draft.root_path.trim() ? undefined : "Say which folder it is."}
                {...rootCheck(agent, draft.root_path)}
                live={!!draft.root_path.trim()}
              >
                <TextField
                  mono
                  value={draft.root_path}
                  placeholder="/srv/music"
                  suggestions={agent?.allowed_library_roots ?? undefined}
                  onValueChange={(root) => set("root_path", root)}
                />
              </Field>
              {together && <SameMachineNotice source={from} />}
              {mirror && library && (
                <Text size="small" muted>
                  Folders, file names, tags and covers are the same as {from}'s. Change them in{" "}
                  <TextLink
                    link={<Link to="/settings/media-libraries/$id" params={{ id: String(draft.mirror_of) }} />}
                  >
                    {from}'s settings
                  </TextLink>
                  .
                </Text>
              )}
              {mirror && !library && (
                <>
                  {!together && (
                    <FieldGroup title="Copying">
                      <CopyingFields
                        value={draft}
                        onChange={(copying) => setDraft((d) => ({ ...d, ...copying }))}
                        first={source?.holdings_size}
                      />
                    </FieldGroup>
                  )}
                  <FieldGroup title="Trash">
                    <KeepForField
                      from={from}
                      value={draft.trash_retention_days}
                      onChange={(days) => set("trash_retention_days", days)}
                    />
                  </FieldGroup>
                  <FieldGroup title="Verify schedule" question>
                    <MirrorVerifyFields
                      from={from}
                      value={draft.verify_schedule}
                      onChange={(schedule) => set("verify_schedule", schedule)}
                    />
                  </FieldGroup>
                  <Text size="small" muted>
                    If the folder already has files, you see what happens to each before anything changes. Otherwise
                    copying starts right away.
                  </Text>
                </>
              )}
              {!mirror && (
                <Field
                  label="Excluded paths"
                  optional
                  hint={
                    <>
                      One per line, relative to the root. Scans and verify skip them and everything in them.{" "}
                      <Code>*</Code> matches within a folder name and <Code>**</Code> any number of folders.
                    </>
                  }
                >
                  <TextArea
                    mono
                    value={draft.excluded_paths.join("\n")}
                    placeholder={"Audiobooks/\n**/_Incoming"}
                    onValueChange={(paths) => set("excluded_paths", paths === "" ? [] : paths.split("\n"))}
                  />
                </Field>
              )}
            </>,
          )}
          {library && mirror && (
            <>
              {!together &&
                card(
                  "Copying",
                  RefreshCw,
                  copyingKeys,
                  <CopyingFields value={draft} onChange={(copying) => setDraft((d) => ({ ...d, ...copying }))} />,
                )}
              {card(
                "Trash",
                Trash2,
                trashKeys,
                <>
                  <Text size="small" muted>
                    What {from} removes or replaces goes to <Code>.discurator-trash</Code> in the root first.
                    {library.trash_size > 0 ? ` It holds ${bytes(library.trash_size)}.` : " It's empty."}
                  </Text>
                  <KeepForField
                    from={from}
                    value={draft.trash_retention_days}
                    onChange={(days) => set("trash_retention_days", days)}
                  />
                </>,
                <EmptyTrash library={library} />,
              )}
              {card(
                "Scheduling",
                CalendarClock,
                scheduleKeys,
                <MirrorVerifyFields
                  from={from}
                  value={draft.verify_schedule}
                  onChange={(schedule) => set("verify_schedule", schedule)}
                />,
              )}
            </>
          )}
          {library && !mirror && (
            <>
              {card(
                "Trash",
                Trash2,
                trashKeys,
                <>
                  <Text size="small" muted>
                    Files replaced or removed go to <Code>.discurator-trash</Code> in the root first.
                    {library && (library.trash_size > 0 ? ` It holds ${bytes(library.trash_size)}.` : " It's empty.")}
                  </Text>
                  <CheckboxField
                    label="Empty the trash by itself"
                    description="Removes what has been in the trash longer than this, every hour."
                    checked={draft.trash_retention_days != null}
                    onCheckedChange={(on) => set("trash_retention_days", on ? RETENTION_DAYS : null)}
                    fields={
                      <Field label="Keep it for">
                        <NumberField
                          value={draft.trash_retention_days ?? RETENTION_DAYS}
                          min={1}
                          max={3650}
                          unit="days"
                          onValueChange={(days) => set("trash_retention_days", days ?? 1)}
                        />
                      </Field>
                    }
                  />
                </>,
                <EmptyTrash library={library} />,
              )}

              {card(
                "Scheduling",
                CalendarClock,
                scheduleKeys,
                <>
                  <ScheduleFields
                    scan={draft.scan_schedule}
                    verify={draft.verify_schedule}
                    onScan={(schedule) => set("scan_schedule", schedule)}
                    onVerify={(schedule) => set("verify_schedule", schedule)}
                    library={library}
                  />
                </>,
              )}
            </>
          )}
        </NarrowPage>
      )}
      <LeaveGuard dirty={changed} name={library ? library.name : "the new Media library"} leaving={leaving} />
    </>
  );
}

const own = "own";

/** Whether a new library has its own music or is a Mirror, and of which. */
function WhatGoesIn({
  libraries,
  value,
  onChange,
  from,
}: {
  /** Those a Mirror can follow. */
  libraries: MediaLibrary[];
  value: number | null | undefined;
  onChange: (mirrorOf: number | null | undefined) => void;
  from: string | undefined;
}) {
  return (
    <>
      <RadioCards
        label="What goes in it"
        columns={2}
        value={value === undefined ? own : "mirror"}
        onValueChange={(kind) =>
          onChange(kind === own ? undefined : libraries.length === 1 ? libraries[0].id : (value ?? null))
        }
        options={[
          {
            value: own,
            label: "Its own music",
            description: "Rips go here, and you can Scan music that's there already.",
          },
          {
            value: "mirror",
            label: "A Mirror of another",
            description: "An exact copy of another Media library on another disk, which keeps itself in step.",
            unavailable: libraries.length === 0 ? "There's no Media library to make a Mirror of yet." : undefined,
          },
        ]}
      />
      {value !== undefined && (
        <Field
          label="Mirror of"
          error={value === null ? "Pick the Media library it copies." : undefined}
          hint={
            from &&
            `Folders, file names, tags and covers are the same as ${from}'s, so there's nothing to set for them here.`
          }
        >
          <Select
            value={value === null ? undefined : String(value)}
            onValueChange={(id) => onChange(id === undefined ? null : Number(id))}
            placeholder="Pick a Media library"
            options={libraries.map((one) => ({
              value: String(one.id),
              label: one.name,
              detail: [count(one.holding_count, "Holding"), bytes(one.holdings_size)].join(" · "),
            }))}
          />
        </Field>
      )}
    </>
  );
}

function PatternField({
  label,
  value,
  onChange,
  onFocus,
  hint,
  inputRef,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  onFocus: () => void;
  hint: string;
  inputRef: RefObject<HTMLInputElement | null>;
}) {
  return (
    <Field label={label} hint={hint}>
      <TextField mono ref={inputRef} value={value} autoComplete="off" onFocus={onFocus} onValueChange={onChange} />
    </Field>
  );
}

/** What the Root field says: whether the Agent allows the root, and which it does allow. */
function rootCheck(agent: Agent | undefined, root: string): { hint?: ReactNode; warning?: ReactNode } {
  if (!agent) return {};
  const roots = agent.allowed_library_roots;
  if (roots == null)
    return {
      hint: `${agent.name} hasn't said which roots it allows yet. It does once it connects.`,
    };
  if (roots.length === 0) {
    return {
      hint: (
        <>
          {agent.name}'s configuration allows no roots. Add <Code>allowed_library_roots</Code> to it.
        </>
      ),
    };
  }
  if (root.trim() && allowedBy(root, roots)) {
    return {
      hint: <ToneText tone="success">{agent.name} allows this root.</ToneText>,
    };
  }
  return {
    warning: root.trim() ? `Not under a root ${agent.name} allows.` : undefined,
    hint: (
      <>
        {agent.name} allows roots under {roots.map((allowed, i) => [i > 0 && ", ", <Code key={allowed}>{allowed}</Code>])}.
      </>
    ),
  };
}

const SHOWN_FILES = 12;

/** The folder and files the library's patterns give the Release, and the picked file's tags. */
function NamingPreview({ root, preview, cover }: { root: string; preview: Preview; cover: boolean }) {
  const [picked, setPicked] = useState(0);
  const file = preview.files[Math.min(picked, preview.files.length - 1)];
  const inFolder = (path: string) => path.slice(preview.folder.length + 1);
  // Tracks that get the same path are said below, so a path is here once.
  const paths = [...new Set(preview.files.slice(0, SHOWN_FILES).map((f) => inFolder(f.path)))];
  const more = preview.files.length - SHOWN_FILES;
  const rest = [more > 0 && `${more} more`, cover && "cover.jpg"].filter(Boolean).join(", and ");
  return (
    <Stack>
      <FilesPreview
        root={root}
        folder={preview.folder}
        files={paths}
        picked={file && inFolder(file.path)}
        onPickedChange={(path) => setPicked(preview.files.findIndex((f) => inFolder(f.path) === path))}
        note={rest && `… ${rest}`}
      >
        {file && (
          <>
            <Text size="small" strong>
              Tags of {file.path.split("/").pop()}
            </Text>
            <Facts>
              <Fact label="Title">{file.tags.title}</Fact>
              <Fact label="Artist">{file.tags.artist}</Fact>
              <Fact label="Album">{file.tags.album}</Fact>
              <Fact label="Album artist">{file.tags.album_artist}</Fact>
              {file.tags.disc_subtitle && <Fact label="Disc subtitle">{file.tags.disc_subtitle}</Fact>}
            </Facts>
          </>
        )}
      </FilesPreview>
      {preview.collisions.length ? (
        <Notice
          tone="warning"
          role="alert"
          title="Two or more Tracks would get the same path:"
          message={preview.collisions.join("\n")}
        />
      ) : (
        <Text size="small" tone="success">
          No two Tracks get the same path.
        </Text>
      )}
    </Stack>
  );
}

/**
 * Empty the library's trash: the server plans the job (a dry run), the
 * dialog says what it removes, and only then is it executed. Closing the
 * dialog cancels the planned job.
 */
function EmptyTrash({ library }: { library: MediaLibrary }) {
  const [open, setOpen] = useState(false);
  const [planned, setPlanned] = useState<Emptying>();
  const queryClient = useQueryClient();
  const plan = useMutation({
    ...emptyMediaLibraryTrashMutation(),
    onSuccess: (emptying) => setPlanned(emptying),
  });
  const execute = useMutation({
    ...executeJobMutation(),
    onSuccess: () => {
      toast.success(`Emptying ${library.name}'s trash`);
      setPlanned(undefined);
      setOpen(false);
      void queryClient.invalidateQueries({ queryKey: [{ _id: "listJobs" }] });
    },
  });
  const cancel = useMutation(cancelJobMutation());
  const look = () => plan.mutate({ path: { id: library.id }, body: {} });
  const close = () => {
    if (planned) cancel.mutate({ path: { id: planned.job_id } });
    setPlanned(undefined);
    plan.reset();
    execute.reset();
    setOpen(false);
  };
  const oldest = planned?.folders[0]?.trashed_at;
  const error = plan.error ?? execute.error;
  return (
    <>
      <Button
        variant="danger-subtle"
        icon="delete"
        size="sm"
        disabled={library.trash_size === 0 || !library.root_allowed}
        onClick={() => {
          setOpen(true);
          look();
        }}
      >
        Empty trash…
      </Button>
      <Confirm
        open={open}
        onOpenChange={(next) => !next && close()}
        title={`Empty ${library.name}'s trash?`}
        description={
          planned
            ? `Removes ${formatNumber(planned.files)} ${planned.files === 1 ? "file" : "files"} (${bytes(planned.size)}) for good` +
              (oldest ? `, the oldest put there on ${day(oldest)}.` : ".") +
              " This can't be undone."
            : plan.isPending
              ? "Looking at what's in it…"
              : undefined
        }
        action="Empty trash"
        cancel="Cancel"
        danger
        busy={plan.isPending || execute.isPending}
        notice={error ? <Notice tone="danger">{errorMessage(error)}</Notice> : undefined}
        // Without a plan it couldn't look, so this looks again.
        onConfirm={() => (planned ? execute.mutate({ path: { id: planned.job_id } }) : look())}
      />
    </>
  );
}
