// The warning over a token that the server shows only once.

import { Notice } from "kumimono";

export function ShownOnce({ children }: { children: string }) {
  return (
    <Notice tone="warning" role="note">
      {children}
    </Notice>
  );
}
