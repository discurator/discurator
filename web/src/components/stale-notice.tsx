// What an editor says when its save was refused because someone saved the
// same thing meanwhile (`@/lib/revision`): Reload fetches theirs and keeps
// the draft.

import { Button, Notice } from "kumimono";
import { useState } from "react";

import { staleMessage } from "@/lib/revision";

export function StaleNotice({ what, onReload }: { what: string; onReload: () => Promise<unknown> }) {
  const [busy, setBusy] = useState(false);
  return (
    <Notice
      tone="warning"
      role="alert"
      actions={
        <Button
          icon="retry"
          busy={busy}
          onClick={() => {
            setBusy(true);
            void onReload().finally(() => setBusy(false));
          }}
        >
          Reload
        </Button>
      }
    >
      {staleMessage(what)}
    </Notice>
  );
}
