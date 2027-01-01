# The catalogue: Releases and Artists

The catalogue is what Discurator knows about the music, apart from who owns it. Its two main things are:
- a **Release**: one published edition of an album, such as the 1987 US CD of Miles Davis's *Kind of Blue* on Columbia, catalogue number CK 40579. A later remaster on another Label is another Release. Nobody owns a Release; what somebody owns is a **Copy** of it, in one of their **Collections**.
- an **Artist**: a performer or group that Releases and Tracks are credited to.

Every User sees the whole catalogue, and anyone can edit it. Each Release's Copies are counted only in the Collections you may see.

## Finding things

The sidebar's **Browse** group starts with the three lists: **Copies** (what is owned), **Releases** and **Artists**. Above them, the sidebar's Collection picker sets the scope: **All Collections**, or one Collection. In one Collection, the lists show only what has a Copy in it, and their counts are that Collection's.

### The Releases list

**Releases** lists every Release in the scope, 50 to a page by default. The line beside the title counts the Releases and their Copies, with links: how many aren't linked to MusicBrainz and how many have no ripped Copy, which filter the list, and how many Suggested links wait for review, which opens Suggested links. A count of 0 is left out.

![The Releases list: a filter box, Filters, Columns, and the List and Covers buttons, above a table of Releases with their covers, year, country, Labels, Genres, Media, Copies, Rip state and Sources](../images/releases-list.png)

- **The filter box** ("Filter titles, Artists, Labels, catalogue numbers…") finds Releases by any of:
  - their title, in any form, including the Variants: 夜の光 and *Yoru no Hikari* find the same Release;
  - a Medium's or a Track's title, so a search for *So What* finds *Kind of Blue*;
  - the Artists credited on them, by any form of their names;
  - their title and Artist together, in any order: *kind of blue miles davis*. Put a space between the two, in Japanese too: 初恋 宇多田ヒカル;
  - a catalogue number or barcode, without the spaces and dashes: `toct01377` finds `TOCT-01377`;
  - a Label's name or a Genre: *columbia* finds everything on Columbia. A slip of the keys is forgiven in a title or a name, but not here.

  Case and accents don't count: `angstrom` finds *Ångström*. The best matches come first, and those found only by a Label or a Genre after every title, Artist and number that has what you typed. When it found a Release by one of its Media or Tracks rather than by its own title, the row says which under the title, with a magnifier: "Disc 1 · 3. So What". The covers say it under each cover.
- **Filters** narrows the list by Collection, Rip state (with a Copy ripped, or without), Holdings (whether its files are in a Media library), MusicBrainz and Discogs (linked or not), Format (CD, Vinyl, …: the Release has a Medium of it), Type, Packaging, Release status, Comes with, Genre and Year (Releases without a date are left out of a Year range). Several filters show how many Releases each choice has. The filters you pick show as chips above the list; a chip's × removes one, and **Reset** removes them all.
- **Sorting.** A column header with arrows sorts: press it and pick the order, such as "Year, newest first". Every column with one value sorts: all but Labels, Genres, Media and Sources. Releases without a value come last, whichever way you sort. On a phone, and with the covers, the sort is a menu above the list.
- **Columns** picks the columns to show. Besides the title and the Artist credit there are Year, Country, Labels (the Main label and its catalogue number, over "+N more" for the others), Genres, Packaging, Release status, Original date, Media, Copies, Rip (the best Verdict among its Copies' Rips) and Sources (MB and DG, lit where the Release is linked).
- **The two buttons at the right** switch between the table and a grid of covers.
- **Releases per page**, at the bottom, picks 25, 50, 100 or 200 for this list. [Preferences](history-and-account.md#preferences) has the number for every list you haven't picked one for.

The list remembers your filters, sort, columns, page size and view for your User, on any device. A link to the list (copied from the address bar) shows exactly what it says, so you can send someone a filtered list.

Press a title or a cover to open the Release.

**To delete several,** tick them in the table, on as many pages as you like, and press **Delete N Releases** above it (at the bottom on a phone). Before you confirm, it says which of them can't be deleted and why: a Release that has Copies, or files in a Media library, always stays as it is. **Undo** in [Recent Changes](history-and-account.md#the-history) brings all the others back at once, but not their images and Snapshots. Only what you tick is deleted, up to 1,000 at a time, never everything that matches a filter.

### The Artists list

**Artists** lists every Artist by name, with how many Releases credit them, how many Releases they appear on only on a Track, their Copies, the share of those that are ripped (an Accurate or Secure Rip), and their Sources. The filter box searches every form of their names. Its filters are MusicBrainz and Discogs (linked or not) and **Credits**: whether to include Artists credited only on Tracks, or to list only the Artists nothing credits. Every column but Sources sorts.

Tick Artists and press **Delete N Artists** to delete them together, as in the Releases list. An Artist that a Release or a Track credits stays.

The line beside the title links to **Suggested merges** (below).

**New Artist**, at the top right (**+** on a phone), adds an Artist by hand: give its **Name**, with Variants if it has any, and its **Sort name** if that isn't the same, and press **Add Artist**. Its page opens, where you can fill in its details and link it to MusicBrainz or Discogs. The list doesn't show it until a Release credits it; until then it's under the **Credits** filter's "Only Artists nothing credits", which its page links to. You seldom need this first: an Artist is also added on the spot when you credit one by a name that isn't here yet.

### Search everything

The header's search button (the magnifier, or ⌘K, or Ctrl+K) opens **Search everything**, which finds Artists and Releases as you type, as the lists' filter boxes do: by any form of their names and titles, a Track's title, a catalogue number or a barcode, and Releases by a Label or a Genre too. It shows the best five of each; **All N Releases matching …** (or Artists) opens the list searched the same way. It also goes to a page by its name: type "loc" and press Enter for Locations. Pick a result with the arrow keys and Enter, or click it.

## Adding a Release

A Release is made from a source, a disc or files, or entered by hand:
- **From MusicBrainz or Discogs, with a Copy.** The usual way. **Add Copy** looks up a barcode or searches by title and artist, in Discurator and in both sources at once, and makes the Release from the release you pick, along with your Copy of it. Pick one of each source to link both. Discogs is searched only for a Collection linked to a Discogs account. The Release's fields come from the source, and its Artists are found by their links or made. [Your collection](collection.md#adding-copies) goes through it step by step.
- **From a disc.** A disc the **Ripping** page doesn't know is looked up on MusicBrainz, and its card offers to make the Release and the Copy.
- **From files.** A Scan of a Media library can make a Release from a Found album's tags, when nothing in the catalogue or the sources matches it.
- **By hand.** For one neither source has, such as a private pressing, a promo or a local band's CD, press **Enter it yourself** on **Add Copy**, under the barcode or the search field. Give its **Title** and its **Artist credit**, picking each Artist or adding one by the name you type. What you searched for is filled in as the title, and a barcode that found nothing as the Release's barcode. Press **Add Release**, and its page opens. With **Add a Copy of it next** ticked, as it is to begin with, **Add Copy** opens there too. Then fill in the rest, as on any Release (below): its Details, Images and Notes, and its Tracklist, where each Medium you add gives your Copy a Disc. You can [link it to MusicBrainz or Discogs](links.md#linking-by-hand) later.

When you enter a Release or an Artist by hand and one here already has the same title or name, in any of its forms, a notice lists it with a link, so you don't add it twice. If yours is another one, add it anyway.

A Release made from a source keeps what the source said as a Snapshot, so you can compare and pull from it later (Pulls, below).

## A Release's page

The top of a Release's page has its cover, title and Artist credit, its date, Main label and catalogue number, country, barcode and first Genre, then how many Copies it has, their best Verdict, its Holdings, and which sources it's linked to, each a link to its page there. On a phone it shows only the year and Main label. Its buttons:
- **Pull…** opens the Pull page (below).
- **Add Copy** adds a Copy of this Release to a Collection, without looking anything up.
- **Delete** deletes it (in the **⋯** menu on a phone). A Release that still has Copies can't be deleted: delete them first. Its Media, Tracks, images and Snapshots go with it.

Under it are four tabs: **Overview**, **Files** (its Holdings in Media libraries, and its Copies' Rips), **Sources** (its links and Snapshots) and **History** (every change to it, which you can undo: [The history](history-and-account.md#the-history)).

![A Release's page: its cover, the title 星や雲 and its Artist credit, Pull…, Add Copy and Delete, the Details card with the title's ja-Latn Variant Hosi ya Kumo, and the Copies, Artist credit and Images cards](../images/release-page.png)

### Editing

The Overview is made of cards: Details, Tracklist, Copies, Artist credit, Images and Notes. Details, Tracklist, Artist credit and Notes each have their own **Edit**, and one card is edited at a time: opening another while the first has changes asks whether to discard them, and so does going to another tab or page. **Save** saves that card alone. On a phone, a card you edit fills the screen.

If somebody else saved the Release while you were editing, your save is refused rather than undoing theirs, and the card says so with **Reload**. Reload fetches their version and keeps your draft. Where they changed a field you changed too, it shows theirs under yours, with **Keep mine** and **Take theirs**, and Save waits until you've picked for each one.

### Details

- **Title**: the Original, as printed on the Release, and any Variants (below).
- **Date**: the edition's own date, as `YYYY`, `YYYY-MM` or `YYYY-MM-DD`. **Original date**: when the album was first released, in any edition, such as 1959 for *Kind of Blue*.
- **Country** where the edition was released.
- **Type**: Album, Single, EP, Compilation, Live, Soundtrack or Other. **Release status**: Official, Promotion, Bootleg, Pseudo-release, Withdrawn or Cancelled.
- **Labels**: a list of Labels, each with a catalogue number. Either half may be empty. The first is the **Main label**: it's the one shown where only one fits, as in a Media library's folder names. **Add Label** adds a row, and the arrows move one up or down.
- **Barcode.**
- **Formats**: the Formats of its Media, such as "2 × CD + DVD". Set each Medium's in the Tracklist.
- **Genres**: a list, the main one first. Type a Genre and press Enter or a comma to add it.
- **Packaging**: how the edition was published to hold its discs: jewel case, digipak, cardboard sleeve, box, and so on, or None. **Comes with**: an obi or a slipcase it was published with. Whether your Copy still has them is the Copy's.

When a linked Release has no Original date, Release status or Packaging, the card says the sources may have them, and that you can pull them in.

### Tracklist and Artist credit

The **Tracklist** lists each **Medium** (one disc, record or tape of the Release as published) with its Format, its Tracks and their lengths, and for a CD, its disc IDs. A Track credited to someone other than the Release shows its own Artist credit. Its editor adds, removes and reorders Media and Tracks, and sets each Medium's Format and title. A Track's arrow opens its Variants and its own Artist credit; on a phone, press a Track to edit it.

**Edit Variants** edits the Variants of every Track's title at once, as a grid with a column per language and script. Add a column with **Add a tag**, type each Track's form, and leave a cell blank for none. Removing a column removes its Variants from every Track.

The **Artist credit** is the list of Artists the Release is credited to, in order, with what joins them, such as " & " or " feat. ". Each Artist is picked from the catalogue, or made on the spot by typing a new name. **Credited as** keeps the name as printed on this Release where it differs from the Artist's own. "Reads as" shows how the whole credit reads. An Artist's name in the header or a Track links to their page.

### Originals and Variants

Every title and name has an **Original**: its form as printed, in its own script. It can also have any number of **Variants**: other forms, each tagged with its language and script, such as `ja-Latn` for a romanised Japanese title, or `en` for an English translation. 夜の光 is an Original, and *Yoru no Hikari* its `ja-Latn` Variant.

**Add Variant**, under a title or name, adds one: pick its tag and type it. The line beside it says which form you see, "You see: …", or "You'll see: …" while your draft would change it.

Which form you see is yours to choose, in **Settings › Names and Variants**:
1. Press **Add a language or script** and pick one, such as `ja-Latn` (Japanese, romanised), `*-Latn` (any romanisation), `en` or `*` (any Variant).
2. Add more if you like. The first form a name has wins, so put the one you prefer first, with the arrows beside each.
3. Press **Save**. The **You'll see** card shows a Release as it will look; pick another Release there to try it on.

![Settings › Names and Variants with ja-Latn (Japanese, romanised) first, then the Original, and the You'll see card showing 星や雲 as Hosi ya Kumo, with the Original under it](../images/names-and-variants.png)

Each title and name then shows the first form it has from your list, and the Original when it has none of them. Wherever a Variant is shown, the Original is beneath it or on hover. The lists sort by the forms you see. Searching always matches every form, whatever you picked. Each User picks their own.

### Images

The **Images** card shows the Release's images, grouped: **Release Packaging** (the case or box, and what is loose in it), then each Medium's own sleeve and disc. The **Front** is the cover the lists show, and the one embedded in a Media library's files.

Press an image to see it large, with the arrows to go through them all and **Open the original** for the file itself.

- **Add images**, the empty square at the end of each group, uploads into that group. You can drop files on it too. A box set's Media without images are folded under "N Media without images".
- **Import › MusicBrainz** imports from MusicBrainz's Cover Art Archive, and **Import › Discogs** from the linked Discogs release. Each lists the source's images; pick some, or **Import all**. Ones already added are ticked and greyed. A source the Release isn't linked to says to link it on the Sources tab first.
- **Import › Apple Music** looks in the Apple Music store for albums with the Release's barcode, then by its artist and title, with each one's year and number of tracks. Those with the same barcode come first, under **Same barcode**. Pick your edition's artwork; there's no **Import all** here. The first picked becomes the Front when the Release has none. **Apple Music store** searches another country's store. The server looks in the store of the Release's country, else the one that whoever runs it has set ([Optional features](../server/optional.md)).
- An image's **⋯** says where it was imported from, and has **Kind and comment…** (Front, Back, Spine, Inlay, Booklet, Obi, Sleeve front, Sleeve back, CD or Other, and what it shows), **Make it the Front**, **Move earlier**, **Move later**, **Move to** another group, and **Delete…**.

Images save as soon as you change them; there's no Save.

### Copies and Notes

**Copies** lists the Release's Copies in the Collections you may see, each with its Collection, Location, Condition and Rip state. Press one to open it. **Notes** are the Release's own, free text, never pulled from a source.

## Pulls

A Release linked to MusicBrainz or Discogs keeps **Snapshots**: what the source said about it, each kept as it was fetched. Its own fields are its own once filled: nothing changes them by itself when the source changes. A **Pull** copies fields from a Snapshot into the Release, when you ask, and only the fields you pick.

The **Sources** tab lists each source's Snapshots, with **Fetch again** (fetch what the source says now, as a new Snapshot) and **Pull…**. A Snapshot's **Delete…** deletes it, unless a field was last pulled from it. **Links** sets which MusicBrainz release and Discogs release it's linked to.

### Pulling into one Release

1. Press **Pull…** on the Release (or on the Sources tab). The Pull page opens. If a source has no Snapshot yet, it's fetched first.
2. The page lists each field as it will be after the Pull, and under it what each source says. Fields where nothing differs are hidden behind "Show the N fields that are the same". "Changed upstream" means the source's value changed since it was last pulled from there.
3. For each field you want, switch **Keep** to **MusicBrainz** or **Discogs**. A source whose value is the same, or that has none, isn't offered, and the field says so. For a list (Labels, Genres, ISRCs) there's also **Combine**: the Release's entries, then MusicBrainz's, then Discogs', each once. The page shows the combined list, and where each entry came from.
4. **What changes**, beside the fields, lists each field's old value struck through and its new one. Each source has a card there too: its Snapshot can be changed to an older one, **Take all N that differ** picks that source for every field it can, and **Fetch again** fetches it anew.
5. Press **Pull** (on a phone, at the bottom of the screen once you've picked something). You're back on the Release, with a message saying what came from where, and **Undo**.

A Pull is one Change in the Release's History, undone as one. If the Release was saved by someone else while you were picking, the Pull is refused and offers **Reload and compare**, which keeps the picks that still apply.

A source that doesn't answer (busy, unreachable, or the release is gone) says "<Source> didn't answer" with the reason and **Try <Source> again**, and the page goes on with the other one. Discogs is asked with your own Discogs connection, or the token of a Collection linked to Discogs.

### Fill-in pulls over many

A **Fill-in pull** fills the empty fields of many Releases or Artists at once, from their Snapshots. It only fills: an empty field gets the source's value, a list is combined with what's there, and a value that's there is left alone.

1. On the Releases (or Artists) list, tick the rows to fill, or tick the header's box and then **Select all N that match** for everything the list's filters show. A bar above the list says how many are picked.
2. Press **Fill-in pull…** in that bar.
3. The dialog lists the fields it can fill, each with how many would be filled and why the others wouldn't ("19 have one: left alone"). Tick the fields you want, and for each pick its source (MusicBrainz or Discogs; for Labels and Genres, **Both: Combine** too).
4. **Fetch the sources again first** fetches every Release's sources anew before filling. Off, it uses the Snapshots already kept, from when each was linked or last pulled, and skips those that have none. ISRCs and Discogs' Original date aren't in the Snapshots kept, so they need it on. It takes much longer, since the sources limit how fast they're asked.
5. Press **Start the Fill-in pull**.

It runs in the background, one at a time for everyone. A card above the list shows its progress, with **Stop Fill-in pull**, and the status bar at the bottom shows it on every page. When it ends, the card counts what was filled by field, and why the rest weren't: left alone, the source had nothing, not linked, or no Snapshot. **List the N skipped** and **List the N failed** show those Releases with why, and the failed list has **Try those N again**, which starts a new run over them. A run that was stopped, or interrupted by a restart, has **Carry on**, which goes on from where it stopped. **Undo…** reverses the whole run as one Change set, leaving alone anything edited since. Close the card with its ×.

The picked rows' bar also has **Find missing links…**, which looks for the sources a Release or Artist isn't linked to yet: see [Linking to MusicBrainz and Discogs](links.md).

The **Jobs** page is for the work Agents do on files, not for Fill-in pulls: those show in their card and the status bar.

## Artists

An Artist's page has its name as you see it (the Original under it), how many Releases credit it, how many it appears on only on a Track, and its Copies. Under it are three tabs: **Overview**, **Sources** and **History** (every change to it).

Overview's cards:
- **Name**: the Original, its Variants, and the **sort name** the lists sort by ("Davis, Miles"). A blank sort name sorts by the Original.
- **Details**: its type, area, country, dates (Born and Died for a person, Formed and Broke up for a group) and disambiguation. Only MusicBrainz has these, to pull.
- **Variants from MusicBrainz**, for an Artist linked to MusicBrainz: press **Check MusicBrainz for Variants** to see its aliases there, each with its language. Opening the page doesn't ask MusicBrainz, so it opens even when MusicBrainz isn't answering; if MusicBrainz doesn't answer your press, the card says so, with **Retry**. Tick the ones to add as Variants and press **Add Variants**; the Variants it has already stay. Ones in a language your name settings prefer start ticked. **Look again** asks once more.
- **Releases**: those whose own Artist credit names it, by date. **Appears on**: those where only a Track credits it, with the Track.

Sources has **Links**, its Discogs artist and MusicBrainz artist (paste an ID or a link to the page), and each one's Snapshots, with **Fetch again**. An ID another Artist already has says "Already used by …", with a link to that Artist: they're most likely the same, so merge them.

**Pull…** opens the Artist's Pull page, which works as a Release's does, for its details. Discogs has none of these details, so only MusicBrainz is offered. When Discogs can't be asked (no Discogs connection of yours and no Collection linked to Discogs, or Discogs is busy), the page says it didn't answer, and goes on with MusicBrainz.

**Merge…** and **Delete** are beside it (in the **⋯** menu on a phone). An Artist that a Release or Track credits can't be deleted.

### Merging two Artists

The same performer can end up as two Artists, for instance when one was made from MusicBrainz and the other from Discogs, or typed in by hand. A **Merge** puts them together: one is kept, and the other's credits, links and Variants go to it before it's deleted. Each moved credit keeps the name it read as, so nothing that's printed changes.

1. Open the Artist that should go, and choose **Merge…** (on a phone, **⋯ › Merge into another Artist…**).
2. Under **Artist to keep**, search for the other one and pick it. The rows show MB and DG for the links each has, to tell two of one name apart.
3. The dialog shows what will happen: how many credits move, which IDs the kept Artist gets, and which Variants. Where both have a different MusicBrainz or Discogs ID, pick whose to keep.
4. Press **Merge into …**. The kept Artist's page opens. The merged one's page, opened from an old link, says where it went.

A Merge can be undone from the History, like any change.

### Suggested merges

**Suggested merges** (from the Artists list's summary line, or `/artists/suggested-merges`) lists pairs of Artists that are likely one performer:
- **Confirmed**: MusicBrainz ties one's MusicBrainz ID to the other's Discogs ID.
- **Possible**: their names are the same, ignoring case, accents, punctuation and a leading "The".

An Administrator starts the search with **Find duplicates**. Each pair's card shows both Artists, with their Releases, Tracks and links, and which one will be kept: the one more Releases and Tracks credit, which you can change. **Merge into …** asks first, then merges them, and **Dismiss** says they're different. No later search suggests a dismissed pair again. It's listed under **Dismissed**, where **Bring back** puts it in **To review** again, to be merged there. **Filters** shows the Confirmed or the Possible pairs alone, and **Merge N confirmed pairs** merges every Confirmed pair at once, and asks first too.
