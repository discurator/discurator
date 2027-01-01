import {
  Disc3,
  DiscAlbum,
  FolderTree,
  History,
  Layers,
  LibraryBig,
  Link2,
  ListChecks,
  type LucideIcon,
  MapPin,
  MicVocal,
  ScanBarcode,
  Settings,
} from "lucide-react";

import type { Crumb } from "@/routes/__root";
import type { FileRoutesByTo } from "@/routeTree.gen";

/** Whether `pathname` is `path` or a page under it. */
export function isUnder(pathname: string, path: string): boolean {
  return pathname === path || pathname.startsWith(`${path}/`);
}

export type NavItem = {
  to: keyof FileRoutesByTo;
  label: string;
  icon: LucideIcon;
  /** Other paths it is active on, with the pages under them: a Copy's `/copies/<id>` is Copies'. */
  also?: string[];
  /**
   * A list that pages sit under (a Release's page is under Releases): from
   * one of them, the item leads back to the list as the User left it (#407).
   */
  list?: Crumb["to"];
};

export type NavGroup = { label: string; items: NavItem[] };

/** The sidebar's nav, one level, in groups under small headings (#528). */
export const navGroups: NavGroup[] = [
  {
    label: "Browse",
    items: [
      { to: "/browse", label: "Copies", icon: LibraryBig, also: ["/copies"], list: "/browse" },
      { to: "/releases", label: "Releases", icon: DiscAlbum, list: "/releases" },
      { to: "/artists", label: "Artists", icon: MicVocal, list: "/artists" },
      { to: "/locations", label: "Locations", icon: MapPin },
      { to: "/media-libraries", label: "Media libraries", icon: FolderTree },
    ],
  },
  {
    label: "Add",
    items: [
      { to: "/add", label: "Add Copy", icon: ScanBarcode },
      { to: "/ripping", label: "Ripping", icon: Disc3 },
    ],
  },
  {
    label: "Manage",
    items: [
      { to: "/collections", label: "Collections", icon: Layers },
      { to: "/jobs", label: "Jobs", icon: ListChecks },
      { to: "/suggested-links", label: "Suggested links", icon: Link2 },
      { to: "/recent-changes", label: "Recent Changes", icon: History },
      { to: "/settings", label: "Settings", icon: Settings },
    ],
  },
];

/** Every nav item, in order: search's "Go to". */
export const nav: NavItem[] = navGroups.flatMap((group) => group.items);

/** Whether the page at `pathname` is the item's, or under it. */
export function isActive(item: NavItem, pathname: string): boolean {
  return [item.to, ...(item.also ?? [])].some((path) => isUnder(pathname, path));
}
