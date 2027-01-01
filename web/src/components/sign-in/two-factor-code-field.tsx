import { CodeField, Field } from "kumimono";
import type { Ref } from "react";

/** A code from an authenticator app, typed, pasted or filled in, with or without its space. */
export function TwoFactorCodeField({
  value,
  problem,
  onValueChange,
  ref,
}: {
  value: string;
  /** What the server had against it. */
  problem?: string;
  onValueChange: (value: string) => void;
  ref?: Ref<HTMLInputElement>;
}) {
  return (
    <Field
      label="Code"
      error={problem ?? (value.length === 6 ? undefined : "Enter all six digits.")}
      live={!!problem}
    >
      <CodeField ref={ref} name="code" value={value} onValueChange={onValueChange} />
    </Field>
  );
}
