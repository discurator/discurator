# The history, and your account

## The history

Discurator keeps a history of every change to the things you edit, and almost every change can be undone.

### Changes and Change sets

- A **Change** is one new revision of a Release, Artist, Copy, Collection, Location or Media library: the fields that changed, each with its old and new value. Making something is a Change holding every field ("Made"), and deleting it is a Change holding its final state ("Deleted").
- A **Change set** is every Change that one action made: a save in the web app, a Pull, linking a Suggested link, a Merge, confirming Found albums, a Discogs pull, a script's request with an API token, or an AI agent's tool call through the MCP server. It records who made it, when, and how.

So one Pull that changed three fields of a Release is one Change set with one Change; accepting twenty Suggested Copies is one Change set with many Changes; and undoing is always done one Change set at a time.

### Recent Changes

**Recent Changes**, under Manage in the sidebar, is everyone's history, newest first. Each row has **When**, **Who** (the User, or Discurator itself for something nobody started, such as a scheduled run), **How** (Web app, an API token by its name, MCP with the tool, or the kind of run, such as Pull, Merge, Suggested link or Fill-in pull), **What changed** (the object and its fields, or "and 3 more") and how many **Changes**.

![Recent Changes: a table of Change sets with When, Who, How (Web app or Rip) and What changed, such as a Release's Notes and a Media library made](../images/recent-changes.png)

**Filter titles, names…** finds the Changes to something by its name, in any of its Variants. A name it had before finds it too, and so does the name of something since deleted. A Copy goes by its Release's title.

**Filters** narrows it by **Who**, **How**, **Token** (one of your API tokens), **What changed** (Releases, Artists, Copies, Collections, Locations or Media libraries) and **When** (Today, Last 7 days, Last 30 days, or from one day to another).

Press **When** at the top of its column to put the oldest first; on phones it's in the sort menu. **Columns** hides the columns you don't need, on all your devices.

Press a row to open its Change set: who, how and when, a line such as "1 Change: 1 Release changed." (a run someone started, such as a Pull, adds "Started in the web app."), **Undo…**, and each Change with its fields, old → new.

You see the Changes to what you may see: the catalogue, the Media libraries, and the Collections and Copies shared with you.

### An object's history

The same history is on each thing's own page, limited to it:
- a Release's **History** tab;
- an Artist's page, on its **History** tab;
- a Copy's **History** tab, in its panel;
- a Collection's **History** tab;
- a Location's **History**, beside its Copies;
- a Media library's **History** tab.

A Change set that changed more than this object says "Part of a Change of 1 Release, 1 Artist and 1 Copy made", with **See all of it**, which opens it on Recent Changes. The list ends with "History starts here" at the oldest Change Discurator kept.

### Undoing

1. Press **Undo…** on a Change set, in an object's history or on Recent Changes.
2. A preview says what undoing would do, object by object:
   - **Puts back N fields**: each field's value now, and what it goes back to;
   - **Deletes it**: for something the Change set made, when nothing has changed it since;
   - **Brings it back**: for something the Change set deleted, with the fields it's made again with;
   - **Leaves N alone**: fields changed again since, each with why ("It has been changed since").
3. Press the button, which says what it does: **Undo 2 fields**, **Restore Kind of Blue**, **Delete …**.

![The Undo preview over a Change set: it puts back one field, the Release's Notes, from its text now to none, with Cancel and Undo 1 field](../images/undo-preview.png)

Undoing is a Change set of its own, so it shows in the history, and it can be undone too. A message says what it did. If nothing can be put back, because everything has been changed since, the preview says "Nothing to undo" and lists why.

- **Deletions.** Undoing a deletion makes the deleted thing again, with its old id, as it was: a deleted Copy comes back with its Discs, Conditions and Location, and links to it work again. A Location can be deleted only once it's empty, so to bring back a Copy and its Location, restore the Location first.
- **Merges.** Undoing a Merge brings the merged Artist back, with its id, and moves its credits back to it, except those edited since.
- **Links and bulk actions.** Undoing a link from Suggested links removes the link and puts the Suggested link back for review. A Fill-in pull, or linking every strong match, is one Change set, so one undo takes it all back.

### What can't come back

Undo works through the same rules as any edit, and some things are outside it:
- **Fields changed since** are left alone: undo never writes over a later change. Undo that later change first if you want both gone.
- **Files.** Undo changes Discurator's records, not files. Renamed, retagged, moved or deleted files in a Media library aren't moved back; files a Job replaced or removed are in the library's trash for a while ([Media libraries](libraries.md)).
- **A deleted Media library's Holdings.** Undoing its deletion brings back the library and its settings. A Scan finds its albums again, to be confirmed once more ([Deleting a Media library](../agent/libraries.md#deleting-a-media-library)).
- **Discogs.** Undo changes Discurator's records; what a Discogs push already sent to a Discogs collection isn't undone there by itself. A Copy brought back isn't linked to its old Discogs item again.
- **A Photo's image** isn't kept once the Photo is deleted: undoing brings back its place and caption, not the picture.
- **Things outside the history**: Rips and their logs, Snapshots, Suggested links dismissed, your settings and tokens. Each of those has its own way back, or none.
- **Media library settings** can be undone only by an Administrator.

## Your account

Your account is the User you sign in as, with a username and a password, through your household's or organisation's own sign-in page, or either. The User menu, at the bottom of the sidebar, has **Settings**, **About Discurator** (the server's version, licence and links), the **Theme**, how **Times** read, and **Sign out**. An Administrator has an **Administrator** badge there.

**Settings** has your own sections under **Account**, and the server's under **System**. An Administrator also has **Access**, with the Users and User groups.

### Preferences

How Discurator looks and reads for you. Each choice shows at once, and is kept with your account, so it follows you to every browser you sign in with.

- **Appearance**
  - **Theme**: Dark (the default), Light, or Match system.
  - **Accent**: the colour of buttons and highlights: Orange (the default), Teal or Violet.
  - **Users' names**: how Discurator names its Users wherever it does, such as a Collection's owner or who made a Change: by full name (the default), username or both, as in "Kim Sato (kim)". A User who only signs in through the identity provider has no username, so they always show by full name. Titles and Artists' names are under [Names and Variants](#names-and-variants).
- **Dates and times**
  - **Times**: how long ago something was, such as "21 hours ago" (the default), or its date and time.
  - **Time zone**: the browser's (the default), or one you pick.
  - **Date and number format**, and **Clock**: the browser's (the default), or as written in a country you pick, such as Finnish dates with a British clock.
- **Lists**
  - **Rows per page**: how many rows every list shows on a page: 25, 50, 100 or 200. When you pick another number at the bottom of a list, such as Copies or Releases, that list keeps its own. Copies shown as covers has 48 on a page until you choose. The list of Bulk jobs shows 100 at most.

The User menu has the Theme and Times too.

### Names and Variants

Which form of titles and names you see: the Originals, or Variants in the languages and scripts you pick, in your order of preference. [Originals and Variants](catalogue.md#originals-and-variants) explains it.

### Security

**Settings › Security** is how you sign in. What it shows depends on what the server offers.

- **Password** says which username you sign in with. **Change password** asks for the one you have and a new one, of at least 12 characters. It signs you out in your other browsers. Your API tokens keep working.
- **Two-factor** is below.
- **The identity provider**, under its own name or **Single sign-on**: **Connect** lets you sign in through it as well as with your password. Do that before you sign in through it for the first time, or you get a second User with nothing in it. **Disconnect** goes back to only your password.

**If you forgot your password,** ask an Administrator for a new one. You get a Temporary password, which works for 7 days and only to choose one of your own.

#### Two-factor

With two-factor on, signing in with your password also takes a six-digit code from an authenticator app on your phone, or from a password manager that makes them. Someone who learns your password then still can't sign in.

1. In **Settings › Security**, press **Set up two-factor**, and give your password.
2. **Step 1 of 2:** scan the QR code with your app, or copy the key into it. On a phone, **Open in an authenticator app** adds it to an app on the same phone. Then press **Next**.
3. **Step 2 of 2:** type the code the app shows for Discurator, and press **Turn on**. You're signed out in your other browsers.

![Set up two-factor, step 1 of 2: a QR code to scan with an authenticator app, the key to copy instead, and Next](../images/two-factor.png)

Each code works once. There are no recovery codes: if you lose your phone, an Administrator can reset two-factor for you, and you set it up again. Whoever runs the server can also do it on [the command line](../server/admins.md#the-command-line). **Turn off** asks for your password.

Signing in through the identity provider doesn't ask for a code from here, since the provider has its own.

### API tokens

An **API token** lets a script, another app or an AI agent use Discurator as you, until you revoke it. Make one for each script or app, so each can be revoked on its own.

1. In **Settings › API tokens**, press **New token**.
2. Under **What is it for?**, give it a name you'll recognise later, such as "Claude Code (read-only)".
3. Under **What may it use?**, tick its **Token scopes**:
   - **API**: the REST API, for scripts and other apps;
   - **MCP**: the MCP server, for AI agents;
   - **Read-only**: it may look at anything you can, and change nothing.
4. Press **Create token**.
5. Copy the token now: it's shown once, and never again. If it's lost, revoke it and make another.

![The New API token dialog: named Claude Code (read-only), with the API, MCP and Read-only Token scopes ticked, and Create token](../images/new-token.png)

A script sends it with each request as `Authorization: Bearer …` ([The REST API](../api/index.md)). The list shows each token's Token scopes, when it was made and when it was last used, with **Revoke**. Token scopes are fixed when the token is made; a Token scope narrows what the token can do, never what you can. Every change a token makes shows in the history with its name, and Recent Changes can filter by it.

### The MCP server, from an AI client

The **MCP server** lets AI agents and other MCP clients, such as Claude Code, search, read and change the collection as you. An Administrator turns it on for the whole server ([Optional features](../server/optional.md#the-mcp-server)); **Settings › MCP server** says whether it's on.

To connect a client:
1. Make a token with the **MCP** Token scope (above). Tick **Read-only** too for an agent that should only look.
2. Open **Settings › MCP server**. It shows the server's MCP URL, and the command for Claude Code or a JSON configuration for other clients, each with **Copy**.
3. Put your token in place of `<your token>` and run it, or paste it into the client's settings.

The agent is held to the same rules as you in the web app: it sees what you see, and its changes go in the history as MCP, with the tool. Clients that can only sign in with OAuth, such as claude.ai's web connectors, can't connect yet.

### Agents, Drives and Media libraries

**Settings › Agents and Drives** lists the Agents: each one's name, whether it's online, and its version. Press one for its page, with what it does (rips, hosts Media libraries), its Drives and its Media libraries. **Settings › Media libraries** has each library's settings. Every User can see them; only an Administrator changes them, and the page names the Administrators to ask.
