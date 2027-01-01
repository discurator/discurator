import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { Card, Form, FormFooter, PreviewLayout, SectionHeading, Stack, Text, toast } from "kumimono";
import { Eye, Languages } from "lucide-react";
import { useState } from "react";

import { getReleaseOptions, meOptions, updatePreferencesMutation } from "@/client/@tanstack/react-query.gen";
import { useNamingPreview } from "@/components/settings/naming-preview";
import { ReleasePicker, usePreviewRelease } from "@/components/settings/release-picker";
import { VariantPreferenceList, withoutOriginal } from "@/components/settings/variant-preferences";
import { errorMessage } from "@/lib/format";

export const Route = createFileRoute("/_app/settings/names")({
  component: Page,
});

function Page() {
  const me = useQuery(meOptions());
  const saved = withoutOriginal(me.data?.preferences.display_variants ?? []);
  const [draft, setDraft] = useState<string[] | undefined>();
  const entries = draft ?? saved;
  const changed = draft != null && draft.join("\n") !== saved.join("\n");
  const release = usePreviewRelease();
  // The preview resolves names by the same rule, so it also checks the list
  // before it is saved.
  const preview = useNamingPreview(
    release.id == null ? undefined : { release_id: release.id, tag_variants: entries },
  );
  const queryClient = useQueryClient();
  const save = useMutation({
    ...updatePreferencesMutation(),
    onSuccess: async () => {
      setDraft(undefined);
      // Every name on every page is resolved by the server for this User,
      // and lists sort by it: refetch everything.
      await queryClient.invalidateQueries();
      toast.success("Saved. Names now show in the forms you picked.");
    },
  });
  const shown = preview.data?.files[0]?.tags;
  return (
    <>
      <SectionHeading
        title="Names and Variants"
        description="Which form of titles and names you see. The first form a name has wins; the Original is always the last resort, and shows beneath."
      />
      <PreviewLayout
        icon={Eye}
        title="You'll see"
        preview={<YoullSee release={release} preview={preview} />}
        summary={shown && `${shown.album} · ${shown.album_artist}`}
      >
        <Form
          label="Names and Variants"
          dirty={changed}
          onSubmit={() => save.mutate({ body: { display_variants: entries } })}
        >
          <Card
            icon={Languages}
            title="Preferred Variants"
            footer={<FormFooter busy={save.isPending} onCancel={() => setDraft(undefined)} />}
          >
            <VariantPreferenceList
              label="Show names in"
              value={entries}
              onChange={(next) => {
                save.reset();
                setDraft(next);
              }}
              error={
                save.isError
                  ? errorMessage(save.error)
                  : preview.isError && changed
                    ? errorMessage(preview.error)
                    : undefined
              }
            />
          </Card>
        </Form>
      </PreviewLayout>
    </>
  );
}

/**
 * A Release as these preferences would show it. The naming preview's tag
 * names are resolved by the same rule, so it answers before saving.
 */
function YoullSee({
  release,
  preview,
}: {
  release: ReturnType<typeof usePreviewRelease>;
  preview: ReturnType<typeof useNamingPreview>;
}) {
  const original = useQuery({
    ...getReleaseOptions({ path: { id: release.id ?? 0 } }),
    enabled: release.id != null,
  });
  const tags = preview.data?.files[0]?.tags;
  const originalLine = original.data && [original.data.title.original, original.data.artist_credit.original];
  if (release.id === null) {
    return (
      <Text size="small" muted>
        Add a Release to see how its names show.
      </Text>
    );
  }
  return (
    <Stack>
      {release.id != null && <ReleasePicker release={release} />}
      {preview.isError ? (
        <Text size="small" muted>
          Fix the list to see a preview.
        </Text>
      ) : tags ? (
        <>
          <Stack gap="title">
            <Text strong>{tags.album}</Text>
            <Text size="small">{tags.album_artist}</Text>
          </Stack>
          {originalLine && (originalLine[0] !== tags.album || originalLine[1] !== tags.album_artist) && (
            <Text size="small" muted>
              Original: {originalLine[0]} · {originalLine[1]}
            </Text>
          )}
        </>
      ) : (
        <Text size="small" muted>
          Loading…
        </Text>
      )}
    </Stack>
  );
}
