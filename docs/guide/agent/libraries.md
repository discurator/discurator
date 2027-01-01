# Media libraries

A Media library is a tree of audio files on an Agent, under one of its `allowed_library_roots` ([Configuring an Agent](configure.md)). An Administrator makes one in **Settings › Media libraries**, with its naming patterns and tag rules. A Scan finds the albums already there, and new Rips are filed into it. Scanning, confirming Found albums, and looking after Holdings from the web app are in [Media libraries: Scans, Found albums and Holdings](../using/libraries.md).

## Scheduled Scans and verifies

An Administrator can give each Media library two schedules, each at an hour (03:00 by default):
- a Scan schedule: daily, or weekly on a day;
- a Verify schedule: weekly on a day, or monthly on a day of the month.

The hour is the server's time. `compose.yaml` shares the host's `/etc/localtime` with the server's container, so that's the host's time zone; without it, the container's clock is UTC.

A run whose Agent is offline waits for it, and the times missed meanwhile make one run, not one each. Administrators are told about two things, in the status bar at the bottom of every page:
- a scheduled Scan's Found albums, which wait in Scan review;
- a scheduled verify that found files damaged or missing, or [files the disk can't read](#files-the-disk-cant-read).

## Files the disk can't read

A failing disk may not read a file at all. A verify goes on past such a file and checks all the others. At the end its Job fails, and says which files it couldn't read and why. What was known of those files stays as it was: they count as neither right nor damaged, and they aren't repaired or listed under Restore.

What to do:
1. **Check the disk and its connection first.** A loose cable, or a network share that's gone for a while, looks the same, and then nothing is lost. `Permission denied` isn't the disk: the Agent isn't allowed to read that file.
2. Once that's put right, verify the Holding again.
3. **If the file is lost,** move it by hand to a folder outside the Media library, and verify the Holding again. Keep it on the same disk, since it can't be copied to another, or delete it if it can't be moved. The file then counts as missing:
    - in a Mirror, it's copied again from the library by itself;
    - in the library itself, [restore it from a Mirror](#restoring-from-a-mirror), or rip the disc again if you have none.

If the disk is failing, replace it: more files will follow.

## Automatic Jobs that failed

Discurator starts some Jobs by itself: when a Release is edited, it writes its Holdings' tags again. When one of those fails, an Administrator's status bar says so ("2 automatic Jobs failed"), with the latest one's name, Media library and time, until it's opened. **Open** lists them on **Jobs**, under Failed, with the filters **Started by: Discurator** and **Follow-up: None yet**, so a failure drops off the list once it's retried, or once a later Job of its kind on that Holding succeeds. The notice comes back when another one fails. Each Job's log says why; a `Permission denied` is a folder the Agent can't write (below).

## Files the Agent can't write

The Agent checks at startup that it may write to each library root, but albums already in the tree can have other permissions: copied in by another user, say, or unpacked with a mode that leaves their folders read-only. Every Scan checks each file without changing anything, and Discurator keeps which Holdings have files the Agent can't write. The Media library's Holdings tab says how many Holdings have them, and filters to them, and a Holding's sheet names the folders ([Files the Agent can't write](../using/libraries.md#files-the-agent-cant-write)). So can the API and an AI agent (`list_library_holdings`).

What counts is the file's **folder**, not the file. Retagging writes a new copy beside the file and renames it over the old one, and renaming, moving and trashing change the folder too. So the Agent's user needs write permission on every album folder, disc folders included, while a read-only file in a writable folder is fine. Until that's put right, a retag, a rename or a removal of those files fails with `Permission denied`.

To put it right, give the folders the Media library's group and make them group-writable, as [Configuring an Agent](configure.md) sets up the root. For example, on the Agent's machine:

```bash
sudo chgrp -R media "/srv/music/Some Artist/Some Album"
sudo chmod -R g+w "/srv/music/Some Artist/Some Album"
sudo find "/srv/music/Some Artist/Some Album" -type d -exec chmod g+s {} +
```

The next Scan finds the files writable again.

## Renaming a whole Media library

Changing a Media library's naming patterns moves no files. Its Holdings show "paths out of date" instead, and a bulk rename moves them:
- **A dry run first** lists every folder's new name, and any files in them that aren't the Holdings'. Those are left where they are by default, or brought along, or trashed.
- **One Job per Holding:** stopping it part way leaves each Holding either renamed or not, and renaming what is still out of date carries on.

Media servers reading the library (Plex, Jellyfin, Navidrome and the like) see every renamed folder as one album removed and another added. Let them rescan afterwards, and expect what they keep by path, such as play counts, to need their own care.

## Deleting a Media library

**Settings › Media libraries**, the library, then **Delete…**. Discurator forgets the Media library and its Holdings, and no file is touched: albums, covers and the trash all stay in its folder. The dialog says how many Holdings go. Your Releases, Copies and Rips stay in the catalogue.

What you lose is what Discurator knew of the files:
- **Which album is which.** To have them back, make a Media library with the same folder and [scan it](../using/libraries.md#running-a-scan). Each album is a Found album again, to be matched and confirmed as the first time. The strong matches can be confirmed together.
- **Which Rip the files came from, and which Copy they are of.** The Rips themselves stay on their Copies.
- **What you chose to ignore.** Ignored Found albums are found again too.
- **The library's lists** of Scans, Bulk jobs and Transfers.

Its trash is left on the disk, and Discurator no longer empties it, in a new library of the same folder either. Press **Empty trash…** before deleting, or delete `.discurator-trash` in the folder yourself.

When you confirm the albums again, one that you have only as a Digital Copy is proposed as a new Digital Copy. Pick **Holding only** for it, or you have it twice.

Undoing the deletion in the [history](../using/history-and-account.md) brings back the Media library with its settings, but not its Holdings: scan it as above.

It can't be deleted while something in it isn't settled. The dialog lists what, with a button to where you settle it:
- a Mirror that follows it: delete the Mirror, or have it [take over](#when-the-media-library-is-lost);
- a Rip waiting to be finished or discarded, or one that couldn't be sent from the machine that ripped it;
- a disc being ripped into it, or a Scan, a Transfer, a Bulk job or a Job that hasn't ended.

A library that a Mirror has taken over from is forgotten on its own page instead, which first says what the new one lacks.

With the API, `GET /api/media-libraries/{id}/deletion` says how many Holdings it has and what is in the way, and `DELETE /api/media-libraries/{id}?forget_holdings=<that number>` deletes it. Without the number, a library with Holdings is refused.

## Mirrors: a second copy, on another disk or offsite

A Mirror is a Media library that follows another one: the server keeps its files the same as that library's, byte for byte and at the same paths, a moment after each change. It can be on:
- **another disk of the same machine:** make a folder there, and list it in the Agent's `allowed_library_roots` like any library's root. That protects against a failed disk, and not against losing the machine;
- **another machine, offsite:** [install an Agent](install.md) there, reaching the server at its usual URL, with a folder for the Mirror in `allowed_library_roots`. That protects against losing the first machine too. A Mirror on the same machine isn't offsite.

What to know about both:

- **It is a second copy, not a backup of everything.** It holds the library's Holdings with their covers and Extra files, not Found albums still in Scan review or other files in the folders. The database needs [its own backup](../backups.md).
- **Only the server changes it.** Rips, Scans, renames and removals are refused in a Mirror, naming the library to change instead. Copying out of it, verifying it and emptying its trash work as in any library. Its naming patterns, tag and cover settings are the followed library's.
- **What's removed or replaced waits in the Mirror's trash**, 30 days unless you set another time; a Mirror can't keep its trash for ever. A Holding removed from the library, and the files a new Rip replaced, go there. When only tags or a cover changed, the old version isn't kept.
- **Files it doesn't know are never overwritten.** If one is in the way, that file waits and everything else goes on. The Mirror's Holdings say what they wait for, and Discurator tries again by itself: after 5 minutes at first, and later every 6 hours. The same goes for files it can't write.
- **It checks itself, and repairs what it finds.** A new Mirror verifies all its files on the 1st of each month at 03:00, by the server's time, unless you set another schedule or none. A verify reads every file. One that is missing, damaged or changed is copied again from the library, and what was there goes to the Mirror's trash. Verifying a Holding by hand does the same. If the library changes a file whose copy turns out to be something else, the Mirror verifies that Holding at once. It replaces a damaged copy. One with the same music but other tags may be your own edit, so it stays until the next verify. You're told only of what couldn't be repaired.
    - The Mirror lists its latest repairs. **If they keep coming back, the disk is failing:** replace it.
    - If the library's own file is damaged too, nothing is copied. [Restore that file](#restoring-from-a-mirror), or rip the disc again; the Mirror never changes its library by itself.
    - A file the disk can't read at all isn't repaired by itself: the verify fails, and you're told. The Holding's other files are checked and repaired all the same. Here is [what to do about it](#files-the-disk-cant-read).
- **A large removal waits for you.** A disk that isn't mounted looks empty to a Scan, which then forgets the library's Holdings. So when more than 10 Holdings and more than 5% of a Mirror would go within a day, it pauses, and nothing is copied, moved or removed until an Administrator answers. If the disk was missing, mount it, scan the library and confirm its albums: the Mirror recognises them by their audio, copies nothing again, and carries on by itself. Otherwise say whether the Holdings stay in the Mirror or go to its trash. [Keeping them is the safe answer](../using/libraries.md#when-a-mirror-pauses).
- **It says when something is wrong:** when it's paused, when it has been behind for more than 7 days, and when files keep failing after three tries, with the reason for each. Each is a task in every Administrator's status bar until it's solved. After you have fixed the cause, such as a full disk, press **Retry** on the Mirror's page to have it try again at once.
- **It doesn't protect against the server.** Whoever controls the server can have the Mirror's Agent delete what it holds, its trash included. If that worries you, keep a copy that Discurator can't reach as well.
- **It needs room** for the whole library, and for its trash.
- **Keep the Mirror's Agent up to date.** One too old for Mirrors is sent nothing, and the Mirror says to upgrade it.

On another machine:
- **The files go through the server,** as Transfers do (below), but only those that are missing or changed. A renamed Holding moves there, and nothing is sent.
- **They leave room for others.** They take at most half of `DISCURATOR_TRANSFER_SPOOL_MIB`, and a Holding at a time, so Rips and other Transfers get through while a first copy runs. A whole library takes days on a slow connection.
- **New tags or a new cover are sent without the music.** For FLAC and MP3 files, only what changed around the audio goes over the line, and the Mirror's Agent checks that the result is the library's file to the byte. Other formats are sent whole.
- **You can limit its speed and its hours.** Set a highest speed, from 2 Mbit/s up, or hours it may copy in, such as 22 to 6 by the server's time. Outside them nothing is sent, and a file under way stops, to carry on from there at the next opening. Renames and removals go on all day. The Mirror says when copying starts again and about how long the rest takes. If that is weeks, and it is behind for more than 7 days, you're told, as always.
    - The speed holds for each of the two ways: from the library's Agent to the server, and from there to the Mirror's. Transfers you start yourself aren't limited.
    - Behind a reverse proxy, turn off its buffering of requests ([nginx's setting](../server/reverse-proxy.md)). Otherwise it takes in each 8 MB at full speed before it passes them on, so the line is busy in bursts.
- **Either Agent can be offline.** The Mirror falls behind, says what it waits for, and carries on when both are back, from the middle of a file if need be. A file already there is never taken away before its new version has arrived whole.
- **A damaged file isn't sent.** The library's Agent checks each file first, and one that isn't as Discurator knows it stays behind, after three tries, with everything else going on.

### Making one

1. Open the Media library to copy, and pick **Mirror it…** from its **⋯** menu. **New Media library** with **A Mirror of another** is the same form.
2. Give it a **Name**, and pick the **Agent** and the **Root** of the new folder. On the library's own machine, a notice says it isn't an offsite copy.
3. On another machine, **Limit its speed** and **Only copy at certain hours** if the line is shared.
4. Set how long its trash keeps what the library removes, and its verify schedule. The defaults are 30 days and monthly.
5. Press **Create Mirror**. An empty folder starts to fill at once, and the Mirror's page opens. A folder that has files gets a dry run first.

Its names, tags and covers are the library's, so the form doesn't ask for them. All the rest can be changed later in **Settings › Media libraries**. Deleting a Mirror there leaves its files where they are, and doesn't touch the library it mirrored. How it does is on its page, on the library's page and in each Release's Files tab ([Mirrors](../using/libraries.md#mirrors)).

### Starting with files that are there already

You needn't copy a big Media library over the line: copy it to the disk at home by any means, take the disk to the other machine, and make the Mirror in that folder. The same goes for a copy you've kept in another way until now. It starts with a **dry run**:

- **Discurator reads the whole folder first,** which takes as long as reading the disk does, and says how far it has got. An interrupted read carries on where it was. You can leave the page: the status bar says when it's ready, and the Mirror's page leads back to it.
- **Then it shows what would become of every file, and waits for you.** Files are recognised by their content, not their names:
    - the library's files stay, or are moved to where they belong;
    - what's missing is copied;
    - a file that differs, at a place the library needs, goes to the Mirror's trash, and the library's version takes its place. So does one with the same music but other tags;
    - files the library doesn't have are left as they are, and listed.

    Each list can be filtered by folder and file name.
- **Nothing changes until you press the button that says what it does,** such as **Make Mirror and copy 1,222 files**. If the folder or the library has changed by then, it's worked out again and you're asked again. **Discard dry run** leaves every file as it was, and makes no library.

**A Media library you have already** can become a Mirror too: open it in **Settings › Media libraries**, press **Make it a Mirror…**, and pick the library it copies.

- Its Holdings that the other library doesn't have go to its trash. The dry run lists them, and you tick that you want it before the button works.
- It can't be a Collection's default Media library, have Mirrors itself, or have a Job, Scan or Rip under way. The dialog says what is in the way.
- Its own naming patterns and tag settings are kept, but not used while it's a Mirror. Its Scan schedule and its Found albums waiting for review are lost once it is one. Discarding this dry run leaves the library as it was.

### With the API

- `POST /api/media-libraries` with `"follows": {"kind": "mirror", "source_media_library_id": …}` makes one;
- `GET /api/media-libraries/{id}` says how it stands: `follows.state`, `follows.behind`, `follows.problems` and `follows.repairs`;
- `GET /api/media-libraries/{id}/removals` lists what a paused one would remove, and `POST /api/media-libraries/{id}/resume` answers, with `{"removals": "keep"}` or `{"removals": "remove", "holdings": …}`, the number it said it would remove. Asked to remove what it keeps later on, a Mirror leaves what is being restored from it;
- `POST /api/media-libraries/{id}/try-again` has it try again now;
- `GET /api/media-libraries/{id}/follow-dry-run` says what would become of the files in its folder, with the lists under `/files` and `/holdings`. `POST …/follow-dry-run/confirm` with `{"revision": …}` from it starts the Mirror, and `DELETE …/follow-dry-run` cancels;
- `POST /api/media-libraries/{id}/follow-dry-run` with `{"kind": "mirror", "source_media_library_id": …}` does the same for a Media library you have already;
- `GET /api/media-libraries/{id}/restorable` and `POST /api/media-libraries/{id}/restores` restore from it (below);
- `GET /api/media-libraries/{id}/lacking`, `POST …/stop-following` and `POST …/forget` are for [the day the Media library is lost](#when-the-media-library-is-lost);
- `max_mbit_per_second` and `"copying_hours": {"from": 22, "to": 6}` go in `follows` when you make one, or later with `PUT /api/media-libraries/{id}`; `null` turns one off.

## Restoring from a Mirror

An Administrator can put files back in a Media library from its Mirror:
- **Holdings removed from the library**, while they are in the Mirror's trash, or if they were kept when the Mirror paused;
- **damaged or missing files** of Holdings the library still has, as the last verify or Scan found them. One that [the disk can't read](#files-the-disk-cant-read) is listed once you have moved it away and verified the Holding again.

**The trash's days are how long you have to notice.** After 30 days, or the time you set, a removed Holding is gone from the Mirror too. What can be restored says until when it is kept.

**Check the library's own disk first.** If it isn't mounted, or is failing, mount or replace it before you restore. An unmounted disk needs no restore at all: mount it, scan the library and confirm its albums. Files restored without it would land in the empty folder under it.

What happens:
- **A removed Holding comes back to its old folder,** or beside whatever is there now, with a number at the end (`[2]`). It keeps its link to its Release, Tracks and Rips. The Mirror moves its own files back out of its trash, so nothing is copied to it again.
- **A damaged file goes to the library's trash,** and the Mirror's good one takes its place.
- **Nothing unknown is overwritten.** A file that has changed since it was found damaged stays as it is, and so does a file nobody told Discurator of: that Holding fails, and says which file. Move the file away or verify the Holding again, then retry the Transfer.
- **A file with the same music but other tags** was probably edited with another program. It is only restored when you pick it by itself.
- **Every file is checked** as it is read and once it is in place. What the Mirror has damaged itself isn't restored.
- **If the Holding's Release was deleted,** undo that first, in the history. The refusal names the Change to undo.
- **It can be cut off.** With an Agent offline it waits, and carries on from there. Until it is done, what it needs stays in the Mirror's trash.
- **From another machine** it keeps to the Mirror's highest speed, but not to its hours.

How to do it is in [Restore from a Mirror](../using/libraries.md#restore-from-a-mirror). With the API:
1. `GET /api/media-libraries/{id}/restorable`, with the Mirror's id, lists what can be restored.
2. `POST /api/media-libraries/{id}/restores` with `{"items": [{"removed_holding_id": …}, {"holding_id": …}]}` plans it, and changes nothing. A damaged Holding takes `"files": [paths]` too, to restore only those. `GET /api/media-libraries/{id}/restorable/ids` answers the `items` for all of it.
3. `GET /api/bulk-jobs/{id}/items` shows what it would do, and why anything is left out.
4. `POST /api/bulk-jobs/{id}/execute` restores.

## When the Media library is lost

The disk with your Media library has failed, or its machine is gone. The Mirror then **takes over**: it becomes an ordinary library with the files it holds. Nothing is copied or renamed, so it takes a moment, and the lost machine isn't needed.

If the library is still there and only some of its Holdings were removed or damaged, [restore those](#restoring-from-a-mirror) instead.

**1. Get the server back, if it was lost too.** [Restore the database](../backups.md#restoring) before anything else, on any machine, at the server's usual URL. The Mirror's Agent then connects by itself. The Mirror has the music, but only the database knows which albums they are, which Copies you own and how each disc was ripped. It knows nothing of what changed after the dump was made: once the Mirror has taken over (step 3), scan it, and it finds albums that were copied since, and files that were renamed or retagged.

**2. See what the Mirror lacks.** Open the Mirror's page and pick **Take over…** from its **⋯** menu. Once the lost library's Agent has been offline for a week, a notice on the page offers it too. Nothing happens yet: the page first says whether anything is missing, and lists it by Holding:

| | What it means |
|---|---|
| **Never copied** | The Holding isn't on the Mirror at all |
| **Partly copied** | Some of its files aren't |
| **Older here** | The files are there, without the latest change: new tags or a cover, or a new Rip |
| **Rip still staged** | A Rip that waited in the library for you to look at it. No Mirror has those |

If the machine can be started once more, do that and let the Mirror catch up first. Holdings the Mirror has under a former name aren't missing, and those it kept after the library removed them stay.

Holdings that the library had removed before it was lost may be only in the Mirror's trash. The page says how many, and from which day Discurator deletes them, 30 days after they were removed unless you changed that. They don't come along, and they can't be restored after the Mirror has taken over:
- **If the library still works,** [restore](#restoring-from-a-mirror) those you want first.
- **If it's lost,** a restore would wait for its Agent, and the Mirror can't take over meanwhile. Look at the Mirror's **Restore** tab for which Holdings they are. Once it has taken over (step 3), move their folders by hand, on its machine, from `.discurator-trash` in the library's folder to where they were. Each removal has a folder in there, named by when it was planned, which can be before the files went there if the Agent was offline. Then scan the library, and confirm the albums it finds. Do it before the day the page gave.

**3. Have it take over.** If something is missing, tick that you go on without it. The button then says how many Holdings that is: **Take over without 19 Holdings**. If more is missing by the time you press it, nothing happens and you're asked again. Before that, look at what else changes:
- **Naming patterns, tags and covers.** The library takes the lost one's settings, since its files are named and tagged by them. **Keep its own** gives it back those it had before it was a Mirror.
- **Move … to it.** The lost library's other Mirrors follow the new library from then on. Those with nothing to catch up on copy nothing. One that has Holdings the new library lacks can't move, since it may have the only copy. Have that one take over instead, or copy those Holdings from it afterwards.
- **Make it the default Media library of …** The Collections that ripped into the lost library rip into the new one.

If the library's Agent is online, the page says that the library still works, and wants another tick. [Restore](#restoring-from-a-mirror) is usually what you want then. If its disk is what failed, go on.

The Holdings keep their Copies, their Rips and how those were verified. You can rip into the library, scan it and rename in it from then on. Restoring from its trash ends with it being a Mirror, so what is only there has to be moved out by hand (step 2). If a restore is under way, you're told to stop it first.

**4. Make a new Mirror** as soon as you can, with **Mirror it…** on the library's page. Until then there is one copy, unless another Mirror came along.

**5. Decide what becomes of the lost library.** It stays in the list, and its page says what took over from it, until you do one of these:
- **Its disk or machine came back:** press **Make it a Mirror…**. A [dry run](#starting-with-files-that-are-there-already) shows what would become of each of its files, and only the differences are copied. Holdings the new library doesn't have are listed there, and would go to the trash: copy those to the new library first if you want them.
- **It's gone for good:** press **Forget Lossless…**. That takes it out of Discurator with the Holdings it had. No file is touched. Holdings that the new library doesn't have are listed first and need a tick: Discurator no longer knows where their files were, though their Releases, Copies and Rips stay in the catalogue. A Mirror that still follows the lost library is in the way, so delete that Mirror first.

A script can do the same: `GET /api/media-libraries/{id}/lacking` is the list of step 2, `POST …/stop-following` takes over, and `POST …/forget` forgets. The [API reference](../api/reference.md) has their fields.

## Several Agents: Transfers

Two kinds of copy go between Agents as **Transfers**:
- a Holding copied or moved between Media libraries on two Agents;
- a Rip into a Media library on another Agent than the one ripping.

Each file goes from one Agent to the server and on to the other, over the same server URL the Agents connect to. The server keeps a file on the `data` volume, in `transfers/`, only until the receiving Agent has it. At most `DISCURATOR_TRANSFER_SPOOL_MIB` MiB (2048 by default) wait there at once, and a bigger file goes through on its own, so leave that much free on the volume.

A Transfer whose receiving Agent is offline waits, and carries on without starting files again when it reconnects. A Rip for another Agent's library waits in the ripping Agent's spool, `/var/lib/discurator-agent/spool`, until it has been delivered.
