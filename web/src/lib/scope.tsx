// The Collection scope: all Collections, or one. Picked in the sidebar
// header and remembered in this browser; Browse and the other listings read
// it.

import {
  createContext,
  type ReactNode,
  useCallback,
  useContext,
  useMemo,
  useState,
} from "react";

/** `"all"`, or a Collection's id. */
export type Scope = "all" | number;

const storageKey = "discurator.scope";

type ScopeContext = { scope: Scope; setScope: (scope: Scope) => void };

const Context = createContext<ScopeContext>({
  scope: "all",
  setScope: () => {},
});

export function useScope(): ScopeContext {
  return useContext(Context);
}

export function ScopeProvider({ children }: { children: ReactNode }) {
  const [scope, setScopeState] = useState<Scope>(read);
  const setScope = useCallback((next: Scope) => {
    setScopeState(next);
    try {
      localStorage.setItem(storageKey, String(next));
    } catch {
      // Private windows may refuse; the scope then lasts for this visit.
    }
  }, []);
  const value = useMemo(() => ({ scope, setScope }), [scope, setScope]);
  return <Context value={value}>{children}</Context>;
}

function read(): Scope {
  try {
    const stored = Number(localStorage.getItem(storageKey));
    return Number.isInteger(stored) && stored > 0 ? stored : "all";
  } catch {
    return "all";
  }
}
