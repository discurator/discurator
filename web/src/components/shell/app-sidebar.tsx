// The sidebar's parts, drawn by the Kit's `AppShell`: the Collection scope
// switcher, the nav, and at the foot the Copies in scope and the User menu.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate, useRouterState } from "@tanstack/react-router";
import {
  Badge,
  MenuItem,
  NavGroup,
  NavItem,
  ObjectLine,
  Row,
  SidebarStatus,
  SidebarSwitcher,
  Text,
  UserMenu,
} from "kumimono";
import { Info, Layers, LibraryBig, Settings } from "lucide-react";
import { type ReactNode, useState } from "react";

import {
  listCollectionsOptions,
  listJobsOptions,
  listSuggestedLinksOptions,
  logoutMutation,
  meOptions,
} from "@/client/@tanstack/react-query.gen";
import { AboutDialog } from "@/components/about/about-dialog";
import { activeQuery } from "@/components/jobs/jobs";
import { useBackTo } from "@/components/shell/back-link";
import { isActive, navGroups } from "@/components/shell/nav";
import { forgetAddSession } from "@/components/add/session";
import { forgetPreferences } from "@/lib/preferences";
import { formatNumber } from "@/lib/format";
import { openList } from "@/lib/list-views";
import { useScope } from "@/lib/scope";
import { useUserNames } from "@/lib/user-names";

/** The nav, one level in groups under small headings (#528). */
export function Nav() {
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const backTo = useBackTo();
  // The Jobs not finished yet, as the status bar has them.
  const activeJobs = useQuery(listJobsOptions({ query: activeQuery })).data?.total;
  // The Suggested links to review (#700).
  const toReview = useQuery(listSuggestedLinksOptions({ query: { limit: 1 } })).data?.total;
  const counts: Record<string, { count?: number; countLabel: string }> = {
    "/suggested-links": { count: toReview || undefined, countLabel: "to review" },
    "/jobs": { count: activeJobs || undefined, countLabel: "Jobs not finished" },
  };
  return navGroups.map((group) => (
    <NavGroup key={group.label} label={group.label}>
      {group.items.map((item) => {
        const { to, label, icon, list } = item;
        const active = isActive(item, pathname);
        return (
          <NavItem
            key={to}
            icon={icon}
            label={label}
            active={active}
            {...counts[to]}
            link={
              // From a page under its list, back to the list as the User left it (#407).
              <Link
                to={list ?? to}
                state={openList}
                onClick={list && active && pathname !== list ? backTo(list) : undefined}
              />
            }
          />
        );
      })}
    </NavGroup>
  ));
}

/** "All Collections", or one; the listings follow it. */
export function ScopeSwitcher() {
  const collections = useQuery(listCollectionsOptions());
  const { scope, setScope } = useScope();
  const { nameOf } = useUserNames();
  const current = collections.data?.find((c) => c.id === scope);
  return (
    <SidebarSwitcher
      name="Collection scope"
      icon={Layers}
      // A remembered Collection that is gone (deleted, or never this server's).
      label={current?.name ?? "All Collections"}
      value={current ? String(current.id) : "all"}
      onValueChange={(value) => setScope(value === "all" ? "all" : Number(value))}
      loading={collections.isPending}
      onRetry={collections.isError ? () => void collections.refetch() : undefined}
      options={[
        { value: "all", label: "All Collections" },
        ...(collections.data?.length ? ["separator" as const] : []),
        ...(collections.data ?? []).map((collection) => ({
          value: String(collection.id),
          label: collection.name,
          detail: nameOf(collection.owner),
        })),
      ]}
    />
  );
}

/** The sidebar's foot: the Copies in scope, then the User menu. */
export function SidebarFoot() {
  return (
    <>
      <CopyCount />
      <AccountMenu />
    </>
  );
}

/**
 * How many Copies are in scope, linked to them as the nav's Copies item is
 * (#1139). The icon is what the link shows when the sidebar is folded.
 */
function CopyCount() {
  const collections = useQuery(listCollectionsOptions());
  const { scope } = useScope();
  if (!collections.data) return null;
  const inScope = scope === "all" ? collections.data : collections.data.filter((c) => c.id === scope);
  const copies = inScope.reduce((sum, c) => sum + c.copy_count, 0);
  return (
    <SidebarStatus icon={LibraryBig} link={<Link to="/browse" state={openList} />}>
      {formatNumber(copies)} {copies === 1 ? "Copy" : "Copies"}
    </SidebarStatus>
  );
}

/** "AM" of "Alex Moreau", and "A" of "alex". */
const initials = (name: string) =>
  name
    .split(/\s+/)
    .slice(0, 2)
    .map((word) => word.charAt(0).toUpperCase())
    .join("");

/**
 * Under the User's name: the name that their choice leaves out, then the
 * Administrator badge, which stays whole when the name is cut. The Kit's
 * `UserMenu` has its badge beside the name, and its second line cuts all
 * that's in it, so this is the Kit's `ObjectLine`, as wide as what it has.
 */
function accountDetail(other: string | undefined, admin: boolean): ReactNode {
  const badge = admin ? <Badge tone="info">Administrator</Badge> : undefined;
  if (!other) return badge;
  if (!badge) return other;
  return (
    <Row>
      <ObjectLine
        title={
          <Text size="small" muted truncate>
            {other}
          </Text>
        }
        status={badge}
      />
    </Row>
  );
}

function AccountMenu() {
  const me = useQuery(meOptions());
  const signOut = useSignOut();
  const { nameOf, otherName } = useUserNames();
  const [about, setAbout] = useState(false);
  const shown = me.data ? nameOf(me.data) : "";
  return (
    <>
      <UserMenu
        name={shown}
        // Of the name that shows. With both, that's the full name.
        initials={initials(shown === me.data?.username ? shown : (me.data?.name ?? ""))}
        detail={me.data && accountDetail(otherName(me.data), me.data.is_admin)}
        modeLabel="Theme"
        signOut={{ onSelect: () => !signOut.isPending && signOut.mutate({}) }}
      >
        <MenuItem icon={Settings} link={<Link to="/settings" />}>
          Settings
        </MenuItem>
        <MenuItem icon={Info} onSelect={() => setAbout(true)}>
          About Discurator
        </MenuItem>
      </UserMenu>
      <AboutDialog open={about} onOpenChange={setAbout} />
    </>
  );
}

function useSignOut() {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  return useMutation({
    ...logoutMutation(),
    onSuccess: async () => {
      await navigate({ to: "/sign-in", search: { signed_out: true }, replace: true });
      forgetPreferences();
      forgetAddSession();
      queryClient.clear();
    },
  });
}
