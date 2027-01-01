// What a list of Copies says when its search and filters leave none.

import { Button, EmptyState } from "kumimono";
import { SearchX } from "lucide-react";

import type { Scope } from "@/lib/scope";

import { type BrowseSearch, filterCount } from "./search";

export function NoCopiesMatch({ search, scope, reset }: { search: BrowseSearch; scope: Scope; reset: () => void }) {
  return (
    <EmptyState icon={SearchX} title="No Copies match" actions={<Button icon="reset" onClick={reset}>Reset filters</Button>}>
      {search.q
        ? `Nothing matches “${search.q}”${filterCount(search, scope) > 0 ? " with these filters" : ""}. Try another search, or fewer filters.`
        : "Nothing matches these filters. Try fewer filters."}
    </EmptyState>
  );
}
