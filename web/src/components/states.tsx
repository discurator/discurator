// Empty, loading and error states, on the Kit's. Pages compose these rather
// than inventing their own.

import { type ErrorComponentProps, Link, useRouter } from "@tanstack/react-router";
import {
  Button,
  ItemRow,
  ItemRows,
  EmptyState as KitEmptyState,
  Notice,
  PageError,
  RetryButton,
  Skeleton,
  type SkeletonWidth,
  StandalonePage,
} from "kumimono";
import { LibraryBig } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";

import { Logo } from "@/components/shell/logo";

/** Nothing to show: an icon, a title, a line that says what to do, and the actions that do it. */
export function EmptyState(props: {
  icon: LucideIcon;
  title: string;
  children?: ReactNode;
  actions?: ReactNode;
}) {
  return <KitEmptyState {...props} />;
}

/** Something failed to load: what happened, what to do, and Retry. */
export function ErrorAlert({
  title,
  children,
  onRetry,
  retryLabel,
}: {
  title: string;
  children: ReactNode;
  onRetry?: () => void;
  /** The button's label: "Reload" for a save refused as out of date. */
  retryLabel?: string;
}) {
  return (
    <Notice
      tone="danger"
      title={title}
      actions={onRetry && <RetryButton onClick={onRetry} label={retryLabel} />}
    >
      {children}
    </Notice>
  );
}

const skeletonWidths: SkeletonWidth[] = ["2/3", "1/2", "3/4", "1/2", "1/3", "2/3"];

/** Skeleton rows, for a list's first load only (later loads keep the rows). */
export function RowsSkeleton({ rows = 6 }: { rows?: number }) {
  return (
    <ItemRows label="Loading">
      {Array.from({ length: rows }, (_, i) => (
        <ItemRow key={i} title="" description={<Skeleton width={skeletonWidths[i % skeletonWidths.length]} />}>
          <Skeleton width="1/4" />
        </ItemRow>
      ))}
    </ItemRows>
  );
}

/** A route's loader or guard threw: say so, and offer to try again. */
export function RouteError({ error, reset }: ErrorComponentProps) {
  const router = useRouter();
  // The generated client throws the server's `{code, message}`; anything
  // else means no answer (a network error, or the proxy's 502).
  const unreachable = !(error && typeof error === "object" && "code" in error);
  return (
    <PageError
      title={unreachable ? "Couldn't reach the server" : "Something went wrong"}
      onRetry={() => {
        reset();
        void router.invalidate();
      }}
    >
      {unreachable
        ? "The server didn't answer. Check that it's running, then try again."
        : (error as { message?: string }).message || "The server answered with an error. Try again."}
    </PageError>
  );
}

/** A path the app has no page for, which shows without the shell. */
export function NotFound() {
  return (
    <StandalonePage logo={<Logo />} title="Nothing here" description="There's no page at this address.">
      <Button icon={LibraryBig} link={<Link to="/browse" />}>Go to Browse</Button>
    </StandalonePage>
  );
}
