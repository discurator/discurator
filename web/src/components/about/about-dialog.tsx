// About Discurator (#728): the mark, the versions (from `GET /api/version`,
// #773), the copyright and licence (ADR 0015), and where the project lives.
// Opened from the User menu.

import { useQuery } from "@tanstack/react-query";
import { AboutDialog as KitAboutDialog } from "kumimono";

import { getApiVersionOptions } from "@/client/@tanstack/react-query.gen";
import { Logo } from "@/components/shell/logo";
import { guide } from "@/lib/guide";

/** The project's home page. */
export const WEBSITE_URL = "https://discurator.org/";

/**
 * The project's public repository. The image on ghcr.io is the one CI builds
 * for the private registry too, so every build links there (#1446).
 */
export const PROJECT_URL = "https://github.com/discurator/discurator";

/** The web app's own build, when it was known at build time. */
export const webVersion: string | null = __DISCURATOR_WEB_VERSION__;

/** The years of the copyright: from the first release to this build (#1444). */
const COPYRIGHT_YEARS = __DISCURATOR_BUILD_YEAR__ > 2026 ? `2026–${__DISCURATOR_BUILD_YEAR__}` : "2026";

/**
 * Where this version's release notes are: a release's tag (tags are the bare
 * `X.Y.Z`), or for a development build, which has none yet, the releases.
 */
export function releaseNotes(version: string): { href: string; label: string } {
  const release = /^\d+\.\d+\.\d+$/.test(version);
  return release
    ? { href: `${PROJECT_URL}/releases/tag/${version}`, label: `Release notes for ${version}` }
    : { href: `${PROJECT_URL}/releases`, label: "Releases" };
}

export function AboutDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const versions = useQuery({ ...getApiVersionOptions(), enabled: open }).data;
  const server = versions?.version;
  return (
    <KitAboutDialog
      open={open}
      onOpenChange={onOpenChange}
      logo={<Logo />}
      name="Discurator"
      description="A self-hosted CD collection tracker and media library."
      versions={[
        { label: "Version", value: server },
        { label: "API", value: versions?.api_version },
        // Only worth saying when the page is of another build than the server.
        ...(webVersion && server && webVersion !== server ? [{ label: "Web app", value: webVersion }] : []),
      ]}
      links={[
        { label: "Website", href: WEBSITE_URL },
        { label: "Documentation", href: `${guide}/` },
        { label: "Source code", href: PROJECT_URL },
        { label: "Issues", href: `${PROJECT_URL}/issues` },
        ...(server ? [releaseNotes(server)] : []),
        { label: "API documentation (OpenAPI)", href: "/openapi.json" },
      ]}
    >
      © {COPYRIGHT_YEARS} The Discurator contributors · MIT License
    </KitAboutDialog>
  );
}
