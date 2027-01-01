import { useMutation, useQuery } from "@tanstack/react-query";
import { createFileRoute, Link, notFound, useNavigate } from "@tanstack/react-router";
import {
  Badge,
  Button,
  Card,
  EditCard,
  EditCards,
  EditForm,
  EmptyLine,
  EmptyValue,
  Fact,
  Facts,
  Field,
  ItemRow,
  ItemRows,
  MoreMenu,
  Notice,
  ObjectHeader,
  ObjectHeaderSkeleton,
  TextField,
  Time,
  toast,
  ToneText,
  useIsPhone,
} from "kumimono";
import { Info, KeyRound, Layers, LogIn, Smartphone, Trash2, UserCheck, UserCog, UserX } from "lucide-react";
import { Fragment, useState } from "react";

import type { ManagedUser } from "@/client";
import { getManagedUserOptions, meOptions, updateUserMutation } from "@/client/@tanstack/react-query.gen";
import { AdminNotice } from "@/components/admin-notice";
import { andList } from "@/components/history/words";
import { LeaveGuard } from "@/components/leave-guard";
import { adminLabel, passwordLabel, useUserActions, UserMenuItems } from "@/components/settings/user-actions";
import { useRefreshUsers } from "@/components/settings/user-dialogs";
import { hasExpired, providerName, type Refusals, useRefusals, useSignInOptions, waysIn } from "@/components/settings/users";
import { usePageName } from "@/components/shell/page-slots";
import { ErrorAlert } from "@/components/states";
import { useIsAdmin } from "@/lib/admin";
import { day, errorCode, errorMessage } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";

// A User, for an Administrator (#1338): how they sign in, what they own, and in
// the header what can be done to them, or why it can't.
export const Route = createFileRoute("/_app/settings/users/$id")({
  staticData: {
    title: "User",
    parent: { title: "Users", to: "/settings/users", parent: { title: "Settings", to: "/settings" } },
  },
  params: {
    parse: ({ id }) => {
      if (!/^\d+$/.test(id)) throw notFound();
      return { id };
    },
  },
  component: Page,
});

function Page() {
  const { id } = Route.useParams();
  const admin = useIsAdmin();
  const user = useQuery({ ...getManagedUserOptions({ path: { id: Number(id) } }), enabled: admin });
  const { nameOf } = useUserNames();
  usePageName(user.data && nameOf(user.data));
  if (!admin) return <AdminNotice>Only an Administrator can see and manage Users.</AdminNotice>;
  if (user.isPending) return <ObjectHeaderSkeleton />;
  if (user.isError) {
    return errorCode(user.error) === "not_found" ? (
      <ErrorAlert title="There's no such User">They may have been deleted.</ErrorAlert>
    ) : (
      <ErrorAlert title="Couldn't load the User" onRetry={() => void user.refetch()}>
        {errorMessage(user.error)}
      </ErrorAlert>
    );
  }
  return <UserPage key={id} user={user.data} />;
}

function UserPage({ user }: { user: ManagedUser }) {
  const me = useQuery(meOptions()).data;
  const self = user.id === me?.id;
  const refusals = useRefusals(user, me?.id);
  const { nameOf } = useUserNames();
  return (
    <>
      <UserHeader user={user} self={self} refusals={refusals} />
      {user.identity_provider && <ProviderNotice user={user} self={self} refusals={refusals} />}
      <DetailsCard user={user} refusals={refusals} />
      <Card title="Collections" icon={Layers} flush={user.collections.length > 0}>
        {user.collections.length ? (
          <ItemRows label={`${nameOf(user)}'s Collections`}>
            {user.collections.map(({ id, name }) => (
              <ItemRow key={id} title={name} link={<Link to="/collections/$id" params={{ id }} />} />
            ))}
          </ItemRows>
        ) : (
          <EmptyLine>They own none.</EmptyLine>
        )}
      </Card>
    </>
  );
}

function UserHeader({ user, self, refusals }: { user: ManagedUser; self: boolean; refusals: Refusals }) {
  const phone = useIsPhone();
  const { nameOf, otherName } = useUserNames();
  const navigate = useNavigate();
  const actions = useUserActions([user], () => void navigate({ to: "/settings/users" }));
  const passwordButton = (
    <Button icon={KeyRound} disabledReason={refusals.password} onClick={() => actions.ask("password", user)}>
      {passwordLabel(user)}
    </Button>
  );
  const enableButton = (
    <Button icon={UserCheck} busy={actions.enabling} onClick={() => actions.enable(user)}>
      Enable
    </Button>
  );
  // A phone has room for one beside the menu: what they need first.
  const beside = user.disabled_at ? "enable" : refusals.password ? undefined : "password";
  return (
    <>
      <ObjectHeader
        eyebrow="User"
        title={nameOf(user)}
        summary={[
          otherName(user),
          user.last_sign_in_at ? (
            <Fragment key="signed-in">
              Signed in <Time value={user.last_sign_in_at} display="relative" />
            </Fragment>
          ) : (
            "Never signed in"
          ),
        ]}
        badges={
          <>
            {user.disabled_at ? <Badge tone="warning">Disabled</Badge> : <Badge tone="success">Active</Badge>}
            {user.is_admin && <Badge tone="info">Administrator</Badge>}
            {self && <Badge>You</Badge>}
          </>
        }
        actions={
          phone ? (
            <>
              {beside === "enable" ? enableButton : beside === "password" ? passwordButton : null}
              <MoreMenu>
                <UserMenuItems user={user} refusals={refusals} actions={actions} beside={beside} />
              </MoreMenu>
            </>
          ) : (
            <>
              {passwordButton}
              {user.two_factor && (
                <Button
                  icon={Smartphone}
                  disabledReason={refusals.twoFactor}
                  onClick={() => actions.ask("two-factor", user)}
                >
                  Reset two-factor
                </Button>
              )}
              <Button icon={UserCog} disabledReason={refusals.admin} onClick={() => actions.ask("admin", user)}>
                {adminLabel(user)}
              </Button>
              {user.disabled_at ? (
                enableButton
              ) : (
                <Button
                  variant="danger-subtle"
                  icon={UserX}
                  disabledReason={refusals.disable}
                  onClick={() => actions.ask("disable", user)}
                >
                  Disable
                </Button>
              )}
              <Button
                variant="danger-subtle"
                icon={Trash2}
                disabledReason={refusals.remove}
                onClick={() => actions.ask("delete", user)}
              >
                Delete
              </Button>
            </>
          )
        }
      />
      {actions.dialogs}
    </>
  );
}

/** What the identity provider decides of a User who comes from it, and what is left to an Administrator here. */
function ProviderNotice({ user, self, refusals }: { user: ManagedUser; self: boolean; refusals: Refusals }) {
  const provider = providerName(useSignInOptions());
  const [their, they, them] = self ? ["your", "you", "you"] : ["their", "they", "them"];
  const possible = [
    !refusals.password && (user.password ? `reset ${their} password` : `give ${them} a password too`),
    !refusals.admin && (user.is_admin ? `remove ${them} as an Administrator` : `make ${them} an Administrator`),
  ].filter((one) => one !== false);
  // Disabling and deleting are refused for the same reason, or neither is.
  const ends = !refusals.remove && `${user.disabled_at ? "enable" : "disable"} or delete ${them}`;
  const here = ends ? [...possible, possible.length ? `and ${ends}` : ends].join(", ") : andList(possible);
  return (
    <Notice icon={LogIn} role="note" title={self ? `You come from ${provider}` : `This User comes from ${provider}`}>
      {provider.charAt(0).toUpperCase() + provider.slice(1)} decides {their} name and email address
      {user.admin_from_group && `, and through its admin group that ${they}'re an Administrator`}. Discurator follows it
      each time {they} sign in there.
      {user.password && ` ${self ? "Your" : "Their"} password is Discurator's own, and isn't the one ${they} use there.`}
      {here && ` Here you can ${here}.`}
    </Notice>
  );
}

function DetailsCard({ user, refusals }: { user: ManagedUser; refusals: Refusals }) {
  const options = useSignInOptions();
  const [dirty, setDirty] = useState(false);
  const { nameOf } = useUserNames();
  return (
    <EditCards back={nameOf(user)} onEditingChange={(editing) => setDirty(!!editing?.dirty)}>
      <LeaveGuard dirty={dirty} name={nameOf(user)} />
      <EditCard
        title="Details"
        icon={Info}
        editor={user.identity_provider ? undefined : (close) => <DetailsEditor user={user} done={close} />}
      >
        <Facts layout="above">
          <Fact label="Display name">{user.name}</Fact>
          <Fact label="Username">{user.username ?? <EmptyValue>None</EmptyValue>}</Fact>
          <Fact label="Email address">{user.email ?? <EmptyValue>None</EmptyValue>}</Fact>
          <Fact label="Signs in with">{waysIn(user, options)}</Fact>
          {user.password?.temporary && (
            <Fact label="Temporary password">
              <TemporaryFact user={user} />
            </Fact>
          )}
          {user.password && <Fact label="Two-factor">{user.two_factor ? "On" : "Off"}</Fact>}
          <Fact label="Administrator">{user.is_admin ? (refusals.admin ?? "Yes") : "No"}</Fact>
          <Fact label="Added">{day(user.created_at)}</Fact>
          {user.disabled_at && <Fact label="Disabled">{day(user.disabled_at)}</Fact>}
        </Facts>
      </EditCard>
    </EditCards>
  );
}

/** Until when their Temporary password works. */
function TemporaryFact({ user }: { user: ManagedUser }) {
  const until = user.password?.expires_at;
  if (hasExpired(user)) return <ToneText tone="warning">Expired. Reset it for a new one.</ToneText>;
  return until ? `Works until ${day(until)}, or until they choose their own` : "Works until they choose their own";
}

function DetailsEditor({ user, done }: { user: ManagedUser; done: () => void }) {
  const [name, setName] = useState(user.name);
  const [email, setEmail] = useState(user.email ?? "");
  const refresh = useRefreshUsers();
  const save = useMutation({
    ...updateUserMutation(),
    onSuccess: () => {
      toast.success("Details saved");
      done();
    },
    onSettled: refresh,
  });
  return (
    <EditForm
      dirty={name !== user.name || email !== (user.email ?? "")}
      busy={save.isPending}
      notice={save.isError ? <Notice tone="danger">{errorMessage(save.error)}</Notice> : undefined}
      onSubmit={() =>
        save.mutate({ path: { id: user.id }, body: { name: name.trim(), email: email.trim() || null } })
      }
    >
      <Field label="Display name" error={name.trim() ? undefined : "Give them a name."}>
        <TextField value={name} maxLength={200} autoComplete="off" onValueChange={setName} />
      </Field>
      <Field label="Email address" optional hint="For you to reach them. Discurator sends no email.">
        <TextField type="email" value={email} autoComplete="off" onValueChange={setEmail} />
      </Field>
    </EditForm>
  );
}
