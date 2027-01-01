// Dialogs · link Discogs: linking a Collection to a Discogs account, through
// the User's Discogs connection (#86) or with a personal access token, or
// linking it again, and starting the first import straight after. "Use my
// Discogs account" comes first when the User has connected one.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Button,
  CheckboxField,
  Dialog,
  Field,
  Form,
  Notice,
  RadioCards,
  SecretField,
  Text,
  TextLink,
  TextList,
  toast,
} from "kumimono";
import { useId, useState } from "react";

import type { Collection } from "@/client";
import {
  getDiscogsConnectionOptions,
  getDiscogsLinkOptions,
  linkDiscogsMutation,
  startDiscogsImportMutation,
} from "@/client/@tanstack/react-query.gen";
import { errorMessage } from "@/lib/format";

export function LinkDiscogsDialog({
  collection,
  open,
  onOpenChange,
  onImported,
}: {
  collection: Collection;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** After linking and starting the import. */
  onImported?: () => void;
}) {
  const form = useId();
  const replacing = !!collection.discogs_username;
  const [token, setToken] = useState("");
  const connectionState = useQuery({ ...getDiscogsConnectionOptions(), enabled: open });
  const connection = connectionState.data?.connection;
  // The User's connection when they have one, unless they pick the token.
  const [picked, setPicked] = useState<"connection" | "token">();
  const how = connection ? (picked ?? "connection") : "token";
  const [andImport, setAndImport] = useState(true);
  const queryClient = useQueryClient();
  const link = useQuery({ ...getDiscogsLinkOptions({ path: { id: collection.id } }), enabled: open });
  const linking = useMutation(linkDiscogsMutation());
  const importing = useMutation(startDiscogsImportMutation());
  const busy = linking.isPending || importing.isPending;
  const error = linking.error ?? importing.error;

  const close = (next: boolean) => {
    if (next || busy) return;
    onOpenChange(false);
    setTimeout(() => {
      setToken("");
      setPicked(undefined);
      setAndImport(true);
      linking.reset();
      importing.reset();
    }, 200);
  };
  const noKey = !!link.data && !link.data.secret_key;
  const ready = !busy && !noKey && (how === "connection" || !!token.trim());
  const submit = async () => {
    if (!ready) return;
    try {
      const linked = await linking.mutateAsync({
        path: { id: collection.id },
        body: how === "connection" ? { connection: true } : { token: token.trim() },
      });
      void queryClient.invalidateQueries();
      const username = linked.username;
      if (!replacing && andImport) {
        await importing.mutateAsync({ path: { id: collection.id }, body: {} });
        toast.success(`Linked to ${username}. Importing its collection…`);
        onImported?.();
      } else {
        toast.success(replacing ? `Linked to ${username} again` : `Linked to ${username}`);
      }
      close(false);
    } catch {
      // Shown in the dialog.
    }
  };

  return (
    <Dialog
      open={open}
      onOpenChange={close}
      title={replacing ? `Link ${collection.name} to Discogs again` : `Link ${collection.name} to Discogs`}
      description="One Discogs account per Collection, and one Collection per account."
      notice={error ? <Notice tone="danger">{errorMessage(error)}</Notice> : undefined}
      action={
        <Button icon={replacing ? "retry" : "link"} variant="primary" type="submit" form={form} disabled={!ready} busy={busy}>
          {replacing ? "Link again" : andImport ? "Link and import" : "Link"}
        </Button>
      }
    >
      <Form id={form} onSubmit={() => void submit()}>
        {noKey && (
          <Notice tone="danger">
            The server has no secret key to store tokens with, so it can't link Collections. Whoever runs it needs to
            set one (see the deploy guide).
          </Notice>
        )}
        {connection && (
          <RadioCards
            label="Link with"
            options={[
              {
                value: "connection",
                label: `Use my Discogs account (${connection.username})`,
                description: "Connected in Settings › Discogs. No token needed.",
              },
              { value: "token", label: "Use a personal access token" },
            ]}
            value={how}
            onValueChange={(value) => {
              linking.reset();
              setPicked(value as "connection" | "token");
            }}
          />
        )}
        {how === "token" && (
          <TextList
            numbered
            items={[
              "On discogs.com, open Settings › Developers and generate a personal access token.",
              "Paste it here. It's stored encrypted and only used for this Collection.",
            ]}
          />
        )}
        {how === "token" && (
          <Field label="Personal access token">
            <SecretField
              value={token}
              onValueChange={(value) => {
                linking.reset();
                setToken(value);
              }}
            />
          </Field>
        )}
        {!connection && connectionState.data?.available && (
          <Text size="small" muted>
            Or <TextLink link={<Link to="/settings/discogs" />}>connect your Discogs account</TextLink> once in
            Settings, and link Collections to it without a token.
          </Text>
        )}
        {!replacing && (
          <CheckboxField
            label="Import its items as Suggested Copies"
            description="You review and accept them before anything is added."
            checked={andImport}
            onCheckedChange={setAndImport}
          />
        )}
      </Form>
    </Dialog>
  );
}
