import { useMutation, useQuery } from "@tanstack/react-query";
import { Button, CheckboxField, Divider, Field, Form, Notice, TextField } from "kumimono";
import { LogIn } from "lucide-react";
import { useState } from "react";

import { devSignIn, hasDevSignIn } from "@/lib/auth";

/** Debug servers with `DISCURATOR_DEV_SIGN_IN=true` sign anyone in by name. */
export function DevSignIn({ onSignedIn }: { onSignedIn: () => Promise<void> }) {
  const available = useQuery({ queryKey: ["devSignIn"], queryFn: hasDevSignIn, staleTime: Infinity });
  const [name, setName] = useState("Dev");
  const [admin, setAdmin] = useState(true);
  const signIn = useMutation({ mutationFn: () => devSignIn(name, admin), onSuccess: onSignedIn });
  if (!available.data) return null;

  return (
    <>
      <Divider>Dev sign-in</Divider>
      <Form label="Dev sign-in" onSubmit={() => signIn.mutate()}>
        <Field label="Name" hint="This debug server signs anyone in without a password.">
          <TextField value={name} onValueChange={setName} />
        </Field>
        <CheckboxField label="As an Administrator" checked={admin} onCheckedChange={setAdmin} />
        {signIn.isError && (
          <Notice tone="danger" title="Couldn't sign in">
            {signIn.error.message} Try again.
          </Notice>
        )}
        <Button icon={LogIn} type="submit" busy={signIn.isPending}>
          Sign in as {name.trim() || "Dev"}
        </Button>
      </Form>
    </>
  );
}
