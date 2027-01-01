// Settings › Security (#1337, ADR 0023): how the User signs in. A card for
// their password, one for two-factor (#1339), and one for the identity
// provider, which they connect and disconnect. Connecting goes to the provider, and the server sends the
// browser back here with `?identity_provider=` and one word for how it went.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import {
  Badge,
  Button,
  Card,
  Code,
  Confirm,
  Dialog,
  Field,
  Form,
  Notice,
  SecretField,
  SectionHeading,
  Text,
  toast,
} from "kumimono";
import { CircleCheck, KeyRound, LogIn } from "lucide-react";
import { useEffect, useId, useState } from "react";

import {
  changePasswordMutation,
  connectIdentityProviderMutation,
  disconnectIdentityProviderMutation,
  getSignInOptionsOptions,
  meOptions,
  meQueryKey,
} from "@/client/@tanstack/react-query.gen";
import { TwoFactorCard } from "@/components/settings/two-factor";
import { type NewPassword, NewPasswordFields, noNewPassword } from "@/components/sign-in/new-password-fields";
import { ErrorAlert, RowsSkeleton } from "@/components/states";
import { errorCode, errorMessage } from "@/lib/format";

export const Route = createFileRoute("/_app/settings/security")({
  validateSearch: (search: Record<string, unknown>): { identity_provider?: string } => ({
    identity_provider: typeof search.identity_provider === "string" ? search.identity_provider : undefined,
  }),
  component: Page,
});

function Page() {
  const { identity_provider: outcome } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const me = useQuery(meOptions());
  const options = useQuery(getSignInOptionsOptions());
  const provider = options.data?.identity_provider;
  // Kept after the outcome has left the URL, so that a reload doesn't say it again.
  const [refused, setRefused] = useState<string>();

  useEffect(() => {
    if (!outcome || !options.data) return;
    const name = provider?.name ?? "single sign-on";
    if (outcome === "connected") toast.success(`Connected: you can sign in with ${name} now`);
    else setRefused(outcome);
    void navigate({ search: {}, replace: true });
  }, [outcome, options.data, provider, navigate]);

  const failed = me.error ?? options.error;
  return (
    <>
      <SectionHeading title="Security" description="How you sign in to Discurator." />
      {failed ? (
        <ErrorAlert
          title="Couldn't load how you sign in"
          onRetry={() => {
            void me.refetch();
            void options.refetch();
          }}
        >
          {errorMessage(failed)}
        </ErrorAlert>
      ) : !me.data || !options.data ? (
        <RowsSkeleton rows={2} />
      ) : (
        <>
          {options.data.password &&
            (me.data.username ? (
              <>
                <PasswordCard username={me.data.username} />
                <TwoFactorCard
                  on={me.data.two_factor}
                  available={me.data.two_factor_available}
                  provider={me.data.identity_provider && provider ? (provider.name ?? "single sign-on") : undefined}
                />
              </>
            ) : (
              <Text muted>
                You have no password here: you sign in with {provider?.name ?? "single sign-on"}. An Administrator can give you
                one, so that you can sign in either way.
              </Text>
            ))}
          {provider && (
            <ProviderCard
              name={provider.name ?? undefined}
              connected={me.data.identity_provider}
              hasPassword={options.data.password && !!me.data.username}
              refused={refused}
            />
          )}
        </>
      )}
    </>
  );
}

function PasswordCard({ username }: { username: string }) {
  const [changing, setChanging] = useState(false);
  const [draft, setDraft] = useState(0);
  return (
    <Card
      title="Password"
      icon={KeyRound}
      level={3}
      footerActions={
        <Button icon="edit" onClick={() => setChanging(true)}>
          Change password
        </Button>
      }
    >
      <Text>
        You sign in as <Code>{username}</Code> with a password.
      </Text>
      <ChangePasswordDialog
        key={draft}
        open={changing}
        onClose={() => {
          setChanging(false);
          // What was typed goes with the dialog, after its closing animation.
          setTimeout(() => setDraft((last) => last + 1), 200);
        }}
      />
    </Card>
  );
}

function ChangePasswordDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const form = useId();
  const [current, setCurrent] = useState("");
  const [chosen, setChosen] = useState<NewPassword>(noNewPassword);
  const change = useMutation({
    ...changePasswordMutation(),
    // The passwords don't stay in the mutation cache.
    gcTime: 0,
    onSuccess: () => {
      toast.success("Your password is changed, and your other browsers are signed out");
      onClose();
    },
  });
  const wrong = errorCode(change.error) === "wrong_password";
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && onClose()}
      title="Change password"
      description="It signs you out in your other browsers. Your API tokens and the Mac app keep working: revoke those in API tokens."
      notice={
        change.isError && !wrong ? (
          <Notice tone="danger" title="Couldn't change your password">
            {errorMessage(change.error)}
          </Notice>
        ) : undefined
      }
      action={
        <Button icon="check" variant="primary" type="submit" form={form} busy={change.isPending}>
          Change password
        </Button>
      }
    >
      <Form
        id={form}
        onSubmit={() => change.mutate({ body: { current_password: current, new_password: chosen.password } })}
      >
        <Field
          label="Current password"
          error={wrong ? "That isn't your current password." : current ? undefined : "Enter your current password."}
          live={wrong}
        >
          <SecretField
            name="password"
            autoComplete="current-password"
            value={current}
            onValueChange={(value) => {
              if (change.isError) change.reset();
              setCurrent(value);
            }}
          />
        </Field>
        <NewPasswordFields
          value={chosen}
          onValueChange={setChosen}
          replaces={{ password: current, problem: "That's the one you have. Choose another." }}
        />
      </Form>
    </Dialog>
  );
}

/** Why nothing was connected, by the word the server sent the browser back with. */
function refusal(outcome: string, provider: string): string {
  switch (outcome) {
    case "denied":
      return `You said no at ${provider}, so nothing was connected.`;
    case "another_user":
      return `Another User on this server already signs in with that identity at ${provider}. If both Users are you, ask an Administrator for help.`;
    case "not_allowed":
      return `You aren't in the group at ${provider} that may use Discurator. Ask whoever runs this server.`;
    case "session_ended":
      return "You were signed out, or signed in as someone else, before it was finished. Connect it again.";
    default:
      return `Something went wrong at ${provider} or on the way back, and nothing was connected. Try again.`;
  }
}

function ProviderCard({
  name,
  connected,
  hasPassword,
  refused,
}: {
  /** What whoever runs the server calls it, if they have named it. */
  name: string | undefined;
  connected: boolean;
  /** Whether they could still sign in without it. */
  hasPassword: boolean;
  refused: string | undefined;
}) {
  const [asking, setAsking] = useState(false);
  const queryClient = useQueryClient();
  const connect = useMutation({
    ...connectIdentityProviderMutation(),
    // Off to the provider, which sends the browser back here.
    onSuccess: ({ redirect_to }) => window.location.assign(redirect_to),
  });
  const disconnect = useMutation({
    ...disconnectIdentityProviderMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: meQueryKey() });
      setAsking(false);
      toast.success("Disconnected: you sign in with your password from now on");
    },
  });
  const it = name ?? "single sign-on";
  const provider = name ?? "the identity provider";
  const problem = connect.isError ? errorMessage(connect.error) : refused && !connected ? refusal(refused, provider) : undefined;

  return (
    <Card
      title={name ?? "Single sign-on"}
      icon={LogIn}
      level={3}
      badges={
        connected && (
          <Badge tone="success" icon={CircleCheck}>
            Connected
          </Badge>
        )
      }
      footerActions={
        connected ? (
          hasPassword && (
            <Button variant="danger-subtle" icon="unbind" onClick={() => setAsking(true)}>
              Disconnect
            </Button>
          )
        ) : (
          <Button
            icon={LogIn}
            busy={connect.isPending}
            onClick={() => connect.mutate({ body: { return_to: "/settings/security" } })}
          >
            Connect {it}
          </Button>
        )
      }
    >
      <Text>
        {connected
          ? `You can sign in with ${it}. Your name and email address come from ${provider}.`
          : `Connect ${it} to sign in with it as well as with your password. You sign in there once more to show that it's you, and your name and email address come from ${provider} from then on.`}
      </Text>
      {problem && (
        <Notice tone="danger" title={`Couldn't connect ${it}`}>
          {problem}
        </Notice>
      )}
      <Confirm
        open={asking}
        onOpenChange={(open) => {
          setAsking(open);
          if (!open) disconnect.reset();
        }}
        title={`Disconnect ${it}?`}
        description={`You then sign in with only your password. What your groups at ${provider} gave you here goes too: being an Administrator, or in a User group. Signing in with ${it} later would make a new User.`}
        action="Disconnect"
        actionIcon="unbind"
        cancel="Cancel"
        danger
        busy={disconnect.isPending}
        notice={disconnect.isError ? <Notice tone="danger">{errorMessage(disconnect.error)}</Notice> : undefined}
        onConfirm={() => disconnect.mutate({})}
      />
    </Card>
  );
}
