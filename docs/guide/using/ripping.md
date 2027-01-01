# Ripping: Rip sessions, Verdicts and Rips

Discurator rips CDs itself, on any machine with an **Agent** and an optical drive. Each drive is a **Drive**. You put a disc in, Discurator recognises it, and you start the Rip from the web app. The Agent reads every Track twice, checks the result against two online databases of other people's rips, and gives it a **Verdict** that says how far it can be trusted. Then the files go into a Media library, named and tagged.

Setting up the Agents and Drives is for an Administrator: [Installing an Agent](../agent/install.md) and [Drives and ripping](../agent/drives.md), which also cover read offsets and checking a drive by hand. A Drive whose read offset is unknown can't rip.

## The Ripping page

**Ripping**, under Add in the sidebar, has a card for each Drive: its name or model, its Agent, its read offset, and its state. The line beside the title counts the Drives busy, and **Suspect Rips** lists the Copies whose Rip state is Suspect.

![The Ripping page with two Drives of the Agent Study PC: the Plextor, at offset +30, ripping Track 4 of 6 with its progress and a square for each Track, and the Pioneer, empty and asking for a disc](../images/ripping-page.png)

A card's states:
- **Empty**: no disc. "Tray open" when it's open. **Eject** or **Close tray** works the Drive's tray from the web app.
- **Ready**: a disc is in, with its Release and Copy, and **Start Rip**.
- **Waiting for you**: a disc is in, and Discurator wants an answer first (below).
- **Ripping**: which Release and Copy, which Media library it goes into, the Track and pass it's on, and the percentage, with each Track's state below. **Stop Rip** stops it, after asking: a Rip that's stopped has to start again from the first Track.
- **Accurate**, **Secure** or **Suspect**: the Rip is done, with its Verdict and why, and where its files went. **Open Release**, **Eject** and **Rip again** follow.
- **Offline**: the Agent isn't connected ("Study PC is offline"). Its Drives come back with it.

Each Drive rips one disc at a time. Several Drives, on one Agent or several, rip at once.

## A Rip session

A **Rip session** is the ripping of one disc in one Drive, from putting it in to the finished files.

### 1. Putting a disc in

Put the disc in the Drive and close the tray. As soon as the Agent has read its table of contents, the disc is matched by its **disc ID**, a fingerprint of the Track layout that MusicBrainz also knows. There are two cases:
- **A Disc that's known:** a Copy's Disc already has this disc ID, so the card shows the Release and Copy, ready to rip. When several Copies have that disc ID, pick one under **Which Copy is this?**
- **An unknown disc:** "Not in Discurator yet". Discurator asks MusicBrainz about it, and shows what MusicBrainz says.

### 2. An unknown disc

The card says what MusicBrainz knew: the release it found, or, when no release has this disc ID, the releases whose Track layout is close ("its table of contents is close to 4 releases"). When MusicBrainz knows nothing but the disc carries CD-TEXT (a title and performer on the disc itself), the card shows those, with a link to search for them on Add Copy. CD-TEXT only starts a search: it never fills a Release in by itself.

When MusicBrainz doesn't answer, often because it's busy, the card says so. Leave the disc in: Discurator asks again every minute while the page is open, or at once when you press **Retry**.

Press **New Release and Copy**, or **Pick the Copy** when a Release here may be it. A dialog opens:
1. **MusicBrainz releases**: pick the release this disc is. Compare its year, country, Label, Formats and number of Tracks with what you hold, as for adding a Copy ([Choosing the right Release](collection.md#choosing-the-right-release)). For a new Release, **Discogs releases** lists the ones with its barcode, to link it to Discogs too.
2. **The Copy in your hand**: the catalogue may have the Release already, linked to that MusicBrainz release, or one like it ("Already in Discurator. Is it one of these Copies?"). It's listed with the evidence and the two side by side, and its Copies. Pick your Copy, or **A new Copy of this Release**. **Find it in Discurator** searches the catalogue for one it didn't find. "None of these: a new Release and Copy" makes both.
3. For a new Copy, its **Collection**, **Location**, and the Conditions of this Disc and its **Sleeve**.
4. **Rip into Media library**: where the files go. It starts with the Collection's default Media library, or the library this Drive used last.
5. Press **Create and start Rip** (**Start Rip**, for a Copy you have). The Release is made from MusicBrainz, with its Media and Tracks, and its Artists matched by their MusicBrainz IDs. Its other fields can be pulled later ([Pulls](catalogue.md#pulls)). **Eject instead** gives up.

The disc ID is kept on the Release's Medium, so next time this disc, or another copy of the same pressing, is a Disc that's known.

### 3. Ripping it again

A disc whose Copy already has files in a Media library asks first: it says "Already held", in which library and from which Rip. Choose:
- **Don't rip**;
- **Replace old files**: the old files go to the library's trash, and their Rip stays in the history. It's applied only if the new Rip is Accurate or Secure: a Suspect one waits for you;
- **Keep alongside**: the new files become a second Holding of the Release.

Then pick the library, and press **Start Rip**.

### 4. The passes

The Agent reads each Track twice:
- the **test pass** reads it and works out its checksums;
- the **copy pass** reads it again, and keeps the audio.

When the two agree, the Drive read the same audio both times. When they don't, or a read reported errors the Drive couldn't recover from, the Track is in doubt. The card shows each Track's progress: ripped, ripping, to rip. A pass that reads clean audio unusually slowly asks the Drive for its speed again (below), and reads on.

### 5. Staging and filing

The ripped files are first **staged**: written to a hidden folder in the target Media library, not yet part of it. Then the Rip is checked against the databases and gets its Verdict:
- **Accurate** or **Secure**: the files are named and tagged by the library's rules and moved into place, as a **Holding** of the Release (or replacing the old one, if you chose that). The card says "It's in Music.", with why it got its Verdict.
- **Suspect**: the files stay staged, and the card says "… needs a look", with **Review** and **Discard**.

A Rip for a Media library on another Agent waits in the ripping Agent's spool until it has been sent there ([Several Agents: Transfers](../agent/libraries.md#several-agents-transfers)).

## Verdicts

A **Verdict** says how far a Rip can be trusted. It's one of three:
- **Accurate**: every Track matches **AccurateRip** or **CTDB** (the CUETools database). Those are databases of checksums from other people's rips of the same disc: a match means your audio is bit for bit what they got. A match "at an offset" means another pressing of the same audio, which counts too.
- **Secure**: no Track is contradicted. Each Track that doesn't match is in neither database (a rare disc, or a new one), and its test and copy passes agree with no unrecoverable errors. "Not in AccurateRip or CTDB; test and copy passes agree, no errors."
- **Suspect**: anything else. A Track whose passes differed or had errors, a Track the databases know with other checksums, or a lookup that failed for a Track nothing else confirms. A Track whose passes weren't clean is Suspect even with a match, when only 1 or 2 rips in one database match it and the other database has it with other checksums.

Each Track has a Verdict of its own by the same rule, and the Rip's is its worst Track's.

A Secure Rip is almost always a perfect one: it just can't be proven against other people's. Rips of the same disc by others can turn it Accurate later, on a Rip again.

### What to do about a Suspect Track

Press **Review** on the card. It lists each Track with its AccurateRip and CTDB results, whether its passes agreed, and its result, and says which Tracks are the trouble ("Track 2: test and copy didn't agree, or had errors", or "Track 11: only 1 rip in CTDB matches, AccurateRip has other checksums, and test and copy didn't agree, or had errors"). Then choose (the choices depend on how you started it):
- **Rip again**, while the disc is still in: clean the disc first (wipe it from the centre outwards with a soft cloth), or try another Drive. The old Holding, if there is one, stays as it is until a Rip comes out Accurate or Secure.
- **Keep these files**, for a first Rip: file them as the Release's Holding as they are, marked Suspect.
- **Keep alongside**, if you chose Replace or Keep alongside: keep these files as a Holding of their own, next to the old one, marked Suspect.
- **Replace anyway**, if you chose Replace: put these files in place of the old ones, which go to the Media library's trash. Not recommended.
- **Discard this Rip**: delete the staged files. The Rip stays in the history with its log.
- **Decide later**: leave it waiting; the card keeps it.

**Full log** shows everything the Agent recorded. A Track that's Suspect on every attempt, in every Drive, is often damage on the disc itself: a Suspect Rip may still sound fine, but it's not proven to be the audio on the disc.

## Rip states, Read rates and the Usual rate

A Disc's **Rip state** is its best Rip's Verdict, or **not ripped**. A Copy's is its worst CD Disc's, so a Copy is Accurate only when every CD Disc is, and not ripped while any has no Rip. (Only CDs can be ripped; a vinyl record or a DVD has no Rip state, and a Digital Copy neither.) The Copies list shows it in its Rip column and filters by it, and the Releases list shows the best among a Release's Copies. Whether a Release has files is a separate question: its Holdings.

A Drive's **Read rate** is how fast it read clean audio in a Rip, in times 1×, and where on the disc: drives read faster towards the outside. From its recent Rips, each Drive learns its **Usual rate** for each part of the disc, once enough Rips have read there. A pass reading clean audio well under the Usual rate is a **Slow pass**: the Agent asks the Drive for its speed again, since some drives slow down after a hard patch and never speed up by themselves. Without a Usual rate yet, a fixed lower limit judges instead.

Slow reading doesn't make a Rip wrong: a slow Rip is still a correct one, and its Verdict says so. It only takes longer. A Drive that's often slow on discs that read fine elsewhere may be dirty or failing.

An Administrator sets each Drive's read speed and what counts as slow (the cog on the Drive's card, or **Settings › Agents and Drives**, the Agent, the Drive's **Settings**), and sees its Read rates there.

## Imported Rips

Not every Rip comes from a Drive here. An **Imported Rip** is made when a Scan of a Media library finds an album ripped elsewhere, and it's confirmed with a physical Copy ([Found albums](libraries.md#found-albums)). Its Verdict is Discurator's own, worked out from the files' decoded audio against AccurateRip and CTDB. What the log claims is shown beside it, and decides nothing. Its Passes column says what the log has: Agree, Copy only (the ripper made no test pass), Test and copy differ, Errors in log, File differs from log, or Not in log. Files found without a log at all say "Imported without a log, checked from the audio alone", and their Passes say No log: only AccurateRip or CTDB can confirm them, so one neither database has is Suspect.

It counts for a Disc's Rip state like any other Rip.


## Where to see the Rips

- **A Release's Files tab** lists its Rips by Copy and Disc: each one's Verdict, date, Drive and offset, and why it got its Verdict. **Log** opens each Track's checksums, AccurateRip and CTDB results and passes; open a Track's row for what they mean. **Show full log** has the whole log. Its Holdings are beside them, each saying which Rip its files came from.
- **A Copy's panel** shows each Disc's Rip state ("Secure Rip", "not ripped").
- **The Copies list** has the Rip column and the Rip state filter; **Suspect Rips** on the Ripping page is that filter.
