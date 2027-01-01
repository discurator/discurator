# Administrators and Users

Every User sees the catalogue, the Rips and the Media libraries, and sees and changes the Collections their owners share with them ([Your collection](../using/collection.md#who-sees-and-changes-what)). Only an Administrator can:
- add, change, disable and delete Users, and make User groups;
- register and change Agents and Drives;
- make and change Media libraries;
- start, stop or retry Jobs.

An Administrator may also see, change and share every Collection, whatever its owner chose. Their User menu, at the bottom of the sidebar, shows an **Administrator** badge.

## Who is an Administrator

- **The first User.** On a server with passwords, whoever [sets it up](install.md#the-first-user) with the Setup code is one.
- **Anyone another Administrator makes one,** in **Settings › Users**: open the User and press **Make Administrator**. **Remove as Administrator** undoes it. The server's [command line](#the-command-line) does the same with `users promote` and `users demote`.
- **The provider's admin group,** on a server with an [identity provider](sign-in.md#an-identity-provider) and `DISCURATOR_OIDC_ADMIN_GROUP` set. Someone in the group is an Administrator from their next sign-in through the provider, and someone who has left it stops being one at theirs. Nothing changes in between, so a session or an API token from before keeps what its User was.

A server that has only a provider starts with no Administrator. Sign in once, and then either be in that group, or make yourself one on the command line:

```bash
docker compose exec server discurator-server users promote you@example.org
```

The group and the other two don't undo each other. Signing in without the group doesn't take away what an Administrator or the command line gave, and someone in the group stays an Administrator until they've left it at the provider. When the server starts without `DISCURATOR_OIDC_ADMIN_GROUP`, it forgets every Administrator the group made.

## Users

**Settings › Users**, under **Access**, lists them: how each signs in, their role, whether they're disabled, and when they last signed in.

![Settings, Users: a table of four Users with how each signs in, their role, their state and their last sign-in, one of them disabled, and New User above it](../images/users.png)

### Adding a User

1. In **Settings › Users**, press **New User**.
2. Give them a **Username**, which they sign in with, and a **Display name**, which everyone sees. An email address is only for you to reach them: Discurator sends no email.
3. Press **Create User**.
4. Copy the **Temporary password** and give it to them, with the username. It's shown only now, and works for 7 days. The first time they sign in with it, they choose a password of their own.

With a provider and no passwords, there's nothing to add here: put them in the group at the provider, and they get their User when they sign in.

Someone new has no Collection, and sees those that everyone may see. They make their own under **Collections**.

### What you can do with a User

Open a User to see how they sign in and which Collections they own. The buttons are at the top of the page, and in the **More** menu on a phone or on a row of the list.

- **Reset password** makes a new Temporary password for someone who forgot theirs, and signs them out everywhere. Their API tokens go on working. For someone who comes from the provider it's **Set a password**, and asks for a username.
- **Reset two-factor** turns it off for someone who lost their phone, so that their password alone signs them in. There are no recovery codes, so this or [the command line](#the-command-line) is how they get back in. Make sure it's really them who asks.
- **Make Administrator** and **Remove as Administrator**, as above.
- **Disable** signs them out at once, stops them from signing in either way, and stops their API tokens. Everything they own stays, and **Enable** lets them back in.
- **Delete** is for a User made by mistake. It's refused while they own a Collection: give each one to someone else first, in [its settings](../using/collection.md#making-renaming-and-deleting-one). The history keeps their name.

A name and email address that come from the provider are changed there. The last Administrator who can sign in can't be disabled, deleted or removed as an Administrator, except on the command line.

### User groups

A **User group** is for sharing: a Collection's owner can share it with the whole group at once. It makes nobody an Administrator.

1. In **Settings › User groups**, press **New User group**, name it, such as "Family", and press **Create User group**.
2. On its page, press **Add User** for each member. The bin beside someone takes them out again.
3. The owner of a Collection, or an Administrator, then shares it with the User group, in the **Sharing** card on the Collection's Settings tab: [Who sees and changes what](../using/collection.md#who-sees-and-changes-what) has the steps. A new Collection is open to everyone until someone does.

With an identity provider, a User group can also follow one of the provider's groups: name it under **Group at** your provider, when you make the User group or later in its **From single sign-on** card. Everyone in that group is then a member too. The server knows of a change there from the User's next sign-in through the provider.

Every User can see the User groups and who is in them. What's shared with a User group is listed on its page, and stops being shared when you delete it.

## The command line

The server's own command line does most of this too. It works when nobody can sign in, and is the way back in: when the last Administrator forgot their password, or the provider is down.

```bash
docker compose exec server discurator-server users list
```

| Command, after `docker compose exec server discurator-server` | What it does |
|---|---|
| `users list` | Every User, with their id, how they can sign in, and what made them an Administrator: `group` (the provider's), `command line` (which is also what Settings gives), or both |
| `users add kim --name "Kim Example"` | Adds a User and prints a Temporary password. With `--admin`, an Administrator |
| `users reset-password kim` | Prints a new Temporary password. For someone who has no username yet, add `--username kim` |
| `users reset-two-factor kim` | Turns their two-factor off |
| `users promote kim`, `users demote kim` | Makes them an Administrator, or takes that back |
| `users disable kim`, `users enable kim` | Stops them from signing in, and lets them again |
| `users delete kim` | Deletes them, unless they own a Collection |

Each takes a username, an email address or the id from the list. It may do any of this to the last Administrator too, so keep one who can sign in. When someone is disabled this way, the server closes what they have open within a minute.
