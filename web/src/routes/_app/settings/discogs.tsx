// Settings › Discogs (#86): the User's Discogs account, connected once
// through the server's Discogs app (OAuth) so their Collections link to it
// without a token. Connecting goes to Discogs and comes back here with
// `?discogs=connected`, `denied` or `failed&message=…`, which is said once
// and dropped from the URL.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import {
  Badge,
  Button,
  Card,
  Confirm,
  Notice,
  Row,
  SectionHeading,
  Stack,
  Subheading,
  Text,
  TextLink,
  TextList,
  Time,
  toast,
} from "kumimono";
import { CircleCheck } from "lucide-react";
import { useEffect, useState } from "react";

import type { DiscogsConnection } from "@/client";
import {
  connectDiscogsMutation,
  disconnectDiscogsMutation,
  getDiscogsConnectionOptions,
} from "@/client/@tanstack/react-query.gen";
import { ErrorAlert, RowsSkeleton } from "@/components/states";
import { day, errorMessage } from "@/lib/format";

type Outcome = "connected" | "denied" | "failed";

export const Route = createFileRoute("/_app/settings/discogs")({
  validateSearch: (search: Record<string, unknown>): { discogs?: Outcome; message?: string } => ({
    discogs: ["connected", "denied", "failed"].includes(search.discogs as string)
      ? (search.discogs as Outcome)
      : undefined,
    message: typeof search.message === "string" ? search.message : undefined,
  }),
  component: Page,
});

function Page() {
  const { discogs, message } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const state = useQuery(getDiscogsConnectionOptions());

  // Back from Discogs: say how it went, once.
  useEffect(() => {
    if (!discogs) return;
    if (discogs === "connected") toast.success("Your Discogs account is connected");
    else if (discogs === "denied") toast.info("Nothing was connected: Discogs was told no");
    else toast.danger(message ?? "Your Discogs account couldn't be connected");
    void navigate({ search: {}, replace: true });
  }, [discogs, message, navigate]);

  return (
    <>
      <SectionHeading
        title="Discogs"
        description="Connect your Discogs account once, then link your Collections to it without a token."
      />
      {state.isPending ? (
        <RowsSkeleton rows={2} />
      ) : state.isError ? (
        <ErrorAlert title="Couldn't load your Discogs account" onRetry={() => void state.refetch()}>
          {errorMessage(state.error)}
        </ErrorAlert>
      ) : state.data.connection ? (
        <Connected connection={state.data.connection} />
      ) : state.data.available ? (
        <NotConnected />
      ) : (
        <Card title="Not available on this server" level={3}>
          <Text>
            Connecting needs a Discogs app set up on this server, which only whoever runs it can do. Until then, link
            each Collection with a personal access token, in its Discogs tab.
          </Text>
        </Card>
      )}
    </>
  );
}

function NotConnected() {
  const connect = useMutation({
    ...connectDiscogsMutation(),
    // Off to Discogs, which sends the browser back here.
    onSuccess: ({ authorize_url }) => window.location.assign(authorize_url),
  });
  return (
    <Card
      title="Not connected"
      level={3}
      actions={
        <Button icon="link" variant="primary" busy={connect.isPending || connect.isSuccess} onClick={() => connect.mutate({})}>
          Connect Discogs
        </Button>
      }
    >
      <Text>
        Discogs asks you to sign in there and let this server use your account. Your Collections then link to it in one
        click, and personal access tokens keep working.
      </Text>
      {connect.isError && <Notice tone="danger">{errorMessage(connect.error)}</Notice>}
    </Card>
  );
}

function Connected({ connection }: { connection: DiscogsConnection }) {
  const queryClient = useQueryClient();
  const [asking, setAsking] = useState(false);
  const disconnect = useMutation({
    ...disconnectDiscogsMutation(),
    onSuccess: ({ collections }) => {
      void queryClient.invalidateQueries();
      setAsking(false);
      toast.success(
        collections.length
          ? `Disconnected. ${collections.map((c) => c.name).join(", ")} need${collections.length === 1 ? "s" : ""} linking again.`
          : "Disconnected",
      );
    },
  });
  const linked = connection.collections;
  return (
    <>
      <Card
        title={`Connected as ${connection.username}`}
        level={3}
        description={`Since ${day(connection.connected_at)}`}
      >
        <Row>
          <Badge tone="success" icon={CircleCheck}>
            Verified <Time value={connection.verified_at} display="relative" />
          </Badge>
        </Row>
        <Stack gap="related">
          <Subheading level={4}>Collections linked through it</Subheading>
          {linked.length ? (
            <TextList
              items={linked.map((collection) => (
                <TextLink
                  key={collection.id}
                  link={<Link to="/collections/$id" params={{ id: collection.id }} search={{ tab: "discogs" }} />}
                >
                  {collection.name}
                </TextLink>
              ))}
            />
          ) : (
            <Text size="small" muted>
              None yet. In a Collection's Discogs tab, Link offers your account.
            </Text>
          )}
        </Stack>
        <Row>
          <Button variant="danger-subtle" icon="unbind" onClick={() => setAsking(true)}>
            Disconnect
          </Button>
        </Row>
      </Card>
      <Confirm
        actionIcon="unbind"
        open={asking}
        onOpenChange={(open) => {
          setAsking(open);
          if (!open) disconnect.reset();
        }}
        title={`Disconnect ${connection.username}?`}
        description={
          (linked.length
            ? `${linked.map((c) => c.name).join(", ")} will need linking again before ${linked.length === 1 ? "it reaches" : "they reach"} Discogs. `
            : "") +
          "Nothing changes on Discogs: to stop this server for good, revoke it there too (Settings › Applications)."
        }
        action="Disconnect"
        cancel="Cancel"
        danger
        busy={disconnect.isPending}
        notice={disconnect.isError ? <Notice tone="danger">{errorMessage(disconnect.error)}</Notice> : undefined}
        onConfirm={() => disconnect.mutate({})}
      />
    </>
  );
}
