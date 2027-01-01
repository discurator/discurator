// Signing in with a username and password (ADR 0023), in steps on one card:
// the password, then a code where two-factor is on (#1339), then, after a
// Temporary password, one of one's own. The server keeps nothing between
// them, so each step sends all of it again.

import { useMutation } from "@tanstack/react-query";
import { Button, Field, Form, Notice, SecretField, Text, TextButton, TextField } from "kumimono";
import { LogIn } from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";

import { signInWithPasswordMutation } from "@/client/@tanstack/react-query.gen";
import { type NewPassword, NewPasswordFields, noNewPassword } from "@/components/sign-in/new-password-fields";
import { TwoFactorCodeField } from "@/components/sign-in/two-factor-code-field";
import { errorCode, errorMessage } from "@/lib/format";

/** What has been given so far. A code goes unused until all of it is right. */
export type Credentials = { username: string; password: string; code?: string };

export type Refused = { username: string; error: unknown };

/**
 * Why the server refused. It answers a wrong username, a wrong password, a
 * Temporary password that has expired and a disabled User alike, so that
 * nobody learns which usernames there are: so must this.
 */
function Refusal({ error }: { error: unknown }) {
  return (
    <Notice tone="danger" title="Couldn't sign in">
      {errorCode(error) === "wrong_password"
        ? "The username or the password is wrong. A Temporary password works for 7 days: if yours is older, ask an Administrator for a new one."
        : errorMessage(error)}
    </Notice>
  );
}

/** Passwords don't stay in the mutation cache. */
const signInMutation = () => ({ ...signInWithPasswordMutation(), gcTime: 0 });

/** The username and password. */
export function PasswordForm({
  only,
  refused,
  onSignedIn,
  onCodeNeeded,
  onNewPasswordNeeded,
}: {
  /** The page's only way in: the main button, with the focus in Username. */
  only: boolean;
  /** Why a later step came back here, and for whom. */
  refused?: Refused;
  onSignedIn: () => Promise<void>;
  onCodeNeeded: (credentials: Credentials) => void;
  onNewPasswordNeeded: (credentials: Credentials) => void;
}) {
  const [username, setUsername] = useState(refused?.username ?? "");
  const [password, setPassword] = useState("");
  const usernameField = useRef<HTMLInputElement>(null);
  const passwordField = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (refused) passwordField.current?.focus();
    else if (only) usernameField.current?.focus();
  }, [only, refused]);
  const signIn = useMutation({
    ...signInMutation(),
    onSuccess: onSignedIn,
    onError: (error) => {
      if (errorCode(error) === "two_factor_code_needed") onCodeNeeded({ username, password });
      else if (errorCode(error) === "new_password_needed") onNewPasswordNeeded({ username, password });
      else passwordField.current?.focus();
    },
  });
  const problem = signIn.isPending ? undefined : (signIn.error ?? refused?.error);

  return (
    <Form label="Sign in with a password" onSubmit={() => signIn.mutate({ body: { username, password } })}>
      <Field label="Username" error={username.trim() ? undefined : "Enter your username."}>
        <TextField
          ref={usernameField}
          mono
          name="username"
          autoComplete="username"
          value={username}
          onValueChange={setUsername}
        />
      </Field>
      <Field label="Password" error={password ? undefined : "Enter your password."}>
        <SecretField
          ref={passwordField}
          name="password"
          autoComplete="current-password"
          value={password}
          onValueChange={setPassword}
        />
      </Field>
      {problem ? <Refusal error={problem} /> : null}
      <Button type="submit" icon={LogIn} variant={only ? "primary" : undefined} busy={signIn.isPending}>
        Sign in
      </Button>
    </Form>
  );
}

/** After the password of someone with two-factor on, a code from their app. */
export function EnterCode({
  credentials,
  chosen,
  onSignedIn,
  onNewPasswordNeeded,
  onLeave,
}: {
  credentials: Credentials;
  /** The new password they have chosen already, while the code before this one ran out. */
  chosen?: string;
  onSignedIn: () => Promise<void>;
  onNewPasswordNeeded: (credentials: Credentials) => void;
  onLeave: () => void;
}) {
  const [code, setCode] = useState("");
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => field.current?.focus(), []);
  const { username, password } = credentials;
  const signIn = useMutation({
    ...signInMutation(),
    onSuccess: onSignedIn,
    onError: (error) => {
      if (errorCode(error) === "new_password_needed") onNewPasswordNeeded({ username, password, code });
      else field.current?.focus();
    },
  });
  // The password was right a moment ago, so it's the code.
  const wrong = errorCode(signIn.error) === "wrong_password";

  return (
    <>
      <Form
        label="Enter your code"
        onSubmit={() => signIn.mutate({ body: { username, password, code, new_password: chosen } })}
      >
        {chosen !== undefined && (
          <Notice tone="info" role="note" title="Your code ran out">
            It did while you chose your new password, which is kept. Enter the code your app shows now to save it.
          </Notice>
        )}
        <TwoFactorCodeField
          ref={field}
          value={code}
          problem={wrong ? "That code is wrong, or was used already. Enter the one your app shows now." : undefined}
          onValueChange={(value) => {
            if (signIn.isError) signIn.reset();
            setCode(value);
          }}
        />
        {signIn.isError && !wrong && <Refusal error={signIn.error} />}
        <Button type="submit" variant="primary" icon="check" busy={signIn.isPending}>
          Verify
        </Button>
      </Form>
      <Text size="small" muted>
        Lost your phone? An Administrator can reset two-factor for you.
      </Text>
      <NotYou name={username} onLeave={onLeave} />
    </>
  );
}

/** After a Temporary password, one of their own, which signs them in. */
export function ChooseNewPassword({
  credentials,
  onSignedIn,
  onCodeRanOut,
  onRefused,
  onLeave,
}: {
  credentials: Credentials;
  onSignedIn: () => Promise<void>;
  /** With two-factor on: their code no longer works, and `chosen` waits for another. */
  onCodeRanOut: (chosen: string) => void;
  /** The Temporary password no longer works. */
  onRefused: (refused: Refused) => void;
  onLeave: () => void;
}) {
  const [chosen, setChosen] = useState<NewPassword>(noNewPassword);
  const first = useRef<HTMLInputElement>(null);
  useEffect(() => first.current?.focus(), []);
  const signIn = useMutation({
    ...signInMutation(),
    onSuccess: onSignedIn,
    onError: (error) => {
      if (errorCode(error) !== "wrong_password") return;
      if (credentials.code) onCodeRanOut(chosen.password);
      else onRefused({ username: credentials.username, error });
    },
  });

  return (
    <>
      <Form
        label="Choose a new password"
        onSubmit={() => signIn.mutate({ body: { ...credentials, new_password: chosen.password } })}
      >
        {/* Shown so that a password manager saves the new one under it. */}
        <Field label="Username">
          <TextField mono readOnly name="username" autoComplete="username" value={credentials.username} onValueChange={() => {}} />
        </Field>
        <NewPasswordFields
          ref={first}
          value={chosen}
          onValueChange={setChosen}
          replaces={{ password: credentials.password, problem: "That's the Temporary password. Choose another." }}
        />
        {signIn.isError && <Refusal error={signIn.error} />}
        <Button type="submit" variant="primary" icon="check" busy={signIn.isPending}>
          Save and sign in
        </Button>
      </Form>
      <NotYou name={credentials.username} onLeave={onLeave} />
    </>
  );
}

function NotYou({ name, onLeave }: { name: ReactNode; onLeave: () => void }) {
  return (
    <Text size="small" muted>
      Not {name}? <TextButton onClick={onLeave}>Sign in as someone else</TextButton>
    </Text>
  );
}
