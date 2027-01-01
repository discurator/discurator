# Linking to MusicBrainz and Discogs

Discurator keeps its own record of every Release and Artist, and links each one to at most one entry in each of two public catalogues: **MusicBrainz** (musicbrainz.org) and **Discogs** (discogs.com). This chapter is about making those links: by hand, or with a **Link search** that finds them for you and waits for you to confirm each one.

## Why links matter

A link is what lets a Release use a source. A Release linked to MusicBrainz or Discogs can:
- **pull** its fields from the source: titles and their Variants, the tracklist, Labels, Genres, dates, and the rest (see [Pulls](catalogue.md#pulls));
- **import images** from it: MusicBrainz's Cover Art Archive, or the Discogs release's images;
- be found when a disc is put in a Drive, since MusicBrainz knows CDs by their disc IDs;
- be offered as the match when you add a Copy of it, or when a Scan finds its files;
- be added to a Discogs collection, for a Collection linked to a Discogs account.

An Artist linked to MusicBrainz is offered its aliases there as Variants, and its type, area and dates to pull.

Linked to both, a Release has the best of each: MusicBrainz is strong on tracklists, disc IDs and names in other scripts, and Discogs on pressings, catalogue numbers and collections. The Releases and Artists lists show it in their **Sources** column: MB and DG lit for each source a Release or Artist is linked to.

**Snapshots.** Linking keeps what the source says as a **Snapshot**: the source's document, as it was when fetched. Pulls copy from Snapshots, never from the source directly, so you see exactly what you'll get. **Fetch again**, on the Sources tab, keeps a new Snapshot of what the source says now. Linking itself never changes the Release's fields: nothing is pulled until you ask.

## Linking by hand

When you know the entry:
1. Open the Release or Artist, and its **Sources** tab.
2. Press **Edit** on **Links**.
3. Paste the MusicBrainz release's ID, or its link from musicbrainz.org (`https://musicbrainz.org/release/…`). For Discogs, its number or its link from discogs.com (`https://www.discogs.com/release/…`).
4. Press **Save**.

The Release is now linked, and **Fetch again** under the source keeps its first Snapshot. Pull from it when you want its fields.

Each entry can be linked to only one Release (or Artist). If another one has it, Save says so: "another Release has the MusicBrainz release ID …". For an Artist, the message links to the other one. Two Releases or Artists wanting the same entry are most likely duplicates: for Artists, merge them ([Merging two Artists](catalogue.md#merging-two-artists)); for Releases, move the Copies to one and delete the other.

## Link searches

Linking a whole catalogue by hand is slow. A **Link search** does the looking for you: for every Release and Artist linked to one of MusicBrainz and Discogs but not the other, it looks for its entry in the other. What it finds waits on the **Suggested links** page for someone to confirm. It links nothing by itself.

It needs one source to go on: a Release linked to neither has nothing to search from, so it's skipped. Releases added from a source, or by a disc in a Drive, are linked to it from the start. One Link search runs at a time, for everyone.

### Starting one

1. Choose what to search:
   - everything: the **Find missing links…** button at the top of the Suggested links page;
   - some Releases or Artists: on the Releases or Artists list, tick their rows (or tick the header's box, then **Select all N that match** for everything the list's filters show), and press **Find missing links…** in the bar above the list.
2. The dialog says how many it would search, and why the rest are skipped (linked to neither source, or to both already). Under **Look in**, pick **Whichever is missing**, **MusicBrainz only** or **Discogs only**.
3. Two choices for the ones searched before:
   - **Search again** those that already have a Suggested link waiting. Off, theirs stay as they are.
   - **Include the dismissed** ones. Off, they stay dismissed and aren't searched.
4. The dialog estimates how long it takes: a few requests per Release, at about one a second, since MusicBrainz and Discogs limit how fast they may be asked. Thousands of Releases take hours.
5. Press **Search N Releases** (or Artists, or Releases and Artists, for everything).

![The Find missing links dialog: Look in Whichever is missing, MusicBrainz only or Discogs only, how many Releases and Artists it would search and why the rest are skipped, the two choices for those searched before, and how long it takes](../images/find-missing-links.png)

It runs on the server, so you can close the page. Lookups you make meanwhile, such as Add Copy and Pull, go ahead of it. Its progress shows in the status bar, and on the Suggested links page in a card with **Stop Link search**. A search that was stopped, or interrupted by a restart, has **Carry on**, which goes on from where it stopped.

Discogs is searched with your own Discogs account: your Discogs connection (**Settings › Discogs**), or one of your Collections linked to Discogs. Without either, **Discogs only** can't be picked, and a search that would look in Discogs is refused ("looking in Discogs needs a Discogs account"): pick **MusicBrainz only**.

### How it finds and grades candidates

For a Release, a Link search works from the Release's own values (title, Artist credit, barcode, Labels and catalogue numbers, disc IDs, tracklist) and what its linked source says. It searches the other source by barcode, then by catalogue number, then by artist and title, and fetches the best few results whole. Each result it keeps is a **candidate**, graded:
- **Strong**: the two sources point at each other (MusicBrainz's page for the release links the Discogs release, either way round), or, looking in MusicBrainz, one of the Release's disc IDs belongs to exactly one release.
- **Good**: found by its barcode, or by its catalogue number with the Label agreeing, and with as many Media and Tracks as the Release, their lengths within 5 seconds.
- **Weak**: only the artist and title agree, or a barcode or catalogue number agrees but the tracklist doesn't, or a disc ID several releases share.

A result whose names and codes don't agree at all is dropped. Once something Strong is found, it stops searching. Each Suggested link keeps at most five candidates.

For an Artist, it looks first at the Releases credited to the Artist that are linked to both sources: where each source's credit names an artist at the same place, that's its entry. When every such Release agrees, the candidate is Strong, and the card lists the Releases as its evidence; when they disagree, each is Weak. This takes no requests. Otherwise the two sources pointing at each other is Strong, and a search by name finds Weak ones.

A Strong candidate follows the link the Release already has. If that link is wrong, the Strong candidate is wrong too: a Release linked to the wrong Discogs release gets that release's MusicBrainz entry, whatever its title. Read what a candidate is before linking it.

## The Suggested links page

**Suggested links**, under Manage in the sidebar, shows how many wait for review. The Releases and Artists lists' summary lines link to it too, and their Sources column says "Suggested" beside a source one waits for.

The page shows **To review** or **Dismissed**, each with its count. At the top, a line says when the last Link search ran and who started it. Each row is one Release or Artist and the source looked in:
- the Release (title, Artist credit, year, Main label) or Artist;
- **Looking in**: "DG" beside a dashed "MB" means it's linked to Discogs, and this is what was found on MusicBrainz;
- its **Strength**, the best candidate's grade, and the **best candidate** with why ("The barcode agrees, and so do the Media, Tracks and lengths");
- how many candidates there are;
- one action: **Link** when a candidate is preselected, **Choose…** when you need to pick, **Merge into…** for an Artist whose candidate another Artist has, or **Search again** when the source didn't answer.

A candidate is **preselected** when it's the only Strong one, or, with none Strong, the only Good one, and no other Release or Artist is linked to it. **Filter titles, Artists…** searches the Release's title and Artists or the Artist's name, and the candidates' titles, and **Filters** narrows by Kind (Releases or Artists), Looking in, Best candidate (Strong, Good, Weak, Linked to another Release or Artist, The source didn't answer) and whether one is preselected.

The newest found come first. Press a column's header to sort by it, by the strongest first, say; on phones, sorting has a menu of its own. **Columns** hides the columns you don't need.

### Reviewing one

Press a row to open it beside the list. It shows:
1. **The candidates**, each with its grade and why, as a list to pick from. One that another Release or Artist is linked to is faded and can't be picked: it's most likely a duplicate of this one. For an Artist, **Merge into** offers to merge them instead.
2. **Beside this Release**: the picked candidate's title, Artist credit, Label, catalogue number, barcode, country, date, Formats, Media and Tracks next to the Release's own, with the differences in yellow, and how many Track lengths are within 5 seconds and which Tracks' aren't. For an Artist, its aliases, area, dates, and how many releases it has on the source and how many of those are linked here.
3. **None of these?** Search the source yourself, by barcode or by artist and title, or paste an ID or link to fetch one entry. What you find is graded the same way and joins the candidates.
4. At the bottom, **Link to this … release** links the picked candidate, and **Dismiss: no match on …** dismisses the Suggested link.

Either one moves on to the next row, so you can work down the list.

### Linking and dismissing

- **Link** (in a row, or in the panel) sets the link and keeps the candidate's document as the Release's Snapshot. A message says so: "Nothing was pulled: its fields are as they were." **Open Sources** goes to the Release's Sources tab to pull from it, and **Undo** takes the link back.
- **Dismiss** says the source has no match for it. Dismissing is for the whole Suggested link, not one candidate. Later Link searches skip it unless "Include the dismissed" is ticked. **Dismissed** lists each with who dismissed it and when, and **Bring back** puts it back in To review with the candidates it had.
- **Many at once.** When some match strongly, a banner says how many, with **Link N strong matches…**. It asks first, then links every preselected Strong one (within the Kind and Looking in filters), skipping any linked by hand meanwhile. They're one Change set in the history, so one Undo takes them all back. The rows can also be ticked, and a bar (above them on a desktop, at the bottom on a phone) links the preselected ones among them, or dismisses them.

### After linking

Linking pulls nothing: the Release's fields stay as they were. To take the source's values, open the Release's Sources tab and press **Pull…** ([Pulls](catalogue.md#pulls)), or fill the empty fields of many at once with a Fill-in pull. Linking a Release to its second source can also find its credited Artists' entries, from the two Snapshots, as Suggested links of their own.

Every link is a Change in the history. Undoing it (from the message's Undo, the Release's History tab, or Recent Changes) removes the link and puts the Suggested link back as it was, with its candidates.

## Fixing a wrong link

A link to the wrong entry shows as a Release whose Pulls offer values from another edition, or another album altogether. To fix it:
1. Open the Release's **Sources** tab and press **Edit** on **Links**.
2. Replace the ID with the right one, or clear it to unlink. Save.
3. If the right entry is unknown, leave it cleared and run **Find missing links…** for it: the Link search works from the other source and the Release's own values.
4. Under the source, **Fetch again** keeps a Snapshot of the new entry. Then **Pull…** to take its fields, if the wrong link's were pulled.

The old entry's Snapshots stay with the Release, and can be deleted from the Sources tab (a Snapshot a field was last pulled from can't be, until that field is pulled from another one). If the fields came from the wrong entry, the Release's History tab shows which Pull brought them, and **Undo…** puts the old values back.
