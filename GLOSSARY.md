# Discurator

A self-hosted tracker for music collections and the media libraries that hold their files. It tracks what is owned (CDs and other physical media, and music owned only as files), by whom, where it is, what condition it is in, and whether and where its audio exists as files.

## Language

**Writing the terms.** A term is capitalised wherever it is a noun, also inside a value: "No Jobs yet", "3 Photos", "Every Format". That goes for the web app, the server's messages and the docs, for each entry's term and for the names in bold within an entry that are nouns (Main label, Slow pass). A verb stays lower-case ("this Drive can't rip yet", "merge them"), and so does a state in the middle of a sentence ("not ripped", "in step"). These are the exceptions:

- **Media library:** in full in buttons, headings, filters, columns and menus, and where a text first names it. A sentence or paragraph that has named it may then say "the library".
- **A disc in a Drive** is a disc until Discurator knows which Copy's it is, and then a Disc: "Insert a disc", "New disc in Study PC", "disc ID".
- **A source's own things** are lower-case: a Discogs release, a MusicBrainz artist, a Discogs collection. So are other people's rips, which AccurateRip and CTDB count.
- **Change** is capitalised where it counts or names entries of the history ("Recent Changes", "2 Changes"), not as the everyday word ("Nothing changes on Discogs", "what changed").
- **Format** is a Medium's. A file format (FLAC, MP3) is lower-case.
- **Administrator** is the role. Whoever installs and runs the server is "whoever runs the server", since they may be someone else.
- **Everyday words** ("every disc you own", "your CD collection") are for the website, the README's opening and the guide's introduction, whose readers don't know the terms yet.

### Catalogue

**Release**:
A published edition of an album. Discurator keeps its own record of it, linked to at most one MusicBrainz release and at most one Discogs release. Nobody owns a Release; it is what a Copy is a copy of.
_Avoid_: Album, CD, record

**Medium**:
One disc, record, tape or other medium of a Release as published, with its position in the set, its Format, its tracklist and, for a CD, its disc IDs (one per pressing whose table of contents differs).
_Avoid_: Disc (that is the physical one), CD

**Format** (of a Medium):
What kind of medium it is as published: CD, Vinyl, Cassette, DVD, Blu-ray, Digital media or Other. One Release can mix them, as a vinyl record with a bonus CD does. A Disc's Format is its Medium's, and only CD Discs can be ripped.
_Avoid_: Media type, medium type

**Release type**:
What kind of Release it is: Album, Single, EP, Compilation, Live, Soundtrack or Other, from MusicBrainz's release group or Discogs' format descriptions.
_Avoid_: Category, kind

**Labels**:
A Release's Labels and catalogue numbers, as an ordered list of entries, each a Label and a catalogue number, either of which may be empty. The first is its **Main label**, used where only one fits (a naming pattern's `{label}`). A Label is text, not an object of its own.
_Avoid_: Label info, catalogue numbers (on their own; they are half of each entry)

**Genres**:
A Release's Genres, as an ordered list: MusicBrainz's by votes, or Discogs' genres followed by its styles.
_Avoid_: Styles, tags

**Packaging**:
How a Release was published to hold its discs, in MusicBrainz's terms: jewel case, slim jewel case, digipak, cardboard sleeve, box, and so on. It is the edition's; what a Copy has is its Sleeve type, which Packaging only suggests.
_Avoid_: Sleeve type (that's a Copy's), case

**Comes with**:
What a Release was published with on top of its Packaging: an obi, a slipcase. Whether a Copy still has them is its Missing parts.
_Avoid_: Extras, accessories

**Release status**:
Whether a Release is official, a promotion, a bootleg, a pseudo-release, withdrawn or cancelled, as MusicBrainz says, or Discogs' Promo and Unofficial Release.
_Avoid_: State, official (as a yes/no)

**Original date**:
When the album was first released, in any edition: MusicBrainz's release group's first release date, or the year of Discogs' master. A Release's own date is its edition's.
_Avoid_: Original year (it can be a full date), first pressing

**Track**:
One entry in a Medium's tracklist.
_Avoid_: Song, file

**Artist**:
A performer or group that Releases and Tracks are credited to, with its own names and links to MusicBrainz and Discogs.
_Avoid_: Performer or band as its name (calling an Artist a performer, as above, is fine)

**Merge** (of Artists):
Putting two Artists that are the same performer together: one is kept, and the other's credits, links and Variants go to it before it is deleted. Each moved credit keeps the name it read as.
_Avoid_: Combine (that is a Pull's, for lists), dedupe, join

**Suggested merge**:
Two Artists a search found likely to be one performer, waiting for a User to merge them or dismiss the pair. **Confirmed** when MusicBrainz ties one's MusicBrainz ID to the other's Discogs ID, **Possible** when only their names agree. A dismissed pair isn't suggested again unless a User brings it back.
_Avoid_: Duplicate (as a noun for the pair), match

**Link search**:
A run over many Releases and Artists that looks, for each one linked to one of MusicBrainz and Discogs but not the other, for its entry in the other source. It works from the object's own values and what its linked source says. What it finds waits as Suggested links. One runs at a time, and it links nothing.
_Avoid_: Bulk link, match job, Scan (that is a Media library's)

**Suggested link**:
A Release or Artist missing one source, with the entries a Link search found for it there, each **Strong**, **Good** or **Weak**. It waits for a User to link one or dismiss it. Linking pulls nothing. An entry another Release or Artist is linked to is shown but can't be linked, since that one is most likely a duplicate. A dismissed one is skipped by later searches until it is brought back.
_Avoid_: Match, candidate (that is one of its entries), Suggested merge

**Artist credit**:
The ordered list of Artists, with joining phrases such as " feat.", that a Release or Track is credited to. Each Artist may be credited under the name as printed there, when it differs from the Artist's own. A credit belongs to one Release or Track; it reads as each name followed by its joining phrase.
_Avoid_: Artist string

**Snapshot**:
What a metadata source (MusicBrainz or Discogs) said about a Release or an Artist, kept as it was fetched: the source's document and when it was fetched. Its fields are its own once filled; its Snapshots show what changed upstream since. A Release's Snapshot can have related ones, such as a MusicBrainz pseudo-release or a Discogs master.
_Avoid_: Cache, source data

**Pull**:
Copying field values from Snapshots into a Release or an Artist when someone asks. For each field they keep its own value, take MusicBrainz's or take Discogs', or for a list Combine them; one field, several, or all of them, as when a Release is created from a source. It keeps which Snapshot each field was last pulled from, so it can show what changed upstream since. Nothing is ever pulled by itself, and neither source wins by default.
_Avoid_: Sync, import (of fields), refresh (that fetches a Snapshot), merge (that is of Artists)

**Combine**:
A Pull's choice for a list field (Labels, Genres, ISRCs): the object's own entries, then MusicBrainz's, then Discogs', without duplicates, compared as matching compares them.
_Avoid_: Merge, union

**Fill-in pull**:
A Pull over many Releases or Artists at once that only fills: an empty field gets the chosen source's value, a list is combined, and a value that's there is left alone. It can fetch the sources again first. It runs in the background, one at a time for the household, and is undone as one Change set.
_Avoid_: Bulk pull, Bulk job (that is a Media library's), backfill

**Original**:
The form of a name or title as printed on the Release, in its own script.
_Avoid_: Native, Japanese name

**Variant**:
An alternative form of a name or title, tagged with its language and script. Transliterations and translations are both Variants; a field can have any number of them.
_Avoid_: Translit, romaji, alias

### Physical collection

**Copy**:
One thing somebody owns of a Release: a physical item, with a Disc for each of the Release's Media, or a Digital Copy. It is a copy of exactly one Release and belongs to exactly one Collection.
_Avoid_: CD, item, instance

**Digital Copy**:
A Copy that is files: a download, a rip of somebody else's disc, a purchase. It has no Discs and no Conditions, isn't tied to a particular Holding, and is never sent to Discogs. Any other Copy is physical, and is just called a Copy.
_Avoid_: File copy, download (as its name)

**Photo** (of a Copy):
A picture of one Copy, not of its Release: damage, a signature, a sticker, proof of its Condition. A Copy's Photos are its own list, in order, each with an optional caption. Whoever may see the Copy's Collection sees them; they go nowhere else (not to Discogs, not into Media libraries).
_Avoid_: Image (a Release's scans and photos of its packaging are its images), attachment

**Disc**:
One physical disc, record or tape in a Copy, a copy of one Medium, of that Medium's Format. A Disc can be missing: the Copy hasn't got it (its bonus DVD was lost, a box set is short a disc). A missing Disc is still the Copy's Disc of its Medium, but it has no Condition, and the Copy's Condition and whether it is ripped go by the Discs it has.
_Avoid_: Medium (that is the published one), CD

**Missing parts**:
Which of the things its Release comes with (an obi, a slipcase) a Copy hasn't got. A Copy has them all until someone says otherwise.
_Avoid_: Damage, incomplete

**Pressing details**:
What a Disc's own surface says about its pressing: its matrix/runout and its mastering and mould SID codes, read off the disc and shown beside the linked Discogs release's identifiers, to tell whether the Copy is that pressing.
_Avoid_: Identifiers (those are Discogs'), barcode

**Condition**:
How worn a Disc (its **Media Condition**) or a Copy's sleeve (its **Sleeve Condition**) is, as a grade on the Discogs scale: M, NM, VG+, VG, G+, G, F, P, best to worst. A sleeve can instead be Generic or have No Cover. A Copy's Media Condition is its worst Disc's, or not graded while any of its Discs isn't; missing Discs are left out. A Discogs account can use options of its own for Conditions ("Needs Cleaning"); a User maps each to a Condition for the Collection linked to it (its **Condition mapping**).
_Avoid_: Grade (fine in prose, but the field is a Condition), quality

**Collection**:
A set of Copies owned by one User, linked to at most one Discogs account's collection. A User may own several. Who else may see or change it is its Household level and its Grants; its owner and Administrators always may.
_Avoid_: CD library, library

**Household level**:
What every signed-in User may do with a Collection, unless a Grant gives them more: nothing (**hidden**: they don't see it, its Copies or their counts), **view** it and its Copies, or **edit** them (add, change, move and delete Copies, rename it). Only its owner and Administrators change it. A new Collection is `edit`, as every Collection was before there were levels.
_Avoid_: Visibility, privacy, permission

**Grant**:
A User or a User group given `view` or `edit` on one Collection by its owner or an Administrator, on top of the Household level. Someone gets the highest of the Household level, their own Grant and those of their User groups, so a Grant only ever adds.
_Avoid_: Share (that is the act), ACL, permission

**Suggested Copy**:
An item of a Collection's Discogs collection that isn't a Copy yet, as an import from Discogs found it, waiting for a User to accept it as a Copy or dismiss it. One that matches a Copy the Collection has without a Discogs item (by Discogs release, barcode, catalogue number or name) is accepted by linking that Copy, not by making one.
_Avoid_: Pending copy, import item

**Import filter**:
Which items of its Discogs account's collection a Collection is for, by Format ("CD only") and by Discogs folder. An import suggests only the items it takes, and saving it withdraws the Suggested Copies it no longer takes. It never touches a Copy: an item that is a Copy stays linked whatever it says.
_Avoid_: Format filter (it takes folders too), sync filter

**Discogs connection**:
A User's Discogs account, connected once through the deployment's Discogs app (OAuth) rather than with a pasted token. Collections link to it instead of to a token, and it signs their requests whoever makes them. Disconnecting it leaves those Collections to be linked again.
_Avoid_: Discogs login, OAuth account, integration

**Discogs push**:
Sending a Copy to its Collection's Discogs account after it is saved: adding it as an item of the account's collection, or setting the item's folder, Conditions, Sleeve type and notes; or removing an item, when a Copy is deleted or moves to another Collection. It runs in the background, and what can't be pushed is reported, never guessed.
_Avoid_: Sync (it goes one way; **Sync** is a Discogs push and a Discogs pull together, as "Sync now" runs them), export

**Discogs pull**:
Running a Collection's import from its Discogs account again, on a schedule or when a User asks: what changed only on Discogs since the two last agreed reaches the Copies, and new items become Suggested Copies. Not a Pull, which copies a Snapshot's fields into a Release.
_Avoid_: Sync (that is both ways, with the Discogs push), refresh

**Folder from Location**:
A linked Collection's mapping of a Location, and the Locations under it, to a folder of its Discogs account. When a Copy's Location changes, the closest mapped Location above it (or its own) sets its Discogs folder, and its Discogs push files the item there. Discurator decides: a folder changed on Discogs sets no Location.
_Avoid_: Folder sync, folder rule

**Discogs conflict**:
A field of a Copy changed both in Discurator and on Discogs since the two last agreed, to different values, or an item gone from Discogs while its Copy is still here. Neither side is written over until a User keeps Discurator's value or takes Discogs'.
_Avoid_: Merge conflict, clash

**Location**:
A physical place where Copies are kept, possibly inside another Location. Locations are shared by every Collection, so one shelf can hold Copies from several Collections.
_Avoid_: Folder, place

**User**:
Someone who signs in to Discurator, with a password, through the identity provider, or either, and owns Collections. An Administrator can **disable** one, which keeps everything they own but stops their sign-in and their tokens until they are enabled again.
_Avoid_: Account, local User (how someone signs in doesn't make them another kind of User), owner (owner is the User's role towards a Collection)

**Username**:
What a User types with their password to sign in, unique whatever its case. A User who only signs in through the identity provider has none.
_Avoid_: Login, user ID

**Identity provider**:
The OIDC service, such as Authentik or Keycloak, that Users can sign in through when whoever runs the server has set one up. A text that has named it may then say "the provider".
_Avoid_: IdP, SSO (the button says "single sign-on" when the provider has no name set), source (that is MusicBrainz or Discogs)

**Temporary password**:
A password the server makes for a new User or for one who forgot theirs, shown once to the Administrator, who passes it on. It works for 7 days, and only to choose a password of one's own.
_Avoid_: Initial password, one-time password (that is a two-factor code)

**Two-factor**:
A six-digit code from an authenticator app, asked for after a User's password once they have set it up. The identity provider has its own, so signing in through it asks for none.
_Avoid_: 2FA, MFA, TOTP

**Setup code**:
The one-time code a new server writes to its log, which its first page asks for before it makes the first User, an Administrator.
_Avoid_: Setup token, invite

**User group**:
Users an Administrator has put together, so that a Grant can name them all at once. Members are added by hand, or come from a group of the identity provider named on it, as it was at their last sign-in, or both. It gives access to Collections and nothing else: it makes nobody an Administrator.
_Avoid_: Group (that can be a performer, or MusicBrainz's release group), team, role

**Administrator**:
A User whom another Administrator or the server's command line has promoted (`discurator-server users promote`), or one the identity provider's admin group (`DISCURATOR_OIDC_ADMIN_GROUP`) held at their last sign-in: either makes them an Administrator, and neither undoes the other. The admin group is optional and takes effect at each sign-in; the command line always works, as the way back in. Only an Administrator manages Users, User groups, Agents, Drives and Media libraries, and starts Jobs and file operations by hand; every User sees Agents, Drives, Media libraries and User groups, catalogues and rips. An Administrator may also see, change and share every Collection, whatever its Household level. A new server's first User, made with the Setup code, is one. A server with only an identity provider has none until someone in the admin group signs in, or someone signs in once and is promoted.
_Avoid_: Admin, superuser, root

**API token**:
A token a User makes for a script or another program, which then acts as them until the User revokes it, within its Token scopes. Shown once, when it is made.
_Avoid_: Personal API token, personal access token (that is Discogs'), PAT, API key, password

**Token scope**:
What an API token may be used for: the REST API, the MCP server, or both, and optionally only reading. Chosen when it is made and fixed after it; tokens made before scopes existed are for the REST API only. A scope narrows what the token can do, never what its User can.
_Avoid_: Permission, grant (a Grant is a Collection's)

**Read-only token**:
An API token with the Read-only scope: it may look at anything its User can, through the REST API or the MCP server, and change nothing.

**Device token**:
The token the Mac app gets when a User signs in to it. It has the API scope, acts as that User, and never expires. There's one per Mac, listed among the User's tokens, where it can be revoked; signing out of the app revokes it.
_Avoid_: Session (that's the web app's), app key

**Mac app**:
Discurator's native macOS app, a companion to the web app on the same REST API: the menu bar, notifications, Browse with a cover grid, and the Copy Sheet. Anything it doesn't have opens the web app at the same page. It has its own version and releases, is built against a released server's API, and needs a server of at least its minimum version.
_Avoid_: Client, desktop app

**Capability**:
A stable name for a feature of the server (`suggested_links`, `running_rip_log`), listed by `GET /api/version`, that a client checks before using it, so it keeps working against an older server without it. Added with the feature, and kept for the rest of the API's major version.
_Avoid_: Feature flag (that's switched on and off), permission (that's a User's)

**MCP server**:
The server's endpoint for AI agents and other MCP clients (`/api/mcp`): tools for searching, reading and changing what Discurator holds, which act as the token's User through the same rules as the REST API. An Administrator turns it on for the whole server.
_Avoid_: AI API, bot

### Ripping and files

**Agent**:
A program on a ripping or library machine that does all the disc and file work on the server's behalf.
_Avoid_: Client, worker, daemon

**Drive**:
One optical drive attached to an Agent, with its own read offset.
_Avoid_: Device, reader

**Drive features**:
What the native Ripping engine detected about a Drive: whether it reads an accurate stream, has C2 error pointers (and in which layout), caches audio (and about how much, and whether FUA empties it), and can read into the lead-in and lead-out. The server keeps the latest, and a User can override the cache and C2 detection.
_Avoid_: Capabilities (that is what a reader can do, in code), drive profile (that is a simulated drive's)

**Read rate**:
How fast a Drive read a stretch of clean audio (no rereads or errors) in a Rip, in times 1×, and where on the disc. The Read rates of a Drive's Rips are its history.
_Avoid_: Speed (that is what the Drive is asked for)

**Usual rate**:
A Drive's median Read rate in one band of the disc (five minutes of audio), from its recent Rips, once enough of them read there. A pass that reads clean audio well under it is a **Slow pass**, and the Agent asks the Drive for its speed again; where the Drive has no Usual rate yet, a fixed lower limit judges instead.
_Avoid_: Expected speed, baseline

**Rip session**:
The ripping of one Disc in one Drive, from inserting it to the finished files.
_Avoid_: Whipper session, job

**Ripping engine**:
The code that reads a Drive's audio for a Rip: the native engine (`discurator-drive`), the only one. The rip pipeline's test and copy passes run on top of it.
_Avoid_: Reader (that is one disc in one Drive, in code), backend, ripper

**Rip**:
The result of one successful extraction of a Medium: its files' provenance, log and verification Verdicts. A Rip of somebody's own Disc belongs to that Disc too, and a Disc can have several Rips.
_Avoid_: Rip session (that is the process), import

**Imported Rip**:
A Rip made from files a Scan found and their ripper's log, not from a disc in a Drive. Its Verdict is our own, worked out from the decoded audio. What the log claims is shown beside it, but decides nothing.
_Avoid_: Log import, external rip

**Migrated Rip**:
A Rip the migration from Discurator 0.11 made of a Disc 0.11 had ripped. 0.11 kept only the verdict, so it has no Drive, read offset, checksums or passes on record, and its log says what 0.11 kept.
_Avoid_: legacy rip, old rip

**Verdict**:
How far a Rip can be trusted. It is one of three values: **Accurate** (every Track matches AccurateRip or CTDB), **Secure** (each Track that doesn't match is in neither database, and the test and copy passes agree on it with no unrecoverable errors), or **Suspect** (anything else, including a lookup that failed for a Track nothing else confirms). A match by only 1 or 2 rips doesn't confirm a Track whose passes weren't clean when the other database has it with other checksums: that Track is Suspect too. Each Track has a Verdict of its own by the same rule, and a Rip's is its worst Track's.
_Avoid_: AR result, accurate yes/no

**Rip state**:
Whether a Disc has been ripped, and how well: its best Rip's Verdict, or **not ripped** without one. A Copy's Rip state is its worst CD Disc's (no other Disc can be ripped), so a Copy is Accurate only when every CD Disc is, and not ripped while any has no Rip. A Digital Copy has none. Whether a Release has files is a separate question: it has Holdings.
_Avoid_: Ripped (on its own), rip status

**Media library**:
A tree of audio files on one server, managed through an Agent.
_Avoid_: Library (on its own)

**Following library**:
A Media library the server keeps in step with another one, its Source library: a Mirror or a Transcoded library. Nothing else changes its files. It is **in step**, **behind** by what it still lacks, or **paused** until an Administrator decides about a large removal. Its Holdings follow the source's, and don't count as more files of their Releases.
_Avoid_: Derived library, replica, synced library

**Source library**:
The Media library a Following library follows. It is always an ordinary one, never itself a Following library, and any number can follow it.
_Avoid_: Master, primary, parent, origin

**Mirror**:
A Following library with byte-identical copies of its Source library's Holdings, at the same paths, as a protection against loss and mistakes. What the source removes or replaces stays in the Mirror's trash for a while. It can take over from its source, or restore it.
_Avoid_: Backup (a Mirror doesn't hold Discurator's database), replica, sync

**Transcoded library**:
A Following library of lossy files converted from its Source library's lossless ones, with its own naming patterns and tag settings, for everything in the source or for albums picked by hand. All its files can be made again, so it protects nothing, and what the source removes is deleted at once.
_Avoid_: Lossy library, converted library, phone library

**Take over**:
A Mirror becoming an ordinary Media library with the files it holds, usually because its Source library is lost. The source's other Following libraries can go with it.
_Avoid_: Promote, failover, switch

**Restore** (from a Mirror):
Copying files from a Mirror back into its Source library, because an Administrator asked: Holdings the source no longer has, or files of it that are damaged or missing.
_Avoid_: Recover, roll back, undo (that is a Change set's, and touches no files)

**Removed Holding**:
A Holding its Source library no longer has, whose files a Mirror still keeps in its trash. It can be restored until they are deleted from there, and is then a Holding of the Source library again.
_Avoid_: Deleted Holding, tombstone

**Holding**:
The files of one Release in one Media library, in whatever folder layout and audio formats they use, with its Extra files. Its tags follow the Release, except in files kept as is (formats Discurator can't tag yet). Its paths don't move by themselves: when what names them changes, its **paths are out of date** until it is renamed. A Holding a Scan found keeps its files as they were until someone applies the Media library's rules: until then its **tags differ**.
_Avoid_: Album, library entry, link

**Extra files**:
A Holding's files that are neither its Tracks' audio nor its cover: logs, cues, playlists, notes, scans of the booklet. They're tracked and moved with the Holding, and never edited.
_Avoid_: Junk, leftovers (files a move leaves behind aren't the Holding's)

**Scan**:
An Administrator's run over a Media library that reconciles it with the disk. It finds new albums as Found albums, recognises files that moved, and forgets Holdings whose files are all gone, listing every change it makes. A **Scheduled Scan** is one the library's Scan schedule starts by itself, as the Administrator who set it; a library's Verify schedule likewise verifies every Holding in it.
_Avoid_: Import, sync, index

**Found album**:
One album a Scan found in a Media library's tree: a folder of audio files, or several joined into one. It waits for an Administrator to confirm it as a Holding, matched or made into a Release, with a Copy or none, or to ignore it. An ignored one stays ignored on later Scans.
_Avoid_: Candidate, match, import item

**Excluded path**:
A part of a Media library's tree that Scans and verify skip, such as a folder of audiobooks.
_Avoid_: Ignore rule (ignoring is what a Found album gets)

**Left behind**:
Files in a Holding's folder that aren't the Holding's (ones a Scan ignored, ones added since, ones another tool put there), when a Job moves the folder. The Job's dry run lists them, and they are left where they are unless the Administrator chooses to bring them along (they become the Holding's Extra files) or trash them. A folder is removed only once it is empty, and a Job's results say what was left where.
_Avoid_: Leftovers, junk, orphans

**Transfer**:
Copying or moving a Holding into another Media library, or delivering a Rip to a Media library on another Agent: its files arrive byte-identical at the target library's paths, checked by hash. Between two Agents the files are relayed through the server, a file at a time as space allows, and carry on where they stopped after a disconnect. A copy makes a second Holding of the Release; a move keeps the one, and moves its old files to the trash once the copies are checked.
_Avoid_: Sync, migration, copy job

**Bulk job**:
One action on many Holdings of a Media library (rename, and more to come), surveyed and planned as a dry run, one Job per Holding, then executed together. Executing it checks each Holding again and refuses one that changed since the dry run.
_Avoid_: Batch, mass job

**Job**:
A plan of file operations in one Media library, made by the server and carried out by the library's Agent, one operation at a time, each checking first that it finds what the plan expects. Planning it is the dry run; executing it queues it.
_Avoid_: Task, Rip session (ripping a Disc is not a Job)

**Stop**:
Ending something that runs or waits its turn before it is done: a Rip, a Scan, a Job, a Bulk job, a Transfer, a Fill-in pull or a Link search. It is then **Stopped by User**, or just **Stopped** when the server ended it by itself, as when a Mirror pauses.
_Avoid_: Cancel (that leaves a dialog or an edit; the API calls the state `cancelled`), abort

### History

**Change**:
One new revision of a Release, Artist, Copy, Collection, Location or Media library: the fields that changed, each with its old and new value. A creation's Change holds every field, and a deletion's holds the object's final state. Every Change belongs to one Change set.
_Avoid_: Edit (that's the act), revision (that's the counter), audit entry

**Change set**:
Every Change one request or one system run made, such as a save in the web app, an MCP tool call, a Discogs pull, or confirming Found albums. It records the User, and how the request came: the web app, an API token, MCP (with the tool), or the system run that made it. Undoing it puts the old values back as a new Change set, through the same rules as any edit. Fields changed since are left alone. Undoing a deletion makes what it deleted again, with its old ids. Undoing a Merge brings back the merged Artist and moves its credits back, but those edited since.
_Avoid_: Commit, transaction, batch
