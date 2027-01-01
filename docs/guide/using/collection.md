# Your collection: Collections, Copies and Locations

The catalogue says what was published. Your collection says what you own: a **Copy** for each CD, record or download you have, in one of your **Collections**, kept at a **Location**.

## Collections

A **Collection** is a set of Copies owned by one User. You can have several: your CDs and your vinyl, say, or one for each member of the household. Each Copy belongs to exactly one Collection. A Collection can be linked to one Discogs account's collection, so that its Copies and the Discogs items stay in step ([Discogs](discogs.md)).

**Collections**, under Manage in the sidebar, lists them as cards: each one's owner, how many Copies it has (and how many of those are Digital), how many of its physical Copies are ripped, the covers of its latest Copies, where its Discogs link stands, and the Media library its Rips go to, if it has one. A badge says how many Suggested Copies are to review, and another how many Discogs conflicts there are. **Open** goes to the Collection, and **Browse its Copies** lists its Copies.

### Making, renaming and deleting one

1. On **Collections**, press **New Collection**.
2. Give it a **Name**. A **Default Media library** is where Rips of its Discs go, unless a Rip says otherwise; "None" uses the library the Drive used last.
3. Press **Create Collection**. You own it, and its page opens.

Its **Settings** tab renames it and changes its default Media library: change them and press **Save**. **Delete**, in the Collection's header (on a phone, **Delete Collection** in its More menu), deletes it, but only once it has no Copies: move them to another Collection, or delete them, first. Deleting changes nothing on Discogs.

To give a Collection to someone else, pick them under **Owner** on its Settings tab, press **Save**, and then **Change owner**. Only its owner and Administrators can. The new owner can then do everything with it, and you keep only what its Sharing card gives you, unless you're an Administrator: the question says which before you answer. A Collection linked to Discogs stays linked, through the Discogs account it was linked with.

### Who sees and changes what

Every User sees the whole catalogue (Releases and Artists), and anyone can edit it. A Collection is different: its owner decides who else can see it and who can edit it, in the **Sharing** card on its Settings tab.

- **Everyone who signs in** is what any User may do with it:
  - **No access**: they don't see the Collection, its Copies or their counts anywhere;
  - **Can view**: they see it and its Copies, but can't change them;
  - **Can edit**: they can add, change, move and delete its Copies, and rename it.

  A new Collection is **Can edit**.
- **Specific Users** gives named Users more than everyone else has. Someone always gets the higher of the two, so the list only ever adds. Once an Administrator has made a [User group](../server/admins.md#user-groups), it's called **Specific Users and User groups**, and gives everyone in a User group the same access at once.

To share a Collection with only some Users, or with a User group:

1. Under **Everyone who signs in**, choose **No access** or **Can view**. While everyone can edit the Collection there's nothing to add, so the next step's button isn't there.
2. Press **Add User**, which is **Add User or User group** once there is a User group, and pick one.
3. Under **Access**, choose **Can view** or **Can edit**. The bin takes a row off again.
4. Press **Save**.

The Collection is then in their lists, with its Copies. The owner and Administrators can always see, change and share every Collection.

![A Collection's page, with Browse its Copies, Export and Delete in its header, and its Settings tab: its name, default Media library and owner, and the Sharing card with Everyone who signs in set to Can edit, and Specific Users under it](../images/collection-sharing.png)

Someone who may only see a Collection gets a notice on its page naming its owner ("Robin shares it with you to view"), sees its settings as plain facts, and opens its Copies with every field greyed out. The Add Copy page, a Release's Add Copy and a Copy's Collection field offer only the Collections you may change. Someone who can't see a Collection gets "No such Collection" from a link to it.

The sidebar's Collection picker (**All Collections**, or one) sets which Collections the lists show and count.

## Adding Copies

**Add Copy**, under Add in the sidebar, adds a Copy and, when it's needed, its Release. On a desktop it's one screen: finding at the top, the matches under it, and the **New Copy** card at the right. On a phone it's a few steps, and it can scan barcodes with the camera.

### Finding the Release

There are two ways to look:
- **Barcode**: type the barcode and press **Look up**. A USB barcode scanner types into this field and presses Enter for you. On a phone, the camera reads it.
- **Search**: by title and artist, such as "Kind of Blue Miles Davis", or by either.

The matches come in columns, each as it answers:
- **Already in Discurator**: Releases in the catalogue with that barcode, or the best five your search finds, with how many Copies they have and in which Collections. Pick one to add another Copy of it. When a search finds more, a link under them opens them all in the Releases list.
- **MusicBrainz** and **Discogs**: their releases, each with its year, country, label and catalogue number, and its Formats (with the number of Tracks, for MusicBrainz). One a Release here is already linked to says "In Discurator". Discogs is searched only for a Collection linked to a Discogs account, and the column says so otherwise.

### Choosing the right Release

An album usually has many Releases: each country, Label, reissue and remaster is one, and so is each Format. Your Copy should be a Copy of the one you hold. To tell them apart, compare what's printed on yours:
- the **barcode**: the surest, when the Release has one;
- the **Label and catalogue number**, on the spine or the disc;
- the **year and country**, on the back or the disc;
- the **Formats and number of Tracks**: a 2-CD edition with bonus Tracks is another Release.

Pick one of each source to link both at once. If a source has none that's quite right, pick the closest you can: you can link another later, or fix the fields after ([The catalogue](catalogue.md)). If neither source has it at all, press **Enter it yourself** to make the Release by hand ([Adding a Release](catalogue.md#adding-a-release)).

### The New Copy card

Once a match is picked, the **New Copy** card says what will happen: **Existing Release** (a Copy of a Release already here), or **New Release from MusicBrainz** (or Discogs), whose fields come from the source. Then:
- **Collection** and **Location**: where it goes. Both are remembered for the next Copy, so a pile of CDs for one shelf needs them set once.
- **Physical** or **Digital** (below).
- A Condition for each **Disc**, and the **Sleeve** Condition: the grades are Discogs' (M, NM, VG+, VG, G+, G, F, P, best to worst), and a sleeve can also be Generic or have No Cover. Leave them **Not graded** if you'd rather not say.
- **Sleeve type**, such as "Jewel case", filled in from the Release's Packaging until you change it.
- **Obi missing** and **Slipcase missing**, for an existing Release that comes with them.
- **Add notes**, for anything else.

Press **Add Copy** (**Add Digital Copy** for a Digital one). A message says it was added, with **Edit** (open the new Copy) and **Undo** (delete it again, and the Release, if adding it made one). If the Collection already has a Copy of the Release, the card says so and the button becomes **Add a second Copy**.

A Release's own page also has **Add**, on its Copies card, for a Copy of that Release without looking anything up.

### Digital Copies

A **Digital Copy** is music you own as files: a download, a purchase from a store, a rip of somebody else's disc. Pick **Digital** on the New Copy card. It has no Discs and no Conditions, and it's never sent to Discogs. Physical Copies are just called Copies. The Copies list has a **Kind** filter and column for them.

## The Copies list

**Copies**, the first list under Browse, is everything you own in the scope the sidebar picks, with a summary line: how many Copies, how many are Digital, how many and what share are ripped, how many are Suspect, and how many have no Location. Its filters are Collection, Kind, Location (with "Include the Locations inside"), Condition (a range of grades for the Media Condition, and one for the Sleeve Condition), Rip state, Holdings, Format, Type, Genre and Year. It has the Releases list's filter box, sorting, columns, covers and page sizes ([The catalogue](catalogue.md#finding-things)). The filter box also finds Copies by their Collection, by their Location or any Location above it, and by their notes. Every column but Photos and Holdings sorts, Conditions and Rips by how good they are, best or worst first.

![The Copies list: its summary line, filter box and Filters above a table of Copies with their covers, year, Collection, Location, Media Condition, Kind, Rip state and Holdings](../images/copies-list.png)

Press a row, or its title, to open the Copy. **Open Release**, in the row's menu, opens its Release. Tick rows and press **Move N Copies** to move them all to one Location.

**Delete N Copies** deletes the ticked ones together. Before you confirm, it says which of them can't be deleted and why: a Copy whose Discs have Rips stays, since the Rips are kept as history. When some are items in a Discogs collection, tick **Also remove them from the Discogs collection** to remove them there too; otherwise they stay there. One **Undo** in [Recent Changes](history-and-account.md#the-history) brings the Copies back, but not their Photos' pictures, nor what was removed on Discogs.

## A Copy

A Copy opens in a panel over the page you're on, so you don't lose your place: its title, Artist credit, year and number of Media, and **Open Release**. It has two tabs, **Details** and **History**. Change what you need and press **Save**; closing with unsaved changes asks first. **Delete Copy** deletes it. Its address (`/copies/<id>`) can be bookmarked or shared with someone who may see it.

![A Copy's panel over the Copies list: its Collection and Location, two Discs each with its Format, Tracks, Rip and Condition, and its Sleeve Condition and type](../images/copy-panel.png)

- **Collection** moves it to another Collection you may change. Its Discogs folder belongs to the old Collection's account, so moving clears it, and the panel warns you.
- **Location**: where it's kept (below).
- **Discs**: one for each of the Release's Media, each with its Format, its number of Tracks and whether it's ripped, and a Condition. **Copy media** under them is the worst Disc's grade, or not graded while any Disc isn't.
- **A missing Disc.** When a Copy hasn't got one of its Discs (a box set short a disc, a lost bonus DVD), set that Disc's Condition to **Missing**. It's still the Copy's Disc of that Medium, but it has no grade. Copy media then goes by the Discs it has, followed by what's missing ("G · Disc 3 missing"), and so does whether the Copy counts as ripped.
- **Pressing details**, under each Disc: what its own surface says about its pressing. Type the **Matrix / runout** (as etched in the inner ring, a line each), and the **Mastering SID** and **Mould SID** codes. For a Release linked to Discogs, they're shown above the identifiers Discogs lists for the release, and the ones that agree turn green: "2 agree with Discogs". When none of a Copy's Discs agree, it says yours is likely another pressing, with a link to search Discogs for it.
- **Sleeve Condition** and **Sleeve type**. An empty sleeve type shows the Release's Packaging, with **Use** to fill it in.
- **Missing parts**: for what the Release comes with (an obi, a slipcase), tick what this Copy hasn't got. A Copy has them all until you say otherwise. A Release that comes with nothing says so, with a link to edit its Comes with.
- **Notes**: free text.
- **Discogs**: for a Collection linked to Discogs, whether the Copy is an item of the account's collection, its folder, and how its last Discogs push went.
- **Photos**: pictures of this Copy alone, such as damage, a signature, a sticker, or proof of its Condition. **Add Photos** uploads them (on a phone, it offers the camera). Press a Photo to see it large, with a caption to type and **Save**, **Move earlier**, **Move later** and **Delete Photo**. Photos save as you change them, apart from the rest. Whoever may see the Collection sees them; they go nowhere else.

## Locations

A **Location** is a physical place where Copies are kept: a room, a shelf, a box. Locations nest, so "Living room › Shelf 2 › Box A" is a box on a shelf in a room. They're shared by every Collection, so one shelf can hold Copies from several Collections.

**Locations**, under Browse, has the tree on the left, with how many Copies each Location holds, its sub-Locations included, and a **Filter Locations…** box, which looks through whole paths. The summary line counts the Copies placed, and links to those without a Location.

![The Locations page: the tree of rooms, shelves and boxes with their counts on the left, and the living room on the right with Edit, Move and Delete, its Copies by Collection and its Copies](../images/locations.png)

- **Making one:** press **New Location**, give it a **Name**, pick what it's **Inside** (or "At the top"), add **Notes** if you like, and press **Create Location**. The Location field of a Copy and of Add Copy can make one too: type a name that isn't there and pick **New Location "…"**.
- **A Location's page:** press one in the tree to see its path, how many Copies it holds by Collection, its notes, its Copies (those in its sub-Locations included), and its **History**. The Copies have the filter box and the **Filters** of the Copies list, apart from Location. The filters and the sort stay as you go from one Location to another; what you type in the box doesn't. **Edit** (its name and notes), **Move** (to inside another Location, or to the top) and **Delete** are at the top. Only an empty Location can be deleted. On a desktop you can also drag a Location in the tree onto another to move it there.
- **Moving Copies:** in a Location's Copies, or in the Copies list, tick the Copies and press **Move N Copies**, then pick the Location to put them in. To move one Copy, change the Location in its panel.

The Location list is in the Copy's **Location** field too: type to find one by any part of its path, or pick **No Location**.

### Folder from Location

For a Collection linked to Discogs, a Location can choose the Discogs folder its Copies are filed in: map "Shelf 2" to the folder "Shelf 2", and every Copy put there, or anywhere inside it, is filed in that folder on Discogs. The Collection's Discogs tab has the mappings: see [Folder from Location](discogs.md#folder-from-location).

## Export

**Export**, in a Collection's header (on a phone, in its More menu), downloads that Collection as a file:
- **CSV**: one row per Disc of a Copy, for a spreadsheet. Its columns are the Release's fields, the Copy's (its Collection, Location, Conditions, Rip state, notes, Discogs folder, Media libraries) and the Disc's (number, Format, disc IDs, Condition, whether it's missing, Rip state). Titles and names come as their Originals, as you see them, and in a column for each Variant's tag. Lists such as Labels and Genres are joined with "; ".
- **JSON**: every Release with its tracklist, Variants and Copies, and the Collections and Locations, as the REST API has them. It's the fuller of the two, for a script or an archive.

The JSON has the Releases with a Copy in the Collection. The CSV has rows only for Copies. The file is named for the day, such as `discurator-2026-11-30.csv`.
