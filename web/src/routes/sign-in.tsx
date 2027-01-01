import { useQueryClient } from "@tanstack/react-query";
import { createFileRoute, redirect, useNavigate } from "@tanstack/react-router";
import { Button, Divider, StandalonePage, WebLink } from "kumimono";
import { LogIn } from "lucide-react";
import { useEffect, useState } from "react";

import { getSignInOptionsOptions, meOptions } from "@/client/@tanstack/react-query.gen";
import { Logo } from "@/components/shell/logo";
import { DevSignIn } from "@/components/sign-in/dev-sign-in";
import { NeedsHttps } from "@/components/sign-in/needs-https";
import {
  ChooseNewPassword,
  type Credentials,
  EnterCode,
  PasswordForm,
  type Refused,
} from "@/components/sign-in/password-sign-in";
import { dropsSecureCookies, localPath } from "@/lib/auth";

type Search = {
  /** Where to go once signed in: a path on this app. */
  redirect?: string;
  /** Just signed out. */
  signed_out?: boolean;
};

export const Route = createFileRoute("/sign-in")({
  validateSearch: (search: Record<string, unknown>): Search => ({
    redirect: typeof search.redirect === "string" ? localPath(search.redirect) : undefined,
    signed_out: search.signed_out === true || search.signed_out === "true" ? true : undefined,
  }),
  // Already signed in: straight on.
  beforeLoad: async ({ context, search }) => {
    const signedIn = await context.queryClient
      .fetchQuery(meOptions())
      .then(() => true)
      .catch(() => false);
    if (signedIn) throw redirect({ href: search.redirect ?? "/", replace: true });
  },
  loaderDeps: ({ search }) => ({ returnTo: search.redirect }),
  // What the server offers. A new one, which nobody can sign in to yet, is
  // set up first. That's how every page leads there: signed out, they all
  // come here.
  loader: async ({ context, deps }) => {
    const options = await context.queryClient.fetchQuery(getSignInOptionsOptions());
    if (options.setup_needed) throw redirect({ to: "/setup", search: { redirect: deps.returnTo }, replace: true });
    return options;
  },
  staticData: { title: "Sign in" },
  component: SignIn,
});

/** A step after the password, with what was given before it. */
type Step = { ask: "code"; credentials: Credentials; chosen?: string } | { ask: "new-password"; credentials: Credentials };

const headings = { code: "Enter your code", "new-password": "Choose a new password" };

function SignIn() {
  const { redirect: returnTo = "/", signed_out } = Route.useSearch();
  const options = Route.useLoaderData();
  const [step, setStep] = useState<Step>();
  const [refused, setRefused] = useState<Refused>();
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const goOn = async () => {
    queryClient.clear();
    await navigate({ href: returnTo, replace: true });
  };
  const heading = step ? headings[step.ask] : "Sign in";
  useEffect(() => {
    document.title = `${heading} · Discurator`;
  }, [heading]);

  // The browser would drop the session's cookie, so no sign-in could work.
  if (dropsSecureCookies() && !options.plain_http) return <NeedsHttps title="Sign in to Discurator" />;

  const leave = () => {
    setRefused(undefined);
    setStep(undefined);
  };
  const chooseNewPassword = (credentials: Credentials) => setStep({ ask: "new-password", credentials });
  if (step?.ask === "code") {
    return (
      <StandalonePage logo={<Logo />} title={heading} description="Your authenticator app shows it, under Discurator.">
        <EnterCode
          credentials={step.credentials}
          chosen={step.chosen}
          onSignedIn={goOn}
          onNewPasswordNeeded={chooseNewPassword}
          onLeave={leave}
        />
      </StandalonePage>
    );
  }
  if (step) {
    return (
      <StandalonePage
        logo={<Logo />}
        title={heading}
        description="Yours is a Temporary password, which only works to choose one of your own."
      >
        <ChooseNewPassword
          credentials={step.credentials}
          onSignedIn={goOn}
          onCodeRanOut={(chosen) => setStep({ ask: "code", credentials: step.credentials, chosen })}
          onRefused={(why) => {
            setRefused(why);
            setStep(undefined);
          }}
          onLeave={leave}
        />
      </StandalonePage>
    );
  }

  const provider = options.identity_provider;
  return (
    <StandalonePage
      logo={<Logo />}
      title="Sign in to Discurator"
      description={signed_out ? "You're signed out." : "Sign in to see your Collections."}
    >
      {provider && (
        <Button
          variant="primary"
          icon={LogIn}
          link={<WebLink sameTab href={`/api/auth/login?return_to=${encodeURIComponent(returnTo)}`} />}
        >
          Sign in with {provider.name ?? "single sign-on"}
        </Button>
      )}
      {provider && options.password && <Divider>or with a password</Divider>}
      {options.password && (
        <PasswordForm
          only={!provider}
          refused={refused}
          onSignedIn={goOn}
          onCodeNeeded={(credentials) => setStep({ ask: "code", credentials })}
          onNewPasswordNeeded={chooseNewPassword}
        />
      )}
      <DevSignIn onSignedIn={goOn} />
    </StandalonePage>
  );
}
