// The answer to a Mirror's large removal (#1201, #1172, ADR 0021; design:
// "A large removal"). When its source loses many Holdings at once, often
// because a disk isn't mounted, the Mirror pauses and asks. Keeping them is
// the safe answer and the main button, here and on the Mirror's own tab.
// Removing them is only on the page that lists them, and asks first.

import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Button,
  Confirm,
  type ListColumn,
  ListView,
  Notice,
  ObjectHeader,
  Row,
  Strong,
  Text,
  TextCell,
  TitleCell,
  toast,
  useRowsPerPage,
} from "kumimono";
import { CircleCheck, CirclePause, FolderTree, Trash2 } from "lucide-react";
import { useState } from "react";

import type { Removal, Removals } from "@/client";
import {
  getMediaLibraryQueryKey,
  listMediaLibraryRemovalsOptions,
  listUsersOptions,
  resumeMediaLibraryMutation,
} from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { loadError, Paging } from "@/components/browse/list-parts";
import { useMediaLibraries } from "@/components/jobs/hooks";
import { count, isMirror, type Mirror, seenAt, wouldGo } from "@/components/media-libraries/mirrors";
import { EmptyState } from "@/components/states";
import { nameList, useIsAdmin } from "@/lib/admin";
import { bytes, clockAndDay, daysSince, errorCode, errorMessage, formatNumber, shortDay } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";

/**
 * Answer for the Mirror; the page then goes by what the server says of it.
 * What's said of the answer is said from here, since the button that gave it
 * is gone once it's in.
 */
function useAnswer(mirror: Mirror, { done, failed }: { done: () => void; failed: (error: unknown) => void }) {
  const cache = useQueryClient();
  const path = { id: mirror.id };
  const refresh = () => {
    void cache.invalidateQueries({ queryKey: [{ _id: "listMediaLibraries" }] });
    void cache.invalidateQueries({ queryKey: [{ _id: "getMediaLibrary", path }] });
    void cache.invalidateQueries({ queryKey: [{ _id: "listMediaLibraryRemovals", path }] });
  };
  return useMutation({
    ...resumeMediaLibraryMutation(),
    onSuccess: (library) => {
      cache.setQueryData(getMediaLibraryQueryKey({ path }), library);
      done();
    },
    onError: failed,
    onSettled: refresh,
  });
}

function KeepButton({ mirror, removals }: { mirror: Mirror; removals: Removals }) {
  const answer = useAnswer(mirror, {
    done: () => toast.success(`Kept ${count(removals.holdings, "Holding")}`, { description: `${mirror.name} carries on.` }),
    failed: (error) => toast.danger("Couldn't keep them", { description: errorMessage(error) }),
  });
  return (
    <Button
      variant="primary"
      icon="check"
      busy={answer.isPending}
      onClick={() => answer.mutate({ path: { id: mirror.id }, body: { removals: "keep" } })}
    >
      {removals.holdings === 1 ? "Keep it" : `Keep all ${formatNumber(removals.holdings)}`}
    </Button>
  );
}

/** On the Mirror's own tab, while it's paused. */
export function PausedNotice({ mirror, from }: { mirror: Mirror; from: string }) {
  const admin = useIsAdmin();
  const { state, removals } = mirror.follows;
  if (state !== "paused" || !removals) return null;
  const { holdings } = removals;
  const one = holdings === 1;
  return (
    <Notice
      tone="warning"
      icon={CirclePause}
      title={`Paused: ${wouldGo(holdings, mirror.holding_count)} would be removed`}
      actions={
        <>
          {admin && <KeepButton mirror={mirror} removals={removals} />}
          <Button icon="show" link={<Link to="/media-libraries/$id/removals" params={{ id: String(mirror.id) }} />}>
            See what would go
          </Button>
        </>
      }
    >
      {from} lost {one ? "it" : "them all at once"}.{" "}
      {admin
        ? `If its disk wasn't mounted, keep ${one ? "it" : "them"}: nothing is lost, and once the disk is back ${
            one ? "it matches" : "they match"
          } again without copying. Until an Administrator answers, nothing is copied, renamed or removed here.`
        : `Nothing is copied, renamed or removed here until an Administrator says whether to keep ${one ? "it" : "them"}.`}
    </Notice>
  );
}

/** How long an answer is news, where the trash has no limit. */
const NEWS_DAYS = 30;

/**
 * What the last answer was, who gave it and when, while it still matters:
 * one to keep for as long as something is kept, one to remove until the
 * trash is emptied of it. Nothing while it's paused again.
 */
export function useAnswerText(mirror: Mirror, from: string): string | undefined {
  const { last_answer: last, state, kept_holdings } = mirror.follows;
  const users = useQuery({ ...listUsersOptions(), enabled: !!last }).data;
  const { nameOf } = useUserNames();
  if (!last || state === "paused") return undefined;
  const days = mirror.trash_retention_days;
  if (last.removals === "keep" ? kept_holdings === 0 : daysSince(last.answered_at) > (days ?? NEWS_DAYS)) return undefined;
  const admin = users?.find((user) => user.id === last.answered_by);
  const who = admin ? nameOf(admin) : "An Administrator";
  const at = seenAt(last.answered_at);
  if (last.removals === "keep") return `${who} chose to keep what ${from} had lost, ${at}.`;
  return `${who} chose to remove what ${from} had lost, ${at}. It can be restored from the trash${
    days == null ? "" : ` until ${goneOn(last.answered_at, days)}`
  }.`;
}

/** The day what went to the trash at `at` is deleted for good. */
function goneOn(at: string, days: number): string {
  return shortDay(new Date(new Date(at).getTime() + days * 86_400_000).toISOString(), { long: true });
}

/** The page that lists what would go, for every User; an Administrator answers here too. */
export function RemovalsPage({
  mirror,
  page,
  onPage,
}: {
  mirror: Mirror;
  page: number;
  onPage: (page: number | undefined) => void;
}) {
  const admin = useIsAdmin();
  const libraries = useMediaLibraries();
  // What the Administrator was asked about, so that a count that changes behind
  // the question isn't agreed to.
  const [asked, setAsked] = useState<Removals>();
  // How many the server was told when it said there were more by now.
  const [refused, setRefused] = useState<number>();
  const answer = useAnswer(mirror, {
    done: () => {
      toast.success(`Removing ${count(asked?.holdings ?? 0, "Holding")}`, { description: `Their files go to ${mirror.name}'s trash.` });
      setAsked(undefined);
    },
    failed: (error) => {
      // More went meanwhile, or someone else answered: the page says which.
      if (errorCode(error) === "conflict") setRefused(asked?.holdings);
      else toast.danger("Couldn't remove them", { description: errorMessage(error) });
      setAsked(undefined);
    },
  });
  const [size, setSize] = useState<number>();
  const pageSize = useRowsPerPage(size);
  const list = useQuery({
    ...listMediaLibraryRemovalsOptions({
      path: { id: mirror.id },
      query: { kept: false, limit: pageSize, offset: (page - 1) * pageSize },
    }),
    placeholderData: keepPreviousData,
  });

  const { follows, name } = mirror;
  const from = libraries.get(follows.source_media_library_id)?.name ?? "its source";
  const removals = follows.state === "paused" ? (follows.removals ?? undefined) : undefined;
  const answered = useAnswerText(mirror, from);
  const days = mirror.trash_retention_days;
  const rows = list.data?.removals ?? [];
  const total = list.data?.total ?? 0;
  const more = removals && refused !== undefined ? removals.holdings - refused : 0;
  const others = [...libraries.values()].filter(
    (other) =>
      other.id !== mirror.id &&
      isMirror(other) &&
      other.follows.source_media_library_id === follows.source_media_library_id &&
      other.follows.state === "paused",
  );

  const columns: ListColumn<Removal>[] = [
    {
      id: "title",
      header: "Title",
      phone: "title",
      cell: (removal) => (
        <TitleCell
          detail={removal.artist_credit?.display}
          // Without an Artist its Release was deleted, and has no page.
          {...(removal.artist_credit && { link: <Link to="/releases/$id" params={{ id: removal.release_id }} /> })}
        >
          {removal.title.display.value}
        </TitleCell>
      ),
    },
    {
      id: "folder",
      header: "Folder",
      phone: "meta",
      cell: (removal) => <TextCell mono>{removal.folder}</TextCell>,
    },
    {
      id: "files",
      header: "Files",
      width: "fit",
      phone: "status",
      cell: (removal) => <TextCell detail={bytes(removal.bytes)}>{count(removal.files, "file")}</TextCell>,
    },
  ];

  const title = removals
    ? `${count(removals.holdings, "Holding")} would be removed`
    : total > 0
      ? `${count(total, "Holding")} ${total === 1 ? "is" : "are"} on ${total === 1 ? "its" : "their"} way to the trash`
      : "Nothing would be removed now";

  return (
    <>
      <ObjectHeader
        title={title}
        summary={
          removals
            ? [
                bytes(removals.bytes),
                count(removals.files, "file"),
                `From ${name}`,
                follows.paused_at && `Paused since ${clockAndDay(follows.paused_at)}`,
              ]
            : [answered ?? `From ${name}`]
        }
        actions={
          removals ? (
            admin && (
              <>
                <KeepButton mirror={mirror} removals={removals} />
                <Button variant="danger-subtle" icon={Trash2} onClick={() => setAsked(removals)}>
                  {`Remove ${count(removals.holdings, "Holding")}…`}
                </Button>
              </>
            )
          ) : (
            <Button icon={FolderTree} link={<Link to="/media-libraries/$id" params={{ id: mirror.id }} />}>
              {`Open ${name}`}
            </Button>
          )
        }
      />

      {!admin && removals && (
        <AdminNotice>
          <Strong>Only an Administrator can say whether to keep them.</Strong>
        </AdminNotice>
      )}
      {removals && more > 0 && (
        <Notice tone="warning" title={`${formatNumber(more)} more ${more === 1 ? "has" : "have"} gone from ${from} since you opened this`}>
          Nothing was removed. The list now has all {formatNumber(removals.holdings)}, so look again before you answer.
        </Notice>
      )}
      {removals && (
        <Text size="small" muted>
          {from} no longer has them. Keeping them loses nothing, and you can still remove them later. Removing them moves
          their files to this Mirror's trash, where they can be restored{days == null ? "" : ` for ${count(days, "day")}`}.
          {others.length > 0 &&
            ` ${nameList(others.map((other) => other.name))} ${others.length === 1 ? "asks for its own answer" : "ask for their own answers"}.`}
        </Text>
      )}

      <ListView<Removal>
        label="Holdings"
        columns={columns}
        rows={rows}
        getRowId={(removal) => String(removal.holding_id ?? `${removal.release_id}:${removal.folder}`)}
        getRowLabel={(removal) => removal.title.display.value}
        loading={list.isPending}
        busy={list.isPlaceholderData}
        error={list.isError ? loadError("the Holdings", list.error, () => void list.refetch()) : undefined}
        empty={
          follows.kept_holdings > 0 ? (
            <EmptyState icon={CircleCheck} title={follows.kept_holdings === 1 ? "It's still here" : "They're all still here"}>
              {`${name} keeps ${count(follows.kept_holdings, "Holding")} that ${from} no longer has. If ${from} gets them back, they match again without copying.`}
            </EmptyState>
          ) : (
            <EmptyState icon={CircleCheck} title={`${name} has nothing that ${from} hasn't`}>
              When {from} loses many Holdings at once, they're listed here before anything is removed.
            </EmptyState>
          )
        }
      />
      {rows.length > 0 && (
        <Paging page={page} total={total} limit={pageSize} onPage={onPage} onPageSize={setSize} noun="Holdings" />
      )}

      {asked && (
        <Confirm
          open={!!removals}
          onOpenChange={(open) => !open && setAsked(undefined)}
          title={`Remove ${count(asked.holdings, "Holding")} from ${name}?`}
          description={`Their ${count(asked.files, "file")}, ${bytes(asked.bytes)}, go to its trash. ${
            days == null
              ? "You can restore them until the trash is emptied."
              : `You can restore them until ${goneOn(new Date().toISOString(), days)}, and then they're deleted for good.`
          } ${from} itself doesn't have them any more.`}
          action={`Remove ${count(asked.holdings, "Holding")}`}
          cancel="Cancel"
          danger
          busy={answer.isPending}
          onConfirm={() => answer.mutate({ path: { id: mirror.id }, body: { removals: "remove", holdings: asked.holdings } })}
        />
      )}
    </>
  );
}

/**
 * Remove what the Mirror kept, all of it: the server answers for them
 * together. Beside the kept ones on the Restore tab (#1202); not while it's
 * paused, when an answer is about others.
 */
export function RemoveKept({ mirror, from }: { mirror: Mirror; from: string }) {
  const { kept_holdings: kept, state } = mirror.follows;
  const days = mirror.trash_retention_days;
  // The number agreed to, so that one that changes behind the question isn't.
  const [asked, setAsked] = useState<number>();
  const answer = useAnswer(mirror, {
    done: () => {
      toast.success(`Removing ${count(asked ?? 0, "Holding")}`, { description: `Their files go to ${mirror.name}'s trash.` });
      setAsked(undefined);
    },
    failed: (error) => {
      toast.danger("Couldn't remove them", { description: errorMessage(error) });
      setAsked(undefined);
    },
  });
  if (kept === 0 || state === "paused") return null;
  return (
    <>
      <Row>
        <Button variant="danger-subtle" icon={Trash2} onClick={() => setAsked(kept)}>
          {`Remove ${kept === 1 ? "the kept Holding" : `all ${formatNumber(kept)} kept`}…`}
        </Button>
      </Row>
      {asked !== undefined && (
        <Confirm
          open
          onOpenChange={(open) => !open && setAsked(undefined)}
          title={`Remove ${count(asked, "Holding")} from ${mirror.name}?`}
          description={`${asked === 1 ? "Its" : "Their"} files go to its trash. ${
            days == null
              ? "You can restore them until the trash is emptied."
              : `You can restore them until ${goneOn(new Date().toISOString(), days)}, and then they're deleted for good.`
          } ${from} itself doesn't have ${asked === 1 ? "it" : "them"} any more.`}
          action={`Remove ${count(asked, "Holding")}`}
          cancel="Cancel"
          danger
          busy={answer.isPending}
          onConfirm={() => answer.mutate({ path: { id: mirror.id }, body: { removals: "remove", holdings: asked } })}
        />
      )}
    </>
  );
}
