// The Release page's Files tab ("Release · Files: Holdings and Rips"): a
// notice when only a Mirror still has its files (#1202), a warning for each
// Holding whose paths are out of date, then two equal
// columns, the Holdings (and a rename preview) beside the Rips by Disc (and
// a Rip's log). On phones they stack. A Holding's Sheet opens over it.

import { useLocation, useNavigate, useRouter } from "@tanstack/react-router";
import { Button, DetailColumns, Notice, Stack } from "kumimono";
import { useState } from "react";

import type { Holding, Release } from "@/client";
import { useMediaLibraries } from "@/components/jobs/hooks";
import { HoldingSheet } from "@/components/media-libraries/holding-sheet";
import { HoldingsCard, libraryName, RenamePreview, useReleaseHoldings } from "@/components/release/holdings";
import { OnlyInMirrors, useOnlyInMirrors } from "@/components/release/only-in-mirror";
import { RipLogCard, RipsCard, useReleaseRips } from "@/components/release/rips";
import { useIsAdmin } from "@/lib/admin";

/** The Holdings whose paths no longer match their library's patterns: the Files tab's count. */
export function outOfDate(holdings: readonly Holding[] | undefined): Holding[] {
  return (holdings ?? []).filter((h) => h.paths_out_of_date);
}

export function FilesTab({ release, open }: { release: Release; /** The Holding whose Sheet is open. */ open?: number }) {
  const holdings = useReleaseHoldings(release);
  const rips = useReleaseRips(release);
  const inMirrors = useOnlyInMirrors(release);
  const libraries = useMediaLibraries();
  const admin = useIsAdmin();
  const [renaming, setRenaming] = useState<number>();
  const [log, setLog] = useState<number>();
  const opened = holdings.data?.find((h) => h.id === open);
  const closeHolding = useCloseHolding();
  const renamed = holdings.data?.find((h) => h.id === renaming);
  const logged = log == null ? undefined : rips.byId.get(log);
  return (
    <Stack>
      <OnlyInMirrors items={inMirrors} />
      {outOfDate(holdings.data).map((holding) => (
        <Notice
          key={holding.id}
          tone="warning"
          title={`Paths out of date in ${libraryName(libraries.get(holding.media_library_id))}`}
          actions={
            admin && renaming !== holding.id ? (
              <Button icon="show" size="sm" onClick={() => setRenaming(holding.id)}>
                Preview rename
              </Button>
            ) : undefined
          }
        >
          The Release's names, or the library's patterns, changed after these files were named, so the folder and file
          names no longer match.
          {!admin && " An Administrator can rename them to match."}
        </Notice>
      ))}
      <DetailColumns
        start={
          <Stack>
            <HoldingsCard holdings={holdings} rips={rips.byId} lost={inMirrors.length > 0} />
            {renamed && (
              <RenamePreview release={release} holding={renamed} onClose={() => setRenaming(undefined)} />
            )}
          </Stack>
        }
        end={
          <Stack>
            <RipsCard
              release={release}
              rips={rips}
              hasFiles={(holdings.data?.length ?? 0) > 0}
              open={log}
              onOpen={(id) => setLog(log === id ? undefined : id)}
            />
            {logged && <RipLogCard rip={logged} onClose={() => setLog(undefined)} />}
          </Stack>
        }
      />
      <HoldingSheet
        id={open}
        row={undefined}
        libraryName={libraryName(opened && libraries.get(opened.media_library_id))}
        onRelease
        onClose={closeHolding}
      />
    </Stack>
  );
}

/** Closes the Holding's Sheet: back in history when it was opened here. */
function useCloseHolding() {
  const navigate = useNavigate();
  const router = useRouter();
  const { holdingSheet } = useLocation().state;
  return () => {
    if (holdingSheet) router.history.back();
    else void navigate({ to: ".", search: (prev) => ({ ...prev, holding: undefined }), replace: true });
  };
}
