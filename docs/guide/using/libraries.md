# Media libraries: Scans, Found albums and Holdings

A **Media library** is a tree of audio files on a machine with an Agent: the folder your music player or media server reads, say. Discurator knows which album each folder holds, keeps the files named and tagged by the library's rules, and checks that they're still sound. Rips go into a library, and the albums already there are brought in by a **Scan**.

The files of one Release in one library are a **Holding**. A Release can have Holdings in several libraries, or two in one.

Every User sees the libraries and their Holdings. Only an Administrator starts Scans, confirms Found albums and starts Jobs that change files, such as renaming. Setting a Media library up (its folder, naming patterns, Excluded paths, trash and schedules) is in **Settings › Media libraries**, and what an Administrator needs to know about it is in [Media libraries](../agent/libraries.md).

## The Media libraries page

**Media libraries**, under Browse in the sidebar, lists the libraries in a column: each one's name, Agent (and whether it's online), how many Holdings and how much space, when it was last scanned, and, for an Administrator, how many Found albums wait. A [Mirror](#mirrors) is right after the library it follows, with how it stands in place of the counts, and its Holdings aren't counted again in the totals. Pick one to see it. On a narrow screen the list is a page of its own.

A Media library's page has its Agent, folder, last Scan and schedules at the top, with **Settings** and, for an Administrator, **Start Scan** and, while Found albums wait, **Match all again**. **Settings** opens the library in Settings, and **Open Media library** there brings you back. Its tabs are **Holdings**, **Scan** (an Administrator's) and **History**.

## Scans

A **Scan** reconciles a Media library with what's on the disk. The Agent reads every file under the library's folder, except its **Excluded paths**, and the server compares them with the Holdings it knows:
- an album it doesn't know becomes a **Found album**, waiting for an Administrator;
- files that moved, or were renamed by another program, are recognised by their contents and followed;
- a Holding whose files are all gone is forgotten.

A Scan changes nothing on the disk, and confirms nothing by itself. The **Changes** view lists every change it made.

### Running a Scan

1. Open the Media library and press **Start Scan**.
2. **New Digital Copies go to**: an album no physical Copy has is proposed as a Digital Copy in this Collection. Pick none to propose only Holdings with no Copy. You can change each before confirming.
3. **Look them up on MusicBrainz and Discogs**: matching then asks both sources about albums the catalogue doesn't know, within their rate limits, so a large tree takes hours to match. You can review what's matched meanwhile. Off, only Releases already in the catalogue are matched, and you make the rest from their tags.
4. Press **Start Scan**.

The Scan tab shows it reading the tree (**Reading files**: "1,200 files, 10 MB so far", with **Stop Scan**), then matching, then a summary: "Scanned just now · 15 files, 10 MB · 2 new Found albums". **See every change** opens the Changes view, where **Filters** picks an earlier Scan or one kind of change. An Administrator can also give the library a schedule, so it's scanned every night or week by itself ([Scheduled Scans and verifies](../agent/libraries.md#scheduled-scans-and-verifies)).

![A Media library's Scan tab after a Scan: the line that sums it up, a notice that one album matches strongly, with Confirm 1 strong match, and the Found album to review, with its folder, files, match and Release](../images/media-library.png)

## Found albums

A **Found album** is one album a Scan found: a folder of audio files, or several folders joined into one (a two-disc set in `CD1` and `CD2`, say). Each waits on the Scan tab, under **To review**, for an Administrator to confirm it or ignore it. **Confirmed** and **Ignored**, beside it above the list, show the rest.

### How a Scan matches them

For each Found album, matching looks for its Release, in this order:
1. **Its log's disc ID**, when the folder has a ripper's log: a Release here with a Medium of that disc ID, or, looking up, the one release MusicBrainz knows by it, is a **Strong** match. So is **the MusicBrainz album ID in its tags**, when a Release here is linked to it.
2. **Releases already in the catalogue**, by a Discogs release ID, barcode or catalogue number in its tags, or by its artist and title with as many Tracks, their lengths within 5 seconds: **Strong**, **Good** or **Weak**, by how much agrees.
3. **MusicBrainz and Discogs**, when the Scan looks them up and nothing here is Strong: the releases its tags' MusicBrainz and Discogs IDs name, then a search, the same way.

A match by **an ID or a code** (the MusicBrainz or Discogs ID, the barcode or a catalogue number) is also **Strong** when everything else agrees: the title (or one of its other forms), the number of Tracks, and every Track's length, within 5 seconds, with each length known on both sides. A match by artist and title alone is never Strong.

Because **Confirm N strong matches** confirms each without showing it, two things keep a match from being Strong, whatever made it so:
- **Several fit equally well.** When more than one release would be Strong, each is Good, and you choose. A MusicBrainz release and the Discogs release MusicBrainz links it to are one edition, not two: they are one match, carrying both, Strong if either would be, and confirming it makes a Release linked to both (when the Collection the Copy goes in, or the Scan's, is connected to Discogs). So an album whose tags name its edition on both sites, or whose log's disc ID finds the release its tags' Discogs ID belongs with, is still a Strong match.
- **A Release here may be the same album.** While any Release already in the catalogue is suggested, however weakly, a release only on MusicBrainz or Discogs is Good at most. Otherwise confirming could make a second Release of one you have, linked only to the other source.

Each match has a strength (Strong, Good or Weak), says where it was found (**Already in Discurator**, or on MusicBrainz or Discogs) and why ("The files' MusicBrainz album ID is this Release's"). An album nothing matched says "Nothing matched" and needs a Release.

Matching also proposes the **Copy** the files belong to:
- **The files of a Copy** in a Collection: a physical Copy of the Release. Its Imported Rips go on that Copy's Discs ([Imported Rips](ripping.md#imported-rips)).
- **A new Digital Copy** in the Collection the Scan named, when no physical Copy has it.
- **Holding only**: the files, with no Copy, nobody's, in no Collection.

### Reviewing the list

Each row on **To review** shows the folder, its files, what its log claims (or "No log"), the match with its strength, and the proposal. **Filter folders, titles, Artists…** searches the folder, the title and Artist its tags have, and those of the Release it's proposed as. **Filters** narrows by match strength, or to albums nothing matched. Press a column's header to sort by it, by the strongest match first, say; on phones, sorting has a menu of its own. **Columns** hides the columns you don't need.

When some match strongly, a banner says so, with **Confirm N strong matches**. It asks first, then confirms each with the Copy its proposal says. That's the quick way through a big Media library: confirm the Strong ones together, then go through the rest one by one. You can also tick rows to confirm them, set their Copy, match them again, or ignore them, from the bar that appears (above the list, or along the bottom on a phone).

**Match all again**, at the top of the Media library's page, looks for every waiting album's Release again: after you've added Releases by hand, say, or when MusicBrainz didn't answer the first time. It asks first. A Release or Copy you chose for an album stays chosen, and each row says "Matching…" until its turn comes.

### Confirming one, step by step

Press a row. Its sheet opens beside the list:
1. **Release**: the proposed Release, with its strength and why. Below it, the album's tags beside the Release, field by field and Track by Track, with the differences in yellow: the title, album artist and year, then each Track's title and length. Many differences, or very different lengths, mean the match is wrong. For a release proposed from MusicBrainz or Discogs, rather than one already in the catalogue, press **Compare with MusicBrainz** (or **Discogs**) first: the sheet asks the source only when you do.
2. If it's not the right Release, press **Choose another…** (or **Choose a Release…**, when nothing matched). The choices are:
   - **What matching suggested**: the candidates;
   - **A Release already here**: what **Search Releases** finds in the catalogue;
   - **From MusicBrainz or Discogs**: paste a link to a release at the top, and the Release is made from it on confirming;
   - **Create a Release from its tags**: the title, artist, and each Track's title, artist and length, as the files have them, one Medium per disc.

   Pick one and press **Use this Release**.
3. **Copy**: pick whose files these are (above).
4. Press **Confirm**. The album becomes a Holding of the Release, its files staying exactly where and as they are, and the sheet moves on to the next album.

**Ignore** sets an album aside: it stays ignored on later Scans, under **Ignored**, where **Bring back** returns it to review. **Match again** looks for its Release again, after you've added the Release by hand, say.

**N files**, at the end, lists its files. Its other files, such as logs, cue sheets and the booklet's scans, become the Holding's **Extra files**.

### With an AI agent

An Administrator can go through the review with an AI client connected to the [MCP server](history-and-account.md#the-mcp-server-from-an-ai-client), with a token that isn't Read-only. Its tools list the Media libraries and their Found albums, read one with its tags, files and log beside the suggestions, choose a Release or Copy for some, match them again, confirm them and ignore them, much as the list does. The agent confirms only the albums it names, at most 50 at a time, never "every strong match" by itself: ask it to show you what each would become, and tell it which to confirm. A Read-only token can only look, and a User who isn't an Administrator isn't offered them.

### After confirming

A confirmed Holding keeps its files exactly as they were found: the same folders, file names and tags. So it usually shows two marks on the Holdings tab:
- **Tags differ**: its tags aren't yet as the Media library's rules and the Release would have them;
- **Paths out of date**: its folder and file names aren't where the library's naming patterns put them.

Both are fixed when you're ready (below), so nothing changes on the disk until you choose.

## Holdings

The **Holdings** tab lists the Media library's Holdings: each one's Release and Artist, year, folder, formats (such as "12 FLAC"), size, Verdict, what's to do to its files, and Copy. The line above it counts them and their size, with links to those whose tags differ, whose paths are out of date, that are Suspect, that have no Rip, that are Holding only, and that have files the Agent can't write, and to Bulk jobs not ended yet. **Filters** narrows by:
- Tags (differ, or as the Release's) and Paths (out of date, or up to date);
- Verdict and Rip: the Verdict of the Rip its files came from, and whether there's one at all;
- Verification: **Not verified**, the Holdings a check found it couldn't verify;
- Format and Quality (lossless or lossy), including files **Kept as is** (formats Discurator can't tag yet, left untouched);
- Copy (with one, or Holding only) and Collection;
- Permissions: files the Agent can't write, or every file writable.

Every column but Formats and Copy sorts from its header. **Files, most pressing first** starts with the files the Agent can't write, then those whose tags differ, then paths out of date, then Jobs on their way.

### Files the Agent can't write

A Scan checks whether the Agent may write each file, without changing anything. When some Holdings have files it can't write, the Holdings tab says how many above the list, and **Show them** filters to them. Their rows say "Can't write N files". Close the notice with its ×: this browser then keeps it away until more Holdings have them, and the count's link in the line above the list still filters to them. A Holding's sheet lists the folders the Agent can't write, each with its full path, and its **N files** marks each such file.

Retagging, renaming and moving those files fails with "Permission denied" until the folders' permissions are put right on the Agent's machine, as [Files the Agent can't write](../agent/libraries.md#files-the-agent-cant-write) says. The next Scan finds them writable again.

### A Holding's sheet

Press a row to open the Holding's sheet, under its Release's title and cover, with **Open Release**: its folder and layout, files, Extra files, when it was last verified, its Copy, the Rips its files came from, and its Jobs. A Release's **Files** tab has the same for each of its Holdings, in every Media library.

### Which Copies have files

A Copy's files are the Holding confirmed or ripped for it: the Holding's Copy line says which ("Copy in Robin's CDs"), and the Copies list's **Holdings** column and filter show which Copies have them. A Digital Copy isn't tied to a Holding. A Release has files whenever it has a Holding, whoever's Copy they are.

### Tags differ: metadata drift

A Holding's tags follow its Release. When you edit a Release (a corrected Track title, a Pull that brings in Genres), Discurator writes its Holdings' tags again by itself. Two things leave a Holding's tags differing from what they should be:
- **A Holding a Scan found** keeps the tags it was found with until someone applies the Media library's rules.
- **Files kept as is** can't be tagged.

To fix a Holding's tags, press **Fix tags** on its sheet (under "Not yet as Music names them"). For many, tick them on the Holdings tab and press **Fix tags…** in the bar. To change what the tags say, change the Release instead: edit it, or pull from its sources ([Pulls](catalogue.md#pulls)), and its Holdings follow.

### Renaming

A Holding's paths don't move by themselves. When what names them changes, such as the Release's title or the Media library's naming patterns, the Holding's **paths are out of date** until it's renamed:
- **One Holding:** on its sheet (or the Release's Files tab), press **Preview rename**. It lists the folder and every file, now and after, and says whether anything collides. Press **Apply rename**.
- **Many:** tick them on the Holdings tab (or tick the header's box, then **Select all N that match**) and press **Rename…** in the bar. That plans a **Bulk job** (below).

Media servers that read the Media library see each renamed folder as an album removed and another added; let them rescan.

### Bulk jobs

A **Bulk job** is one action on many Holdings: **Rename…**, **Fix tags…**, **Copy to…**, **Move to…**, and under **More**, **Write ReplayGain…** and **Verify files…**. Each starts as a **dry run**, on its own page under **Jobs › Bulk jobs**:
1. Once it says **Dry run ready**, it says what it would do: how many Holdings, how many files move, how many files are left behind, and which Holdings it skips and why ("the Holding's paths are as the Media library's patterns name them already"). Nothing has moved yet.
2. Check it, and change what happens to files left behind (below).
3. Press the button that does it, such as **Rename 3 Holdings**, or **Discard dry run**.
4. It runs one Job per Holding. Its page follows them: renamed, failed, and refused because the Holding changed since the dry run.

**Stop Bulk job** asks first: what is still queued doesn't run, and what's running finishes. A copy, a move or a restore that's under way stops too, also while it waits for an Agent, and what was copied of an unfinished Holding goes to the Media library's trash. Files a restore has already put back into a Holding that's still there stay. Stopping a Bulk job part way leaves each Holding either done or not, and running it again carries on with what's left.

**Verify files** reads each of a Holding's files again and checks it's still what was recorded: a file that's damaged, changed or gone is reported. A file the disk can't read makes the Job fail once the others are checked, and here is [what to do about it](../agent/libraries.md#files-the-disk-cant-read). An Administrator can give the library a Verify schedule, so every Holding is verified each week or month.

## Mirrors

A **Mirror** is a second copy of a Media library, on another disk or in another house, which Discurator keeps the same by itself: every file, at the same path. An Administrator makes one ([Mirrors: a second copy](../agent/libraries.md#mirrors-a-second-copy-on-another-disk-or-offsite)), and every User can see how it does.

**On its own page**, which opens on the **Mirror** tab:
- **Keeping in step with** the library says whether every file is there, and since when. If not, it says how much waits ("214 files, 6.2 GB behind"), for what, and about how long the rest takes. A first copy shows how far it has come. Found albums of the library aren't mirrored until they're confirmed, and it says how many there are.
- **What it protects** says where the Mirror is, how long its trash keeps what the library removes, how many files its last verify found intact and how many it repaired, and its highest speed. A Mirror on the library's own machine says in yellow that it isn't an offsite copy.
- **Latest repairs** lists files a verify found damaged or missing, which were copied again from the library.

Its state is beside its name:

| State | What it means |
| --- | --- |
| **In step** | Every Holding of the library is there. |
| **Reading its folder** | Its folder is read before it starts, to see what is there already. |
| **Dry run ready** | Its folder has files, and an Administrator has to look at what happens to them before anything is copied. |
| **First copy** | It has never had everything yet. What's there already is safe. |
| **Behind** | Files wait to be copied. In grey, they wait for its Agent or the library's to come back, or for its copying hours. |
| **Behind for N days** | It hasn't caught up for more than 7 days. |
| **N files keep failing** | Those files failed three times, and [the page says why](#files-that-keep-failing). The rest goes on. |
| **Needs an upgrade** | Its Agent is too old for Mirrors, and nothing is copied until it's upgraded. |
| **Paused** | The library lost many Holdings at once, and nothing changes until an Administrator [answers](#when-a-mirror-pauses). |

**Verify now**, an Administrator's, reads every file of the Mirror again, and copies again what isn't as it should be.

### When a Mirror pauses

A disk that isn't mounted looks empty to a Scan, which then forgets every Holding on it. A Mirror that followed at once would throw away the very copy you need. So when its Media library loses more than 10 Holdings, and more than 5% of the Mirror, within a day, the Mirror pauses. Nothing is copied, renamed or removed there until an Administrator says what to do. A file on its way from another Agent stops part way, and carries on from there afterwards.

- **Keep all 312**, on the Mirror's page, is the safe answer, and the right one when you aren't sure. Nothing is lost: the files stay where they are, and the Mirror carries on with the rest. If the library gets the same music back, it's matched with what the Mirror kept, and nothing is copied again. It's one press, and you can still remove them later.
- **See what would go** lists those Holdings, with their folders and sizes. Look here first if you did remove them yourself, such as after selling a part of the collection. Only this page has **Remove 312 Holdings…**, which asks first. It moves their files to the Mirror's trash, from where they can be [restored](#restore-from-a-mirror) until the day it names.

If the disk was the reason, mount it, press **Start Scan** on the library's page and confirm its albums. You needn't answer at all then: when everything is back, the pause ends by itself.

If more Holdings have gone while you looked, **Remove** removes nothing, and the page shows the new count and asks again. Afterwards the Mirror's page says who answered, what and when. Each Mirror of a library asks for its own answer. Every User can read the list, but only an Administrator can answer.

If you kept them, the Mirror's page says how many it keeps, and **Restore or remove them** leads to the **Kept** list of its [Restore tab](#restore-from-a-mirror). There you can put them back in the library, or remove all of them with **Remove all 312 kept…**.

### Restore from a Mirror

When the Media library has lost a Holding, or a file of one is damaged, an Administrator can bring it back from the Mirror. **The trash's days are how long you have to notice:** a removed Holding stays in the Mirror's trash for 30 days, or the time you set, and then it's gone there too.

If the library's disk isn't mounted, mount it and scan the library instead: nothing needs restoring.

1. Open the Mirror and its **Restore** tab. It lists:
    - **Removed:** Holdings removed from the library, with the day each leaves the trash. The last seven days are in yellow ("4 days left").
    - **Kept:** Holdings the Mirror kept when it [paused](#when-a-mirror-pauses). It's there only when there are any.
    - **Damaged or missing:** each file of the library that its last verify or Scan found so.
2. Tick what you want back, or the header's box for the whole page, and press **Restore 3…**. **Restore…** in a row's **⋯** menu takes just that one.
3. The **dry run** opens, a [Bulk job](#bulk-jobs) of its own. It says how many files are copied and how large they are, which Holdings go beside their old folder because something else is there now, which damaged files go to the library's trash, and what can't be restored and why. Nothing has changed yet.
4. Press **Restore 3 Holdings**, or **Discard dry run**. The page follows the copying, and says when the library has them again, with their Tracks and Rips.

There are two shorter ways in:
- **From the library's page:** when files of it are damaged or missing and a Mirror has them intact, a notice says so. **Restore them…** opens that list.
- **From the Release:** when a library has lost its files, its **Files** tab says which Mirror still has them and until when. **Restore to Lossless…** opens the dry run.

Some things need a step more:
- **Its Release was deleted.** **Open Change** shows the Change that deleted it. Undo that first, and the Release comes back. Then restore, or press **Plan it again** on the dry run.
- **Edited** beside a file means it has the same music but other tags, or isn't music, so someone probably changed it on purpose. The header's box leaves it out. Tick it by itself to replace it with the Mirror's.
- **An Agent is offline.** The restore waits and carries on where it stopped, and the Mirror's trash keeps the files meanwhile.
- **A Holding failed**, for a full disk say. The files are still safe in the Mirror. Fix the cause and press **Retry**.

What happens to the files is in [Restoring from a Mirror](../agent/libraries.md#restoring-from-a-mirror).

### When the Media library is lost

If the Media library's disk or machine is gone for good, the Mirror can take its place: **Take over…** in the **⋯** menu of its page, an Administrator's. Nothing is copied and no file changes. [When the Media library is lost](../agent/libraries.md#when-the-media-library-is-lost) goes through it, from what the Mirror lacks to what becomes of the old library.

The page also says how many Holdings are only in the Mirror's trash, and from which day they are deleted. They can't be restored after the Mirror has taken over.

### Files that keep failing

A file that couldn't be copied three times is listed on the Mirror's page under **Files that keep failing**, with the reason: a full disk, say, or a folder its Agent may not write. The other files go on. The Mirror tries these again by itself, less and less often. When you have fixed the cause, press **Retry** to have them tried at once.

### In the status bar

An Administrator's status bar has a task, on every page, for each Mirror that is **paused**, has been **behind for more than 7 days**, or has **files that keep failing**. Its button opens the Mirror, and the task goes by itself once the problem is solved.

### Its Holdings, and its Media library

The **Holdings** tab lists what the Mirror holds, each **In step**, **Behind** with what it waits for, or **Kept** though the Media library no longer has it. **Filters** narrows by the same. Nothing is renamed, tagged or removed there: change the library, and the Mirror follows.

**On the library's page**, **Its Mirrors** lists its Mirrors above the tabs, each with its state. **In a Release's Files tab**, each Mirror is a line under the library's Holding, and says whether it has that Holding's files.

## Jobs

**Jobs**, under Manage in the sidebar, lists the work Agents do on files: **Active**, **Finished**, **Failed** and **All**. Press a row for its log. The field above the list finds the Jobs about a folder, a title or a Media library, and **Filters** narrows by **Media library**, **Agent**, **Started by** (a User, a schedule or Discurator itself), **Type** and **Follow-up**. The newest come first; the **Started** column's header turns that around, or the sort menu on a phone.

For an Administrator, Jobs has two more tabs, **Bulk jobs** and **Transfers**. Both have the same field, the same **Media library**, **Agent** and **Started by**, and the same order. **Agent** finds a Transfer by either of its two Agents.

Discurator starts some Jobs by itself, with no User or schedule behind them: when you edit a Release, it writes its Holdings' tags again, and when its cover changes, it writes the new one into their files. When one of those fails, an Administrator's status bar says so ("2 automatic Jobs failed"), with the latest one's name, library and time. **Open** lists them under **Failed**, with **Started by: Discurator** and **Follow-up: None yet**, so a failure drops off the list once it's retried, or once a later Job of its kind on that Holding succeeds. The status bar then stays quiet in that browser until another one fails ([Automatic Jobs that failed](../agent/libraries.md#automatic-jobs-that-failed)).

A Job's log says why it failed: "Permission denied" is a folder the Agent can't write ([Files the Agent can't write](#files-the-agent-cant-write)). Once that's put right, an Administrator presses **Retry** on its row, or **Retry from operation N** in its log, and it carries on where it stopped. A Job that verifies files checks them all, whatever it can't read, and its retry starts from the first it couldn't.

An Administrator can stop a Job that runs or waits, with **Stop Job** in its log or its row's **More actions**. It asks first: the Job stops after the operation it's in, and what it has done to the files stays done. A file on its way between two Agents stops part way instead, and what has arrived is kept: its Transfer carries on from there with another Job, and a Mirror does after ten minutes. To end a Transfer, stop the Transfer itself. A folder it has just emptied is still removed. A stopped Job says who stopped it: **Stopped by User**, or **Stopped** when the server did, such as when a Mirror pauses.

## A Media library's history

The **History** tab lists the Changes to its settings, each with who made it and when, and **Undo…**. What happened to its files is on **Jobs**, where each Job has its log, and on the Scan tab's **Changes**, for each Scan.

## Excluded paths, Left behind and Extra files

- **Excluded paths** are parts of a Media library's tree that Scans and verifies skip, such as a folder of audiobooks or podcasts. An Administrator sets them in the library's settings, one per line, relative to its folder: `Audiobooks`, or `*/Samples` (`*` matches within a folder name, `**` any number of folders).
- **Left behind** are files in a Holding's folder that aren't the Holding's when a Job moves the folder: ones a Scan ignored, ones added since, ones another program put there (`Thumbs.db`, `desktop.ini`). The dry run counts them, and by default they're left where they are, so the old folder stays until it's empty. **Bring them along instead…** plans it again so they move too, as the Holding's Extra files, and **Trash them instead…** moves them to the library's trash. A folder is removed only once it's empty, and the Job's results say what was left where.
- **Extra files** are a Holding's files that are neither its Tracks' audio nor its cover: logs, cue sheets, playlists, notes, scans of the booklet. They're moved with the Holding and never edited.

Files a Job replaces or removes go to the library's trash (`.discurator-trash` in its folder) first, which empties itself after a while, as the library's settings say. The days count from when the files went there, so the time a Job waited for its Agent isn't part of them.

## Transfers: copying and moving between Media libraries

**Copy to…** and **Move to…**, in the Holdings tab's bar (or **Copy to another Media library…** and **Move to another Media library…** on a Holding's sheet), put Holdings in another Media library:
- **A copy** makes a second Holding of each Release, named by the other library's patterns, and leaves the first as it is. On one Agent, files on one filesystem are hard-linked, so a copy takes no more room.
- **A move** keeps the one Holding, and moves its old files to the trash once the copies are checked.

Pick the library, press **Plan the copy** (or move), check the dry run, and start it. Every file arrives byte for byte, checked by hash.

Between two Agents, it's a **Transfer**: the files go through the server, a file at a time as space allows, and wait while either Agent is offline, carrying on where they stopped when it reconnects. **Jobs › Transfers** follows them, under **Active**, **Finished**, **Failed** and **All**, as Jobs and Bulk jobs do; one that waits says for what, such as **Waiting for Agent**. Stopping one asks first, and takes back what it has placed; a move can't be stopped once its Holding has switched to the new library.
