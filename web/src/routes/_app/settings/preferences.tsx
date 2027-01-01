import { createFileRoute } from "@tanstack/react-router";
import { PreferencesSection, SectionHeading } from "kumimono";
import { CalendarDays, Palette, Rows3 } from "lucide-react";

import { pageSizes } from "@/lib/list-views";

export const Route = createFileRoute("/_app/settings/preferences")({
  component: Page,
});

/** The formats offered, beside the browser's own. */
const locales = ["en-GB", "en-US", "de-DE", "es-ES", "fi-FI", "fr-FR", "it-IT", "ja-JP", "nl-NL", "sv-SE"];

// The Kit's Names says whose names: which form of titles and Artists' names
// shows is Names and Variants, the page beside this one.
function Page() {
  return (
    <>
      <SectionHeading
        title="Preferences"
        description="How Discurator looks and reads for you, wherever you sign in."
      />
      <PreferencesSection
        icons={{ appearance: Palette, datesAndTimes: CalendarDays, lists: Rows3 }}
        labels={{ mode: "Theme", names: "Users' names" }}
        locales={locales}
        pageSizes={pageSizes}
      />
    </>
  );
}
