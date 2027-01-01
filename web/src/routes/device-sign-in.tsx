import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute, redirect, useNavigate } from "@tanstack/react-router";
import { Button, Notice, StandalonePage, Stack, Text, TextButton } from "kumimono";
import { useEffect, useState } from "react";

import { allowDeviceSignInMutation, logoutMutation, meOptions } from "@/client/@tanstack/react-query.gen";
import { Logo } from "@/components/shell/logo";
import { isUnauthenticated } from "@/lib/auth";
import { errorMessage } from "@/lib/format";
import { forgetPreferences } from "@/lib/preferences";
import { useUserNames } from "@/lib/user-names";

// The Mac app's sign-in (ADR 0013, #588). The app opens the server's
// `/api/auth/device/start` in a sign-in sheet, which checks the sign-in and
// sends the browser here with the same parameters. Signed out, the User signs
// in first, as for any page, and comes back. Allow issues a one-time code and
// sends the browser to the app's `discurator:` redirect with it, which the
// sheet catches; Cancel sends it there with `error=access_denied`.

type Search = {
  code_challenge?: string;
  redirect_uri?: string;
  device?: string;
  state?: string;
};

const text = (value: unknown) => (typeof value === "string" && value !== "" ? value : undefined);

/** The redirect, if it is one of the app's: the server allows no other scheme. */
function appRedirect(uri: string | undefined): URL | undefined {
  try {
    const url = uri ? new URL(uri) : undefined;
    return url?.protocol === "discurator:" ? url : undefined;
  } catch {
    return undefined;
  }
}

export const Route = createFileRoute("/device-sign-in")({
  validateSearch: (search: Record<string, unknown>): Search => ({
    code_challenge: text(search.code_challenge),
    redirect_uri: text(search.redirect_uri),
    device: text(search.device),
    state: text(search.state),
  }),
  beforeLoad: async ({ context, location }) => {
    try {
      await context.queryClient.ensureQueryData({ ...meOptions(), staleTime: Infinity });
    } catch (error) {
      if (isUnauthenticated(error)) {
        throw redirect({ to: "/sign-in", search: { redirect: location.href }, replace: true });
      }
      throw error;
    }
  },
  staticData: { title: "Sign in the Mac app" },
  component: DeviceSignIn,
});

function DeviceSignIn() {
  const search = Route.useSearch();
  const me = useQuery(meOptions());
  const [done, setDone] = useState<"allowed" | "cancelled">();
  const back = appRedirect(search.redirect_uri);
  const complete = !!(search.code_challenge && back && search.device);
  const allow = useMutation({
    ...allowDeviceSignInMutation(),
    onSuccess: ({ redirect_to }) => {
      setDone("allowed");
      window.location.assign(redirect_to);
    },
  });
  const cancel = () => {
    if (!back) return;
    back.searchParams.append("error", "access_denied");
    if (search.state) back.searchParams.append("state", search.state);
    setDone("cancelled");
    window.location.assign(back.toString());
  };
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const { nameOf } = useUserNames();
  const switchUser = useMutation({
    ...logoutMutation(),
    onSuccess: async () => {
      const here = `${window.location.pathname}${window.location.search}`;
      await navigate({ to: "/sign-in", search: { redirect: here }, replace: true });
      forgetPreferences();
      queryClient.clear();
    },
  });
  useEffect(() => {
    document.title = "Sign in the Mac app · Discurator";
  }, []);
  const who = me.data ? nameOf(me.data) : "you";

  if (done) {
    return (
      <StandalonePage logo={<Logo />} title={done === "allowed" ? "Back to the Mac app" : "Sign-in cancelled"}>
        <Text muted>You can close this window if it doesn't close by itself.</Text>
      </StandalonePage>
    );
  }
  if (!complete) {
    return (
      <StandalonePage logo={<Logo />} title="This sign-in can't go on">
        <Text muted>The link is missing what the Mac app sends. Start signing in from the Mac app again.</Text>
      </StandalonePage>
    );
  }
  return (
    <StandalonePage
      logo={<Logo />}
      title={`Sign in the Mac app on ${search.device} as ${who}?`}
      description="It gets a Device token that can do anything you can, until you sign it out or revoke it in Settings › API tokens."
    >
      {allow.isError && (
        <Notice tone="danger" title="Couldn't sign in the Mac app">
          {errorMessage(allow.error)}
        </Notice>
      )}
      <Stack gap="related">
        <Button
          icon="check"
          variant="primary"
          busy={allow.isPending}
          onClick={() =>
            allow.mutate({
              body: {
                code_challenge: search.code_challenge!,
                redirect_uri: search.redirect_uri!,
                device: search.device!,
                state: search.state,
              },
            })
          }
        >
          Allow
        </Button>
        <Button icon="close" onClick={cancel}>Cancel</Button>
      </Stack>
      <Text size="small" muted>
        Not {who}?{" "}
        <TextButton disabled={switchUser.isPending} onClick={() => switchUser.mutate({})}>
          Sign in as someone else
        </TextButton>
      </Text>
    </StandalonePage>
  );
}
