// Adding a User and what an Administrator does to one afterwards (#1338): a
// Temporary password, shown once, being an Administrator, disabling and
// deleting.

import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import {
  Button,
  Confirm,
  CopyValue,
  Dialog,
  Field,
  Form,
  ItemRow,
  ItemRows,
  Notice,
  Stack,
  Text,
  TextField,
  toast,
} from "kumimono";
import { KeyRound, Layers, Smartphone, UserCog, UserRoundCheck, UserX } from "lucide-react";
import { useId, useState } from "react";

import type { GivenPassword, ManagedUser } from "@/client";
import {
  addUserMutation,
  deleteUserMutation,
  resetTwoFactorMutation,
  resetUserPasswordMutation,
  updateUserMutation,
} from "@/client/@tanstack/react-query.gen";
import { ShownOnce } from "@/components/settings/token-reveal";
import { providerName, useSignInOptions } from "@/components/settings/users";
import { day, errorCode, errorMessage } from "@/lib/format";
import { useUserNames } from "@/lib/user-names";

/** Ask again for what shows a User, whether a change to one was made or refused. */
export function useRefreshUsers() {
  const queryClient = useQueryClient();
  return () => {
    for (const _id of ["listManagedUsers", "getManagedUser", "listUsers", "listAdmins"]) {
      void queryClient.invalidateQueries({ queryKey: [{ _id }] });
    }
  };
}

/** As `auth::username` has it. */
const isUsername = (typed: string) =>
  typed.length <= 64 && /^[a-z0-9][a-z0-9._-]*$/i.test(typed) && !/^\d+$/.test(typed);

const usernameHint = "What they sign in with: letters a to z, digits, “.”, “_” and “-”.";

function usernameError(username: string, error: unknown): string | undefined {
  if (errorCode(error) === "conflict") return errorMessage(error);
  if (!username.trim()) return "Give them a username.";
  if (!isUsername(username.trim())) {
    return "Use the letters a to z, digits, “.”, “_” and “-”, starting with a letter or a digit, and not only digits.";
  }
}

export function NewUserDialog({
  open,
  onOpenChange,
  onAdded,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Once their Temporary password has been seen. */
  onAdded: (user: ManagedUser) => void;
}) {
  const form = useId();
  const [username, setUsername] = useState("");
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [given, setGiven] = useState<GivenPassword>();
  const { nameOf } = useUserNames();
  const refresh = useRefreshUsers();
  const add = useMutation({
    ...addUserMutation(),
    // The Temporary password goes with the dialog.
    gcTime: 0,
    onSuccess: (result) => {
      setGiven(result);
      refresh();
    },
  });
  const close = () => {
    onOpenChange(false);
    setTimeout(() => {
      setUsername("");
      setName("");
      setEmail("");
      setGiven(undefined);
      add.reset();
    }, 200);
  };
  const type = (set: (value: string) => void) => (value: string) => {
    add.reset();
    set(value);
  };
  if (given) {
    return (
      <TemporaryPasswordDialog
        given={given}
        title={`${nameOf(given.user)} is added`}
        open={open}
        onDone={() => {
          close();
          onAdded(given.user);
        }}
      />
    );
  }
  const taken = errorCode(add.error) === "conflict";
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && close()}
      title="New User"
      description="A User who signs in with a username and a password. You'll get a Temporary password to give them next."
      dirty={!!(username || name || email)}
      discardName="the new User"
      notice={add.isError && !taken ? <Notice tone="danger">{errorMessage(add.error)}</Notice> : undefined}
      action={
        <Button icon="add" variant="primary" type="submit" form={form} busy={add.isPending}>
          Create User
        </Button>
      }
    >
      <Form
        id={form}
        dirty={!!(username || name || email)}
        onSubmit={() =>
          add.mutate({
            body: { username: username.trim(), name: name.trim(), ...(email.trim() && { email: email.trim() }) },
          })
        }
      >
        <Field label="Username" hint={usernameHint} error={usernameError(username, add.error)} live={taken}>
          <TextField
            mono
            value={username}
            maxLength={64}
            placeholder="kim"
            autoComplete="off"
            onValueChange={type(setUsername)}
          />
        </Field>
        <Field
          label="Display name"
          hint="What everyone sees them as."
          error={name.trim() ? undefined : "Give them a name."}
        >
          <TextField value={name} maxLength={200} placeholder="Kim Example" autoComplete="off" onValueChange={type(setName)} />
        </Field>
        <Field label="Email address" optional hint="For you to reach them. Discurator sends no email.">
          <TextField
            type="email"
            value={email}
            placeholder="kim@example.org"
            autoComplete="off"
            onValueChange={type(setEmail)}
          />
        </Field>
      </Form>
    </Dialog>
  );
}

/** The Temporary password, once. Only Done closes it. */
function TemporaryPasswordDialog({
  given,
  title,
  open,
  onDone,
}: {
  given: GivenPassword;
  title: string;
  open: boolean;
  onDone: () => void;
}) {
  const { user, temporary_password } = given;
  const until = user.password?.expires_at;
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && onDone()}
      title={title}
      description="Give them both of these. They choose a password of their own the first time they sign in."
      dismissible={false}
      cancel={false}
      action={
        <Button icon="check" variant="primary" onClick={onDone}>
          Done
        </Button>
      }
    >
      <ShownOnce>Copy the Temporary password now. It won't be shown again; if it's lost, reset it for a new one.</ShownOnce>
      <CopyValue label="Username" value={user.username ?? ""} />
      <CopyValue label="Temporary password" value={temporary_password} />
      <Text size="small" muted>
        It works for 7 days{until ? `, until ${day(until)},` : ""} and only to choose a password of their own.
      </Text>
    </Dialog>
  );
}

type DialogProps = { user: ManagedUser; open: boolean; onClose: () => void };

/** A new Temporary password, for someone who has one or, with a username, for someone who only has the provider. */
export function PasswordDialog({ user, open, onClose }: DialogProps) {
  const form = useId();
  const provider = providerName(useSignInOptions());
  const { nameOf } = useUserNames();
  const [username, setUsername] = useState("");
  // What they had when it was asked for: once it's done they have one either way.
  const [given, setGiven] = useState<GivenPassword & { first: boolean }>();
  const refresh = useRefreshUsers();
  const reset = useMutation({
    ...resetUserPasswordMutation(),
    gcTime: 0,
    onSuccess: (result) => {
      setGiven({ ...result, first: !user.password });
      refresh();
    },
  });
  const close = () => {
    onClose();
    setTimeout(() => {
      setUsername("");
      setGiven(undefined);
      reset.reset();
    }, 200);
  };
  if (given) {
    return (
      <TemporaryPasswordDialog
        given={given}
        title={given.first ? `${nameOf(user)} has a password` : `${nameOf(user)} has a new password`}
        open={open}
        onDone={close}
      />
    );
  }
  if (user.password) {
    return (
      <Confirm
        open={open}
        onOpenChange={(next) => !next && close()}
        title={`Reset ${nameOf(user)}'s password?`}
        description={
          user.password.temporary
            ? "The Temporary password they have stops working, and you get a new one to give them."
            : "Their password stops working and they're signed out everywhere, but their API tokens go on working. You get a Temporary password to give them. This can't be undone."
        }
        action="Reset password"
        actionIcon={KeyRound}
        cancel="Cancel"
        busy={reset.isPending}
        notice={reset.isError ? <Notice tone="danger">{errorMessage(reset.error)}</Notice> : undefined}
        onConfirm={() => reset.mutate({ path: { id: user.id }, body: {} })}
      />
    );
  }
  const taken = errorCode(reset.error) === "conflict";
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && close()}
      size="sm"
      title={`Set a password for ${nameOf(user)}`}
      description={`They can then sign in with a username and a password too, and through ${provider} as before.`}
      notice={reset.isError && !taken ? <Notice tone="danger">{errorMessage(reset.error)}</Notice> : undefined}
      action={
        <Button icon={KeyRound} variant="primary" type="submit" form={form} busy={reset.isPending}>
          Set password
        </Button>
      }
    >
      <Form
        id={form}
        dirty={!!username}
        onSubmit={() => reset.mutate({ path: { id: user.id }, body: { username: username.trim() } })}
      >
        <Field label="Username" hint={usernameHint} error={usernameError(username, reset.error)} live={taken}>
          <TextField
            mono
            value={username}
            maxLength={64}
            placeholder="kim"
            autoComplete="off"
            onValueChange={(value) => {
              reset.reset();
              setUsername(value);
            }}
          />
        </Field>
      </Form>
    </Dialog>
  );
}

/** For someone who lost the phone with their authenticator app. */
export function ResetTwoFactorDialog({ user, open, onClose }: DialogProps) {
  const { nameOf } = useUserNames();
  const refresh = useRefreshUsers();
  const reset = useMutation({
    ...resetTwoFactorMutation(),
    onSuccess: () => {
      toast.success(`${nameOf(user)}'s two-factor is off`);
      close();
    },
    onSettled: refresh,
  });
  const close = () => {
    onClose();
    setTimeout(() => reset.reset(), 200);
  };
  return (
    <Confirm
      open={open}
      onOpenChange={(next) => !next && close()}
      title={`Reset ${nameOf(user)}'s two-factor?`}
      description="For a User who has lost their phone. Their password alone then signs them in, until they set two-factor up again. Make sure it's really them who asks."
      action="Reset two-factor"
      actionIcon={Smartphone}
      cancel="Cancel"
      busy={reset.isPending}
      notice={reset.isError ? <Notice tone="danger">{errorMessage(reset.error)}</Notice> : undefined}
      onConfirm={() => reset.mutate({ path: { id: user.id } })}
    />
  );
}

/** A change to a User that a confirm asks for, and what its toast says. */
function useUpdate({ user, onClose }: Pick<DialogProps, "user" | "onClose">, done: string) {
  const refresh = useRefreshUsers();
  const update = useMutation({
    ...updateUserMutation(),
    onSuccess: () => {
      toast.success(done);
      close();
    },
    onSettled: refresh,
  });
  const close = () => {
    onClose();
    setTimeout(() => update.reset(), 200);
  };
  return {
    close,
    save: (body: { is_admin?: boolean; disabled?: boolean }) => update.mutate({ path: { id: user.id }, body }),
    busy: update.isPending,
    notice: update.isError ? <Notice tone="danger">{errorMessage(update.error)}</Notice> : undefined,
  };
}

export function AdminDialog({ user, open, onClose, self }: DialogProps & { self: boolean }) {
  const { nameOf } = useUserNames();
  // It keeps its words while it closes, though by then it's done.
  const [make, setMake] = useState(!user.is_admin);
  if (!open && make === user.is_admin) setMake(!user.is_admin);
  const { close, save, busy, notice } = useUpdate(
    { user, onClose },
    make ? `${nameOf(user)} is an Administrator` : `${nameOf(user)} is no longer an Administrator`,
  );
  return (
    <Confirm
      open={open}
      onOpenChange={(next) => !next && close()}
      title={make ? `Make ${nameOf(user)} an Administrator?` : `Remove ${nameOf(user)} as an Administrator?`}
      description={
        make
          ? "An Administrator manages Users, User groups, Agents, Drives and Media libraries, starts Jobs, and sees, changes and shares every Collection, whoever owns it."
          : self
            ? "You keep your Collections and what's shared with you. Only another Administrator can make you one again."
            : "They keep their Collections and what's shared with them, and no longer see the rest."
      }
      action={make ? "Make Administrator" : "Remove as Administrator"}
      actionIcon={UserCog}
      cancel="Cancel"
      busy={busy}
      notice={notice}
      onConfirm={() => save({ is_admin: make })}
    />
  );
}

export function DisableDialog({ user, open, onClose, self }: DialogProps & { self: boolean }) {
  const { nameOf } = useUserNames();
  const { close, save, busy, notice } = useUpdate({ user, onClose }, `${nameOf(user)} is disabled`);
  return (
    <Confirm
      open={open}
      onOpenChange={(next) => !next && close()}
      title={`Disable ${nameOf(user)}?`}
      description={
        self
          ? "This is you: you're signed out at once, and your API tokens stop working. Everything you own stays. Only another Administrator can enable you again."
          : "They're signed out at once and can't sign in, and their API tokens stop working. Everything they own stays, and you can enable them again."
      }
      action="Disable User"
      actionIcon={UserX}
      cancel="Cancel"
      danger
      busy={busy}
      notice={notice}
      onConfirm={() => save({ disabled: true })}
    />
  );
}

export function DeleteUserDialog({
  user,
  open,
  onClose,
  self,
  onDeleted,
}: DialogProps & { self: boolean; onDeleted: () => void }) {
  const provider = providerName(useSignInOptions());
  const { nameOf } = useUserNames();
  const refresh = useRefreshUsers();
  const remove = useMutation({
    ...deleteUserMutation(),
    onSuccess: () => {
      toast.success(`Deleted ${nameOf(user)}`);
      onDeleted();
    },
    // They may own a Collection by now.
    onSettled: refresh,
  });
  const close = () => {
    onClose();
    setTimeout(() => remove.reset(), 200);
  };
  const { collections } = user;
  if (collections.length) {
    return (
      <Dialog
        open={open}
        onOpenChange={(next) => !next && close()}
        title={`${nameOf(user)} can't be deleted yet`}
        description={
          collections.length === 1
            ? "They own a Collection. Give it to another User first, in its settings."
            : `They own ${collections.length} Collections. Give each to another User first, in its settings.`
        }
        cancel="Close"
      >
        {/* On its own the list would be squeezed on a phone, not scrolled: it hides its overflow. */}
        <Stack>
          <ItemRows label="Collections they own">
            {collections.map(({ id, name }) => (
              <ItemRow
                key={id}
                icon={Layers}
                title={name}
                action={{
                  label: "Change owner",
                  icon: UserRoundCheck,
                  link: <Link to="/collections/$id" params={{ id }} />,
                }}
              />
            ))}
          </ItemRows>
          <Text size="small" muted>
            To stop them from signing in and keep everything they own, disable them instead.
          </Text>
        </Stack>
      </Dialog>
    );
  }
  return (
    <Confirm
      open={open}
      onOpenChange={(next) => !next && close()}
      title={`Delete ${nameOf(user)}?`}
      description={
        <>
          {self
            ? "This is you: you're signed out at once, and your API tokens and preferences go with you."
            : "They're signed out at once, and their API tokens and preferences go with them."}{" "}
          The history keeps {self ? "your" : "their"} name. This can't be undone.
          {user.identity_provider &&
            !self &&
            ` If they sign in through ${provider} again, they start as a new User: disable them to keep them out.`}
        </>
      }
      action="Delete User"
      cancel="Cancel"
      danger
      busy={remove.isPending}
      notice={remove.isError ? <Notice tone="danger">{errorMessage(remove.error)}</Notice> : undefined}
      onConfirm={() => remove.mutate({ path: { id: user.id } })}
    />
  );
}
