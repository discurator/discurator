import { Notice, StandalonePage, TextLink } from "kumimono";

import { Logo } from "@/components/shell/logo";
import { plainHttpGuide } from "@/lib/auth";

/** Over plain HTTP the browser would drop the session's cookie, so no sign-in could work here (#1331). */
export function NeedsHttps({ title }: { title: string }) {
  return (
    <StandalonePage logo={<Logo />} title={title}>
      <Notice tone="warning" role="note" title="Signing in needs HTTPS">
        This page came over plain HTTP, where your browser won't keep you signed in. Open Discurator at its https://
        address. If it has none, whoever runs this server can{" "}
        <TextLink href={plainHttpGuide}>set up HTTPS, or allow plain HTTP on a home network</TextLink>.
      </Notice>
    </StandalonePage>
  );
}
