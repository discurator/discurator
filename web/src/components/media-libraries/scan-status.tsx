// How a library's latest Scan is going, or went (#79; design: "Scan ·
// scanning, then matching"): reading the tree (the files so far, and Stop
// Scan, which stops its job), then matching its Found albums (how many are
// matched, with a guess at the time left when it looks up), and once done a
// summary line with what it changed. A failed Scan says why and that
// nothing changed.

import { useMutation } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Button, Card, Notice, ProgressBar, SummaryLine, SummaryLink, Text, Time, toast, ToneText } from "kumimono";

import type { MediaLibrary, Scan } from "@/client";
import { cancelJobMutation } from "@/client/@tanstack/react-query.gen";
import { sentence } from "@/components/suggested-links/text";
import { isAdminOnly } from "@/lib/admin";
import { useCollections } from "@/lib/catalogue";
import { bytes, errorMessage, formatNumber } from "@/lib/format";
import { stoppedInline } from "@/lib/stopped";

function n(value: number): string {
  return formatNumber(value);
}

/** "about 50 minutes": MusicBrainz answers about one question a second, one or two per album. */
function timeLeft(albums: number): string {
  const minutes = Math.ceil(albums / 60);
  if (minutes < 2) return "about a minute";
  if (minutes < 90) return `about ${minutes} minutes`;
  return `about ${Math.round(minutes / 60)} hours`;
}

export function ScanStatus({
  library,
  scan,
  pending,
}: {
  library: MediaLibrary;
  scan: Scan;
  /** Found albums waiting for review. */
  pending: number | undefined;
}) {
  const collections = useCollections();
  const stop = useMutation({
    ...cancelJobMutation(),
    onError: (error) => !isAdminOnly(error) && toast.danger("The Scan didn't stop", { description: errorMessage(error) }),
  });
  const choices = [
    scan.look_up ? "looking up on MusicBrainz and Discogs" : "only Releases here",
    scan.collection_id != null
      ? `new Digital Copies in ${collections.byId.get(scan.collection_id)?.name ?? "a Collection"}`
      : "Holdings only",
  ];

  if (scan.state === "running") {
    return (
      <Card
        title={`Scanning ${library.name}`}
        description={
          <>
            Started <Time value={scan.created_at} display="relative" /> · {choices.join(" · ")}
          </>
        }
        actions={
          scan.job_id != null && (
            <Button icon="stop" size="sm" disabled={stop.isPending} onClick={() => stop.mutate({ path: { id: scan.job_id! } })}>
              Stop Scan
            </Button>
          )
        }
      >
        <ProgressBar
          label="Reading files"
          amount={`${n(scan.files)} ${scan.files === 1 ? "file" : "files"}, ${bytes(scan.bytes)} so far`}
        />
        <Text size="small" muted>
          The Found albums come once its Agent has sent every file: the server needs them all to tell what moved from
          what's gone.
        </Text>
      </Card>
    );
  }

  if (scan.state === "failed" || scan.state === "cancelled") {
    return (
      <Notice
        tone={scan.state === "failed" ? "danger" : "neutral"}
        title={
          <>
            {scan.state === "failed" ? "The Scan failed" : `Scan ${stoppedInline(scan.stopped_by)}`}{" "}
            <Time value={scan.finished_at ?? scan.created_at} display="relative" />
          </>
        }
      >
        {scan.error ? `${sentence(scan.error)}. ` : ""}Nothing changed: a file the server didn't hear of would have looked gone.
        {pending ? " The Found albums of the Scans before it are still here to review." : ""}
      </Notice>
    );
  }

  const summary = scan.summary;
  const matching = scan.unmatched > 0 && pending != null && pending > 0;
  const matched = matching ? Math.max(0, pending - scan.unmatched) : 0;
  return (
    <>
      {matching && (
        <Card title={`Matching ${n(pending)} Found albums`}>
          <ProgressBar
            label={`${n(matched)} matched`}
            value={matched / pending}
            amount={`${n(scan.unmatched)} still to match`}
            note={`${scan.look_up ? `${sentence(timeLeft(scan.unmatched))} more. ` : ""}Review the matched ones meanwhile.`}
          />
        </Card>
      )}
      <SummaryLine
        parts={[
          <>
            Scanned <Time value={scan.finished_at ?? scan.created_at} display="relative" />
          </>,
          `${n(scan.files)} files, ${bytes(scan.bytes)}`,
          summary && `${n(summary.found_albums)} new Found ${summary.found_albums === 1 ? "album" : "albums"}`,
          !!summary?.moved && `${n(summary.moved)} moved`,
          !!summary?.changed && `${n(summary.changed)} changed`,
          !!summary?.missing && <ToneText tone="warning">{n(summary.missing)} missing</ToneText>,
          !!summary?.forgotten && (
            <ToneText tone="warning">
              {n(summary.forgotten)} {summary.forgotten === 1 ? "Holding" : "Holdings"} forgotten
            </ToneText>
          ),
          ...choices,
          <SummaryLink
            link={
              <Link
                to="/media-libraries/$id/scan"
                params={{ id: library.id }}
                search={{ view: "changes", scan: scan.id }}
              />
            }
          >
            See every change
          </SummaryLink>,
        ]}
      />
    </>
  );
}
