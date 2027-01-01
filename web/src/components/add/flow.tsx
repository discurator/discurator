// The Add flow (#67; design: "Add · 1 scan, 2 pick a match, 3 create the
// Copy", "Add · compare candidates", "Add · no camera, no match, already
// owned"). On a phone it is a batch: scan, pick, add, and the camera opens
// again with the same Collection and Location. On a desktop it is one
// screen, whose barcode field also takes a USB scanner's typing.

import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useSearch } from "@tanstack/react-router";
import {
  AsideLayout,
  Button,
  Card,
  Code,
  DetailColumns,
  Dialog,
  Field,
  Form,
  ItemRow,
  ItemRows,
  ListPage,
  PhoneStep,
  Row,
  Scanner,
  SegmentedControl,
  Stack,
  Strong,
  Subheading,
  Text,
  TextField,
  toast,
  useIsPhone,
} from "kumimono";
import { Camera, Keyboard, Layers, PencilLine, ScanBarcode, SearchX } from "lucide-react";
import { type RefObject, useCallback, useEffect, useRef, useState } from "react";

import { type AddedCopy, deleteCopy, deleteRelease } from "@/client";
import { listReleaseCopiesOptions } from "@/client/@tanstack/react-query.gen";
import { useCopySheet } from "@/components/copy/open";
import { EmptyState } from "@/components/states";
import { pathText, useCollections, useLocations } from "@/lib/catalogue";
import { errorMessage } from "@/lib/format";

import {
  copiesIn,
  foundNothing,
  type Lookup,
  sourceNames,
  staleLookups,
  useBarcodeLookup,
  useTextSearch,
} from "./lookup";
import { KnownReleases, KnownRows, type Pick, pickedAnything, SourceColumn, SourceNotice } from "./matches";
import { existingRelease, NewCopyForm, type Target, TargetFields, useTarget } from "./new-copy";
import { type Entering, NewReleaseDialog } from "./new-release";
import { type CameraProblem, useCamera } from "./scanner";
import { type AddSession, countAdded, countUndone, useAddSession } from "./session";

/** How a barcode is found: the camera (phones only), typing it, or a text search. */
type Mode = "scan" | "type" | "search";

/** The digits of a typed barcode, if it is one (6 to 14 digits, spaces and dashes ignored). */
function barcodeOf(input: string): string | undefined {
  const digits = input.replace(/[\s-]/g, "");
  return /^\d{6,14}$/.test(digits) ? digits : undefined;
}

export function AddFlow() {
  // Outside the steps, which come and go as a lookup answers.
  const [entering, setEntering] = useState<Entering | null>(null);
  return (
    <>
      <Finding onEnter={setEntering} />
      {entering && <NewReleaseDialog {...entering} onClose={() => setEntering(null)} />}
    </>
  );
}

function Finding({ onEnter }: { onEnter: (entering: Entering) => void }) {
  const phone = useIsPhone();
  const [target, setTarget] = useTarget();
  const collections = useCollections();
  // A search to start with, as the Ripping page's unknown disc gives one
  // from its CD-TEXT (#820).
  const { q } = useSearch({ from: "/_app/add" });
  const [mode, setMode] = useState<Mode>(q ? "search" : "scan");
  const [barcode, setBarcode] = useState<string | null>(null);
  const [text, setText] = useState<string | null>(q ?? null);
  const [pick, setPick] = useState<Pick>({});
  /** On a phone: finding, picking, then the New Copy form. */
  const [step, setStep] = useState<"find" | "matches" | "copy">(q ? "matches" : "find");
  const session = useAddSession();
  const barcodeLookup = useBarcodeLookup(
    mode === "search" ? null : barcode,
    target.collectionId,
    collections.isPending,
  );
  const textSearch = useTextSearch(mode === "search" ? text : null, target.collectionId);
  const lookup = mode === "search" ? textSearch : barcodeLookup;
  const looked = mode === "search" ? text : barcode;
  const queryClient = useQueryClient();
  const sheet = useCopySheet();
  const barcodeInput = useRef<HTMLInputElement>(null);
  // Desktops have no camera to scan with.
  const shownMode: Mode = !phone && mode === "scan" ? "type" : mode;

  // The barcode last looked up, if nothing has it: it goes with a Release
  // entered by hand (#1017), also after a search by title found nothing.
  const [unmatched, setUnmatched] = useState<string>();
  const nothingHasIt = barcode != null && foundNothing(barcodeLookup);
  useEffect(() => {
    if (mode !== "search") setUnmatched(nothingHasIt ? barcode : undefined);
  }, [mode, nothingHasIt, barcode]);
  const enter = (title = "") => onEnter({ title, barcode: unmatched, target });

  const reset = useCallback(() => {
    setBarcode(null);
    setText(null);
    setPick({});
    setStep("find");
    setUnmatched(undefined);
  }, []);

  const lookUp = (digits: string) => {
    setBarcode(digits);
    setPick({});
    setStep("matches");
  };
  const search = (q: string) => {
    setText(q);
    setPick({});
    setStep("matches");
  };

  const added = (result: AddedCopy) => {
    const title = result.copy.release.title.display.value;
    const collection = collections.byId.get(result.copy.collection_id);
    const location = result.copy.location_id == null ? undefined : locations.byId.get(result.copy.location_id);
    toast.success("Copy added", {
      description: [`${title} to ${collection?.name ?? "the Collection"}`, location && pathText(location)]
        .filter(Boolean)
        .join(" · "),
      action: { label: "Undo", icon: "undo", onClick: () => void undo(result) },
      secondaryAction: { label: "Edit", icon: "edit", onClick: () => sheet.open(result.copy.id) },
    });
    for (const warning of result.warnings) toast.warning(warning);
    countAdded(title);
    staleLookups(queryClient);
    reset();
    if (!phone) requestAnimationFrame(() => barcodeInput.current?.focus());
  };

  const undo = async (result: AddedCopy) => {
    const linked = !!collections.byId.get(result.copy.collection_id)?.discogs_username;
    try {
      await deleteCopy({
        path: { id: result.copy.id },
        query: linked ? { remove_from_discogs: true } : undefined,
        throwOnError: true,
      });
      // The Release made for it, now with no Copies.
      if (result.release_created) {
        await deleteRelease({ path: { id: result.copy.release.id }, throwOnError: true });
      }
      countUndone();
      staleLookups(queryClient);
      toast("Copy removed");
    } catch (error) {
      toast.danger("The Copy wasn't removed", { description: errorMessage(error) });
    }
  };

  const locations = useLocations();
  const collection = target.collectionId == null ? undefined : collections.byId.get(target.collectionId);
  const knownById = new Map(lookup.known.map((k) => [k.release.id, k]));
  const existing = existingRelease(pick);
  const known = existing == null ? undefined : knownById.get(existing);
  // A source's result may be linked to a Release that a search didn't put
  // among its best few.
  const linked = useQuery({
    ...listReleaseCopiesOptions({ path: { id: existing ?? 0 } }),
    enabled: existing != null && !known,
  });
  const owned = existing == null ? [] : copiesIn(known?.copies ?? linked.data, target.collectionId);

  const form = (
    <NewCopyForm
      key={`${pick.known?.release.id}-${pick.musicbrainz?.id}-${pick.discogs?.id}`}
      pick={pick}
      target={target}
      onTargetChange={setTarget}
      owned={owned}
      onAdded={added}
      onScanAnother={reset}
      inCard={!phone}
      note={phone && mode === "scan" ? "The camera opens again for the next CD." : undefined}
    />
  );
  const searchInstead = (q: string) => {
    setMode("search");
    search(q);
  };

  if (phone) {
    if (step === "copy" && pickedAnything(pick)) {
      return (
        <PhoneStep title="New Copy" onBack={() => setStep("matches")} backLabel="Back to matches">
          {form}
        </PhoneStep>
      );
    }
    if (step === "matches" && looked) {
      return (
        <PhoneMatches
          lookup={lookup}
          looked={looked}
          searched={mode === "search"}
          target={target}
          collectionName={collection?.name}
          pick={pick}
          onPick={setPick}
          onBack={reset}
          onContinue={() => setStep("copy")}
          onSearch={searchInstead}
          onEnter={enter}
        />
      );
    }
    return (
      <PhoneFind
        mode={mode}
        onMode={setMode}
        target={target}
        onTargetChange={setTarget}
        session={session}
        onBarcode={lookUp}
        onSearch={search}
        onEnter={enter}
      />
    );
  }

  const find = (
    <>
      <SegmentedControl
        label="How to find it"
        options={[
          { value: "type", label: "Barcode" },
          { value: "search", label: "Search" },
        ]}
        value={shownMode}
        onValueChange={(v) => setMode(v as Mode)}
      />
      {shownMode === "search" ? (
        <SearchForm onSearch={search} initial={text ?? undefined} onEnter={enter} />
      ) : (
        <BarcodeForm
          inputRef={barcodeInput}
          onBarcode={lookUp}
          hint="A USB barcode scanner types here too."
          onEnter={enter}
        />
      )}
    </>
  );
  if (!looked || foundNothing(lookup)) {
    return (
      <ListPage>
        <DetailColumns
          start={
            <>
              {find}
              {looked && (
                <NoMatch
                  lookup={lookup}
                  looked={looked}
                  searched={mode === "search"}
                  collectionName={collection?.name}
                  onSearch={searchInstead}
                  onEnter={enter}
                />
              )}
            </>
          }
          end={null}
        />
      </ListPage>
    );
  }
  return (
    <ListPage>
      <DetailColumns start={find} end={null} />
      <Text size="small" muted>
        Matches for {mode === "search" ? <Strong>“{looked}”</Strong> : <Code>{looked}</Code>}
      </Text>
      <AsideLayout
        aside={
          pickedAnything(pick) ? (
            form
          ) : (
            <Card title="New Copy">
              <Text size="small" muted>
                Pick a Release already in Discurator, or a release from MusicBrainz or Discogs (or one of each, to link
                both), to add a Copy of it.
              </Text>
            </Card>
          )
        }
      >
        <Stack gap="groups">
          <KnownReleases
            lookup={lookup}
            searched={mode === "search" ? looked : undefined}
            collectionId={target.collectionId}
            picked={pick.known}
            onPick={(known) => setPick({ known })}
          />
          <DetailColumns
            start={
              <SourceColumn
                answer={lookup.musicbrainz}
                picked={pick.musicbrainz}
                onPick={(musicbrainz) => setPick((p) => ({ musicbrainz, discogs: p.discogs }))}
                nothingLine={`No releases on MusicBrainz ${mode === "search" ? "match this" : "have this barcode"}.`}
              />
            }
            end={
              <SourceColumn
                answer={lookup.discogs}
                picked={pick.discogs}
                onPick={(discogs) => setPick((p) => ({ musicbrainz: p.musicbrainz, discogs }))}
                collectionName={collection?.name}
                nothingLine={`No releases on Discogs ${mode === "search" ? "match this" : "have this barcode"}.`}
              />
            }
          />
        </Stack>
      </AsideLayout>
    </ListPage>
  );
}

function BarcodeForm({
  onBarcode,
  hint,
  inputRef,
  onEnter,
}: {
  onBarcode: (digits: string) => void;
  hint?: string;
  inputRef: RefObject<HTMLInputElement | null>;
  onEnter: EnterByHand;
}) {
  const [value, setValue] = useState("");
  const digits = barcodeOf(value);
  useEffect(() => inputRef.current?.focus(), [inputRef]);
  return (
    <Stack>
      <Form
        label="Look up a barcode"
        dirty={value !== ""}
        onSubmit={() => {
          if (!digits) return;
          onBarcode(digits);
          setValue("");
        }}
      >
        <Field
          label="Barcode"
          hint={hint}
          error={digits ? undefined : "A barcode is 6 to 14 digits."}
          actions={<Button icon="search" type="submit">Look up</Button>}
        >
          <TextField
            ref={inputRef}
            mono
            value={value}
            onValueChange={setValue}
            inputMode="numeric"
            autoComplete="off"
            placeholder="4988000123456"
          />
        </Field>
      </Form>
      <EnterItYourself onEnter={() => onEnter()} />
    </Stack>
  );
}

function SearchForm({
  onSearch,
  initial = "",
  onEnter,
}: {
  onSearch: (q: string) => void;
  initial?: string;
  onEnter: EnterByHand;
}) {
  const [value, setValue] = useState(initial);
  return (
    <Stack>
      <Form label="Search Discurator, MusicBrainz and Discogs" onSubmit={() => value.trim() && onSearch(value.trim())}>
        <Field label="Search by title and artist" actions={<Button icon="search" type="submit">Search</Button>}>
          <TextField value={value} onValueChange={setValue} placeholder="Title and artist" />
        </Field>
      </Form>
      <EnterItYourself onEnter={() => onEnter(value.trim())} />
    </Stack>
  );
}

/** Enter a Release by hand (#1017), its Title filled in with what was searched for. */
type EnterByHand = (title?: string) => void;

function EnterItYourself({ onEnter }: { onEnter: () => void }) {
  return (
    <Row>
      <Text size="small" muted>
        Not on MusicBrainz or Discogs?
      </Text>
      <Button icon={PencilLine} size="sm" onClick={onEnter}>
        Enter it yourself
      </Button>
    </Row>
  );
}

/** "No match for …": nobody knows the barcode, so search by title instead. */
function NoMatch({
  lookup,
  looked,
  searched,
  collectionName,
  onSearch,
  onEnter,
}: {
  lookup: Lookup;
  looked: string;
  searched: boolean;
  collectionName?: string;
  onSearch: (q: string) => void;
  onEnter: EnterByHand;
}) {
  const failed = [lookup.musicbrainz, lookup.discogs].filter((a) => a.problem);
  // Discurator always answered: a match isn't ruled out until it has.
  const asked = [
    "Discurator",
    ...[lookup.musicbrainz, lookup.discogs].filter((a) => !a.problem).map((a) => sourceNames[a.source]),
  ];
  return (
    <Card
      icon={SearchX}
      title={`No match for ${looked}`}
      description={
        failed.length === 0
          ? searched
            ? "Neither Discurator, MusicBrainz nor Discogs has a release matching this."
            : "Neither Discurator, MusicBrainz nor Discogs knows this barcode."
          : `${asked.join(" and ")} ${
              searched ? "found nothing" : asked.length > 1 ? "don't know this barcode" : "doesn't know this barcode"
            }, and ${failed.map((a) => sourceNames[a.source]).join(" and ")} ${
              failed.length > 1 ? "weren't" : "wasn't"
            } searched.`
      }
    >
      {failed.map((a) => (
        <SourceNotice key={a.source} answer={a} collectionName={collectionName} />
      ))}
      <SearchForm onSearch={onSearch} initial={searched ? looked : ""} onEnter={onEnter} />
    </Card>
  );
}

function PhoneMatches({
  lookup,
  looked,
  searched,
  target,
  collectionName,
  pick,
  onPick,
  onBack,
  onContinue,
  onSearch,
  onEnter,
}: {
  lookup: Lookup;
  looked: string;
  searched: boolean;
  target: Target;
  collectionName?: string;
  pick: Pick;
  onPick: (pick: Pick | ((p: Pick) => Pick)) => void;
  onBack: () => void;
  onContinue: () => void;
  onSearch: (q: string) => void;
  onEnter: EnterByHand;
}) {
  const [tab, setTab] = useState<"musicbrainz" | "discogs">("musicbrainz");
  const count = (a: Lookup["musicbrainz"] | Lookup["discogs"]) =>
    a.pending ? "…" : a.problem ? "!" : String(a.candidates.length);
  const chosen = pick.known
    ? "Release in Discurator chosen"
    : [
        pick.musicbrainz ? "MusicBrainz release chosen" : "MusicBrainz release: none",
        pick.discogs ? "Discogs release chosen" : "Discogs release: not linked",
      ].join(" · ");
  const nothing = foundNothing(lookup);
  return (
    <PhoneStep
      title={nothing ? "Nothing found" : "Pick a match"}
      detail={searched ? looked : <Code>{looked}</Code>}
      onBack={onBack}
      backLabel={searched ? "Back to searching" : "Back to scanning"}
      actions={
        !nothing && (
          <Button icon="forward" variant="primary" disabled={!pickedAnything(pick)} onClick={onContinue}>
            Continue
          </Button>
        )
      }
    >
      {nothing ? (
        <NoMatch
          lookup={lookup}
          looked={looked}
          searched={searched}
          collectionName={collectionName}
          onSearch={onSearch}
          onEnter={onEnter}
        />
      ) : (
        <>
          <KnownRows
            lookup={lookup}
            searched={searched ? looked : undefined}
            collectionId={target.collectionId}
            onOpen={(known) => {
              onPick({ known });
              onContinue();
            }}
          />
          <Subheading level={2}>{lookup.known.length ? "Or a new Release from" : "A new Release from"}</Subheading>
          <SegmentedControl
            label={lookup.known.length ? "Or a new Release from" : "A new Release from"}
            options={[
              { value: "musicbrainz", label: `MusicBrainz · ${count(lookup.musicbrainz)}` },
              { value: "discogs", label: `Discogs · ${count(lookup.discogs)}` },
            ]}
            value={tab}
            onValueChange={(v) => setTab(v as typeof tab)}
          />
          {tab === "musicbrainz" ? (
            <SourceColumn
              answer={lookup.musicbrainz}
              picked={pick.musicbrainz}
              onPick={(musicbrainz) => onPick((p) => ({ musicbrainz, discogs: p.discogs }))}
              nothingLine={`No releases on MusicBrainz ${searched ? "match this" : "have this barcode"}.`}
            />
          ) : (
            <SourceColumn
              answer={lookup.discogs}
              picked={pick.discogs}
              onPick={(discogs) => onPick((p) => ({ musicbrainz: p.musicbrainz, discogs }))}
              collectionName={collectionName}
              nothingLine={`No releases on Discogs ${searched ? "match this" : "have this barcode"}.`}
            />
          )}
          {tab === "musicbrainz" && pick.musicbrainz && !pick.discogs && (
            <Text size="small" muted>
              Linking the Discogs release too keeps this Copy in step with Discogs. Pick it on the Discogs tab.
            </Text>
          )}
          {pickedAnything(pick) && (
            <Text size="small" muted>
              {chosen}
            </Text>
          )}
          <EnterItYourself onEnter={() => onEnter(searched ? looked : undefined)} />
        </>
      )}
    </PhoneStep>
  );
}

function PhoneFind({
  mode,
  onMode,
  target,
  onTargetChange,
  session,
  onBarcode,
  onSearch,
  onEnter,
}: {
  mode: Mode;
  onMode: (mode: Mode) => void;
  target: Target;
  onTargetChange: (target: Target) => void;
  session: AddSession;
  onBarcode: (digits: string) => void;
  onSearch: (q: string) => void;
  onEnter: EnterByHand;
}) {
  const camera = useCamera(mode === "scan", onBarcode);
  const [choosing, setChoosing] = useState(false);
  const barcodeInput = useRef<HTMLInputElement>(null);
  const collections = useCollections();
  const locations = useLocations();
  const collection = target.collectionId == null ? undefined : collections.byId.get(target.collectionId);
  const location = target.locationId == null ? undefined : locations.byId.get(target.locationId);

  return (
    <Scanner
      stream={camera.stream}
      videoRef={camera.videoRef}
      status="Looking for a barcode"
      statusIcon={ScanBarcode}
      torch={camera.torch}
      off={mode !== "scan"}
      instead={
        camera.problem && <NoCamera problem={camera.problem} onType={() => onMode("type")} onRetry={camera.retry} />
      }
    >
      <SegmentedControl
        label="How to find it"
        options={[
          { value: "scan", label: "Scan" },
          { value: "type", label: "Type barcode" },
          { value: "search", label: "Search" },
        ]}
        value={mode}
        onValueChange={(v) => onMode(v as Mode)}
      />
      {mode === "scan" ? (
        !camera.problem && (
          <Text size="small" muted>
            Point the camera at the barcode on the back of the case.
          </Text>
        )
      ) : mode === "type" ? (
        <BarcodeForm inputRef={barcodeInput} onBarcode={onBarcode} onEnter={onEnter} />
      ) : (
        <SearchForm onSearch={onSearch} onEnter={onEnter} />
      )}
      <ItemRows label="Adding to">
        <ItemRow
          icon={Layers}
          title={`Adding to ${collection?.name ?? "no Collection yet"}`}
          description={location && pathText(location)}
          onOpen={() => setChoosing(true)}
        />
      </ItemRows>
      {session.added > 0 && (
        <Row
          end={
            <Text size="small" muted>
              {session.added} added this session
            </Text>
          }
        >
          <Text size="small" muted>
            {session.last && `Last added: ${session.last}`}
          </Text>
        </Row>
      )}
      <TargetDialog open={choosing} onOpenChange={setChoosing} target={target} onTargetChange={onTargetChange} />
    </Scanner>
  );
}

function NoCamera({
  problem,
  onType,
  onRetry,
}: {
  problem: CameraProblem;
  onType: () => void;
  onRetry: () => void;
}) {
  const [title, line] =
    problem === "blocked"
      ? ["The camera is blocked", "Allow camera access for this site in your browser's settings, or type the barcode instead."]
      : problem === "insecure"
        ? [
            "The camera needs a secure connection",
            "Browsers only lend the camera to pages served over HTTPS. Open Discurator at its https:// address, or type the barcode instead.",
          ]
        : ["No camera found", "This device has no camera the browser can use. Type the barcode instead."];
  return (
    <EmptyState
      icon={Camera}
      title={title}
      actions={
        <>
          <Button icon={Keyboard} variant="primary" onClick={onType}>
            Type barcode
          </Button>
          {problem !== "insecure" && <Button icon="retry" onClick={onRetry}>Retry</Button>}
        </>
      }
    >
      {line}
    </EmptyState>
  );
}

/** Where the next Copies go, chosen from the scan screen. */
function TargetDialog({
  open,
  onOpenChange,
  target,
  onTargetChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  target: Target;
  onTargetChange: (target: Target) => void;
}) {
  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      size="sm"
      title="Adding to"
      description="Every Copy you add goes here until you change it."
      cancel={false}
      action={
        <Button icon="check" variant="primary" onClick={() => onOpenChange(false)}>
          Done
        </Button>
      }
    >
      <Stack>
        <TargetFields target={target} onTargetChange={onTargetChange} />
      </Stack>
    </Dialog>
  );
}
