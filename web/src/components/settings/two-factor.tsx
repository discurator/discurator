// Two-factor on Settings › Security (#1339, ADR 0023): a code from an
// authenticator app after the password. Setting it up asks for the password,
// shows the secret for the app once, and turns it on with the first code.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Card,
  CopyValue,
  Dialog,
  Disclosure,
  Field,
  Form,
  Notice,
  QrCode,
  SecretField,
  Text,
  toast,
  useIsPhone,
  WebLink,
} from "kumimono";
import { CircleCheck, Smartphone } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";

import type { TwoFactorSetup } from "@/client";
import {
  confirmTwoFactorMutation,
  meQueryKey,
  setUpTwoFactorMutation,
  turnOffTwoFactorMutation,
} from "@/client/@tanstack/react-query.gen";
import { TwoFactorCodeField } from "@/components/sign-in/two-factor-code-field";
import { errorCode, errorMessage } from "@/lib/format";

export function TwoFactorCard({
  on,
  available,
  provider,
}: {
  on: boolean;
  /** Whether the server has its secret key, which it needs for this. */
  available: boolean;
  /** What they can sign in with instead of the password, if they can. */
  provider: string | undefined;
}) {
  const [asked, setAsked] = useState<"set-up" | "turn-off">();
  const [draft, setDraft] = useState(0);
  const dialog = (what: typeof asked) => ({
    open: asked === what,
    onClose: () => {
      setAsked(undefined);
      // The password and the secret go with the dialog, after its closing animation.
      setTimeout(() => setDraft((last) => last + 1), 200);
    },
  });
  return (
    <Card
      title="Two-factor"
      icon={Smartphone}
      level={3}
      badges={
        on ? (
          <Badge tone="success" icon={CircleCheck}>
            On
          </Badge>
        ) : (
          <Badge>Off</Badge>
        )
      }
      footerActions={
        on ? (
          <Button variant="danger-subtle" icon={Smartphone} onClick={() => setAsked("turn-off")}>
            Turn off
          </Button>
        ) : (
          available && (
            <Button icon={Smartphone} onClick={() => setAsked("set-up")}>
              Set up two-factor
            </Button>
          )
        )
      }
    >
      <Text>
        {on
          ? "Signing in with your password also takes a code from your authenticator app."
          : "With two-factor on, signing in with your password also takes a six-digit code from an authenticator app on your phone."}
        {provider && ` Signing in with ${provider} doesn't ask for one.`}
      </Text>
      {on && (
        <Text size="small" muted>
          If you lose your phone, an Administrator can reset two-factor for you.
        </Text>
      )}
      {!available && (
        <Notice tone={on ? "warning" : "info"} role="note" title="This server has no secret key">
          {on
            ? "It can't check your codes without one, so you can't sign in with your password. Whoever runs the server must put the key back, or you can turn two-factor off."
            : "Two-factor needs one, to keep its secrets safe. Whoever runs the server must set one first."}
        </Notice>
      )}
      <SetUpDialog key={`set-up-${draft}`} {...dialog("set-up")} />
      <TurnOffDialog key={`turn-off-${draft}`} {...dialog("turn-off")} />
    </Card>
  );
}

type DialogProps = { open: boolean; onClose: () => void };

/** The signed-in User's password, to show that it's them. */
function OwnPasswordField({
  value,
  wrong,
  onValueChange,
}: {
  value: string;
  wrong: boolean;
  onValueChange: (value: string) => void;
}) {
  return (
    <Field
      label="Password"
      error={wrong ? "That isn't your password." : value ? undefined : "Enter your password."}
      live={wrong}
    >
      <SecretField name="password" autoComplete="current-password" value={value} onValueChange={onValueChange} />
    </Field>
  );
}

function SetUpDialog({ open, onClose }: DialogProps) {
  // The secret is only ever here: not in the query cache, nor in a mutation's.
  const [setup, setSetup] = useState<TwoFactorSetup>();
  const [added, setAdded] = useState(false);
  if (!setup) return <PasswordStep open={open} onClose={onClose} onSetup={setSetup} />;
  return added ? (
    <FirstCodeStep open={open} onClose={onClose} onBack={() => setAdded(false)} />
  ) : (
    <AppStep open={open} onClose={onClose} setup={setup} onNext={() => setAdded(true)} />
  );
}

const title = "Set up two-factor";

function PasswordStep({ open, onClose, onSetup }: DialogProps & { onSetup: (setup: TwoFactorSetup) => void }) {
  const form = useId();
  const [password, setPassword] = useState("");
  const setUp = useMutation({ ...setUpTwoFactorMutation(), gcTime: 0 });
  const wrong = errorCode(setUp.error) === "wrong_password";
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && onClose()}
      title={title}
      description="You need an authenticator app on your phone, or a password manager that makes codes. First, your password, to show that it's you."
      notice={
        setUp.isError && !wrong ? (
          <Notice tone="danger" title="Couldn't set up two-factor">
            {errorMessage(setUp.error)}
          </Notice>
        ) : undefined
      }
      action={
        <Button icon="forward" variant="primary" type="submit" form={form} busy={setUp.isPending}>
          Next
        </Button>
      }
    >
      <Form
        id={form}
        onSubmit={() =>
          setUp.mutate(
            { body: { password } },
            {
              onSuccess: (setup) => {
                setUp.reset();
                onSetup(setup);
              },
            },
          )
        }
      >
        <OwnPasswordField
          value={password}
          wrong={wrong}
          onValueChange={(value) => {
            if (setUp.isError) setUp.reset();
            setPassword(value);
          }}
        />
      </Form>
    </Dialog>
  );
}

/** The key in groups of four, as it's easiest to type. Apps don't mind the spaces. */
const inFours = (secret: string) => secret.replace(/(.{4})(?=.)/g, "$1 ");

function AppStep({
  open,
  onClose,
  setup,
  onNext,
}: DialogProps & { setup: TwoFactorSetup; onNext: () => void }) {
  const phone = useIsPhone();
  const code = <QrCode value={setup.otpauth_url} label="QR code for an authenticator app" size={240} align="center" />;
  const link = (
    <Button icon={Smartphone} link={<WebLink sameTab href={setup.otpauth_url} />}>
      Open in an authenticator app
    </Button>
  );
  const key = <CopyValue label="Key" value={inFours(setup.secret)} />;
  return (
    // Cancel is the only way out: a click outside would lose what the app has just got.
    <Dialog
      open={open}
      onOpenChange={(next) => !next && onClose()}
      dismissible={false}
      step="Step 1 of 2"
      title={title}
      description={
        phone
          ? "Add Discurator to your authenticator app: open it from here, or copy the key into it."
          : "Scan the QR code with your authenticator app, or copy the key into it."
      }
      action={
        <Button icon="forward" variant="primary" onClick={onNext}>
          Next
        </Button>
      }
    >
      {phone ? (
        <>
          {link}
          {key}
          <Disclosure label="QR code, for another device">{code}</Disclosure>
        </>
      ) : (
        <>
          {code}
          {key}
          {link}
        </>
      )}
    </Dialog>
  );
}

function FirstCodeStep({ open, onClose, onBack }: DialogProps & { onBack: () => void }) {
  const form = useId();
  const [code, setCode] = useState("");
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => field.current?.focus(), []);
  const queryClient = useQueryClient();
  const confirm = useMutation({
    ...confirmTwoFactorMutation(),
    gcTime: 0,
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: meQueryKey() });
      toast.success("Two-factor is on, and your other browsers are signed out");
      onClose();
    },
    onError: () => field.current?.focus(),
  });
  const wrong = errorCode(confirm.error) === "wrong_two_factor_code";
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && onClose()}
      dismissible={false}
      step="Step 2 of 2"
      title={title}
      description="Enter the code your app shows for Discurator. Two-factor is then on, and you're signed out in your other browsers. Your API tokens and the Mac app keep working."
      initialFocus={field}
      start={
        <Button icon="back" variant="ghost" onClick={onBack}>
          Back
        </Button>
      }
      notice={
        confirm.isError && !wrong ? (
          <Notice tone="danger" title="Couldn't turn two-factor on">
            {errorMessage(confirm.error)}
          </Notice>
        ) : undefined
      }
      action={
        <Button icon="check" variant="primary" type="submit" form={form} busy={confirm.isPending}>
          Turn on
        </Button>
      }
    >
      <Form id={form} onSubmit={() => confirm.mutate({ body: { code } })}>
        <TwoFactorCodeField
          ref={field}
          value={code}
          problem={wrong ? "That code is wrong. Enter the one your app shows now." : undefined}
          onValueChange={(value) => {
            if (confirm.isError) confirm.reset();
            setCode(value);
          }}
        />
      </Form>
    </Dialog>
  );
}

function TurnOffDialog({ open, onClose }: DialogProps) {
  const form = useId();
  const [password, setPassword] = useState("");
  const queryClient = useQueryClient();
  const turnOff = useMutation({
    ...turnOffTwoFactorMutation(),
    gcTime: 0,
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: meQueryKey() });
      toast.success("Two-factor is off");
      onClose();
    },
  });
  const wrong = errorCode(turnOff.error) === "wrong_password";
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && onClose()}
      size="sm"
      title="Turn off two-factor?"
      description="Your password alone then signs you in. Your app's codes stop working: to use two-factor again, set it up anew."
      notice={
        turnOff.isError && !wrong ? (
          <Notice tone="danger" title="Couldn't turn two-factor off">
            {errorMessage(turnOff.error)}
          </Notice>
        ) : undefined
      }
      action={
        <Button icon={Smartphone} variant="danger" type="submit" form={form} busy={turnOff.isPending}>
          Turn off
        </Button>
      }
    >
      <Form id={form} onSubmit={() => turnOff.mutate({ body: { password } })}>
        <OwnPasswordField
          value={password}
          wrong={wrong}
          onValueChange={(value) => {
            if (turnOff.isError) turnOff.reset();
            setPassword(value);
          }}
        />
      </Form>
    </Dialog>
  );
}
