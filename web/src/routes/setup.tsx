import { useMutation, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, Link, redirect, useNavigate } from "@tanstack/react-router";
import { Button, Code, Field, Form, Notice, StandalonePage, TextField } from "kumimono";
import { LogIn } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import { getSignInOptionsOptions, setUpServerMutation } from "@/client/@tanstack/react-query.gen";
import { Logo } from "@/components/shell/logo";
import { DevSignIn } from "@/components/sign-in/dev-sign-in";
import { NeedsHttps } from "@/components/sign-in/needs-https";
import { type NewPassword, NewPasswordFields, noNewPassword } from "@/components/sign-in/new-password-fields";
import { dropsSecureCookies, localPath } from "@/lib/auth";
import { errorCode, errorMessage } from "@/lib/format";

// A new server's first page (ADR 0023): the Setup code from its log, and the
// first User, an Administrator. Every page leads here through `/sign-in` while
// the server has no Users, and this one leads back there once it has.

type Search = {
  /** Where to go once it's set up: a path on this app. */
  redirect?: string;
};

export const Route = createFileRoute("/setup")({
  validateSearch: (search: Record<string, unknown>): Search => ({
    redirect: typeof search.redirect === "string" ? localPath(search.redirect) : undefined,
  }),
  loaderDeps: ({ search }) => ({ returnTo: search.redirect }),
  loader: async ({ context, deps }) => {
    const options = await context.queryClient.fetchQuery(getSignInOptionsOptions());
    if (!options.setup_needed) throw redirect({ to: "/sign-in", search: { redirect: deps.returnTo }, replace: true });
    return options;
  },
  staticData: { title: "Set up Discurator" },
  component: Setup,
});

function Setup() {
  const { redirect: returnTo = "/" } = Route.useSearch();
  const options = Route.useLoaderData();
  const [code, setCode] = useState("");
  const [username, setUsername] = useState("");
  const [name, setName] = useState("");
  const [chosen, setChosen] = useState<NewPassword>(noNewPassword);
  const codeField = useRef<HTMLInputElement>(null);
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const goOn = async () => {
    queryClient.clear();
    await navigate({ href: returnTo, replace: true });
  };
  const setUp = useMutation({
    ...setUpServerMutation(),
    // The password doesn't stay in the mutation cache.
    gcTime: 0,
    onSuccess: goOn,
    onError: (error) => {
      if (errorCode(error) === "wrong_setup_code") codeField.current?.focus();
    },
  });
  useEffect(() => {
    document.title = "Set up · Discurator";
    codeField.current?.focus();
  }, []);

  if (dropsSecureCookies() && !options.plain_http) return <NeedsHttps title="Set up Discurator" />;

  return (
    <StandalonePage
      logo={<Logo />}
      title="Set up Discurator"
      description="This server is new and has no Users yet. Make yourself the first one, an Administrator."
    >
      <Form
        label="Set up Discurator"
        onSubmit={() => setUp.mutate({ body: { setup_code: code, username, name, password: chosen.password } })}
      >
        <Field
          label="Setup code"
          hint={
            <>
              It's in the server's log. To see it, run <Code>docker compose logs server</Code>.
            </>
          }
          error={code.trim() ? undefined : "Enter the Setup code."}
        >
          <TextField ref={codeField} mono name="setup-code" autoComplete="off" value={code} onValueChange={setCode} />
        </Field>
        <Field
          label="Username"
          hint="What you sign in with: letters from a to z, digits, dots, hyphens and underscores."
          error={username.trim() ? undefined : "Enter a username."}
        >
          <TextField mono name="username" autoComplete="username" value={username} onValueChange={setUsername} />
        </Field>
        <Field label="Name" hint="What other Users see." error={name.trim() ? undefined : "Enter your name."}>
          <TextField name="name" autoComplete="name" value={name} onValueChange={setName} />
        </Field>
        <NewPasswordFields label="Password" value={chosen} onValueChange={setChosen} />
        {setUp.isError && (
          <Notice
            tone="danger"
            title="Couldn't set up Discurator"
            actions={
              // Someone else was first.
              errorCode(setUp.error) === "conflict" && (
                <Button icon={LogIn} link={<Link to="/sign-in" search={{ redirect: returnTo }} />}>
                  Sign in
                </Button>
              )
            }
          >
            {errorCode(setUp.error) === "wrong_setup_code"
              ? "The Setup code is wrong. The server makes a new one each time it starts, so use the last one in its log."
              : errorMessage(setUp.error)}
          </Notice>
        )}
        <Button type="submit" variant="primary" icon="check" busy={setUp.isPending}>
          Set up Discurator
        </Button>
      </Form>
      <DevSignIn onSignedIn={goOn} />
    </StandalonePage>
  );
}
