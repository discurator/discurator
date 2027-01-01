// A new password, typed twice. For a `Form`: signing in with a Temporary
// password, setting up a new server, and changing a password.

import { Field, SecretField } from "kumimono";
import type { Ref } from "react";

import { passwordProblem, passwordRule } from "@/lib/passwords";

export type NewPassword = { password: string; again: string };

export const noNewPassword: NewPassword = { password: "", again: "" };

export function NewPasswordFields({
  value,
  onValueChange,
  label = "New password",
  replaces,
  ref,
}: {
  value: NewPassword;
  onValueChange: (value: NewPassword) => void;
  label?: string;
  /** The password it takes the place of, and what to say when it's the same one. */
  replaces?: { password: string; problem: string };
  /** The first field. */
  ref?: Ref<HTMLInputElement>;
}) {
  const { password, again } = value;
  const same = replaces && password !== "" && password === replaces.password;
  return (
    <>
      <Field label={label} hint={passwordRule} error={same ? replaces.problem : passwordProblem(password)}>
        <SecretField
          ref={ref}
          name="new-password"
          autoComplete="new-password"
          value={password}
          onValueChange={(next) => onValueChange({ password: next, again })}
        />
      </Field>
      <Field
        label={`${label} again`}
        error={again === password ? undefined : again === "" ? "Type it once more." : "The two aren't the same."}
      >
        <SecretField
          name="new-password-again"
          autoComplete="new-password"
          value={again}
          onValueChange={(next) => onValueChange({ password, again: next })}
        />
      </Field>
    </>
  );
}
