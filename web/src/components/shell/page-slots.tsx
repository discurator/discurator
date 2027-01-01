// A page puts its one primary action, its other actions, and a summary line
// beside its title, into the shell's header:
//
//   <PagePrimary label="Add Copy" icon={Plus} link={<Link to="/add" />} />
//   <PageActions><Button variant="outline">Export</Button></PageActions>
//   <PageSummary parts={["1,284 Copies", "912 ripped"]} />
//
// A page whose name comes from its data (a Release's title) names itself
// with `usePageName(name)`: the breadcrumb and the window title show it.
//
// The Kit's `AppShell` owns the header's layout. `PageSlots` gathers what the
// page puts in it, and `app-shell.tsx` hands that to the Kit's `PageHeader`.

import type { Crumb, PrimaryAction } from "kumimono";
import { createContext, type ReactNode, useContext, useEffect, useLayoutEffect, useMemo, useState } from "react";

type Slots = {
  setPrimary: (primary: PrimaryAction | null) => void;
  setActions: (actions: ReactNode) => void;
  setSummary: (summary: ReactNode[] | null) => void;
  setCrumbs: (crumbs: Crumb[] | null) => void;
  setName: (name: string | undefined) => void;
  setParentName: (name: string | undefined) => void;
};

export const PageSlotsContext = createContext<Slots>({
  setPrimary: () => {},
  setActions: () => {},
  setSummary: () => {},
  setCrumbs: () => {},
  setName: () => {},
  setParentName: () => {},
});

/** What the current page put in the header. */
export type PageParts = {
  primary: PrimaryAction | null;
  actions: ReactNode;
  summary: ReactNode[] | null;
  crumbs: Crumb[] | null;
  name?: string;
  parentName?: string;
};

export const PagePartsContext = createContext<PageParts>({
  primary: null,
  actions: null,
  summary: null,
  crumbs: null,
});

/** Holds what the page puts in the header, for whoever reads `PagePartsContext`. */
export function PageSlots({ children }: { children: ReactNode }) {
  const [primary, setPrimary] = useState<PrimaryAction | null>(null);
  const [actions, setActions] = useState<ReactNode>(null);
  const [summary, setSummary] = useState<ReactNode[] | null>(null);
  const [crumbs, setCrumbs] = useState<Crumb[] | null>(null);
  const [name, setName] = useState<string>();
  const [parentName, setParentName] = useState<string>();
  // The setters never change, so the page doesn't draw again when the header does.
  const slots = useMemo(() => ({ setPrimary, setActions, setSummary, setCrumbs, setName, setParentName }), []);
  const parts = useMemo(
    () => ({ primary, actions, summary, crumbs, name, parentName }),
    [primary, actions, summary, crumbs, name, parentName],
  );
  return (
    <PageSlotsContext value={slots}>
      <PagePartsContext value={parts}>{children}</PagePartsContext>
    </PageSlotsContext>
  );
}

/** Keeps `value` in a slot while mounted, as the page last drew it. */
function useSlot<T>(set: (value: T | null) => void, value: T | null) {
  useLayoutEffect(() => {
    set(value);
  });
  useLayoutEffect(() => () => set(null), [set]);
}

/**
 * The page's one primary action: a primary button with its icon and label on
 * desktops, and a 44px square beside search in the header on phones.
 */
export function PagePrimary(props: PrimaryAction) {
  useSlot(useContext(PageSlotsContext).setPrimary, props);
  return null;
}

export function PageActions({ children }: { children: ReactNode }) {
  useSlot(useContext(PageSlotsContext).setActions, children);
  return null;
}

/** Counts beside the title; on phones, they open the content. */
export function PageSummary({ parts }: { parts: ReactNode[] }) {
  useSlot(useContext(PageSlotsContext).setSummary, parts);
  return null;
}

/** The way to what the page shows, in place of its title, where that depends on more than its route. */
export function PageCrumbs({ crumbs }: { crumbs: Crumb[] }) {
  useSlot(useContext(PageSlotsContext).setCrumbs, crumbs);
  return null;
}

/** Name the page, for its breadcrumb and the window title, while mounted. */
export function usePageName(name: string | undefined) {
  const { setName } = useContext(PageSlotsContext);
  useEffect(() => {
    setName(name);
    return () => setName(undefined);
  }, [name, setName]);
}

/**
 * Name the page the breadcrumb's nearest crumb is, from the page's data (the
 * Release a Pull page is of, #874), while mounted.
 */
export function useParentName(name: string | undefined) {
  const { setParentName } = useContext(PageSlotsContext);
  useEffect(() => {
    setParentName(name);
    return () => setParentName(undefined);
  }, [name, setParentName]);
}
