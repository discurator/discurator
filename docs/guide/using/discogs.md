# Discogs: connecting, importing and keeping in step

Discogs (discogs.com) keeps a collection for each of its users: the releases they own, filed in folders, with their Conditions and notes. A Discurator **Collection** can be linked to one Discogs account's collection. Then:
- an **import** brings the account's items in, as **Suggested Copies** for you to accept or dismiss;
- a **Discogs push** sends each Copy to Discogs whenever you save it;
- a **Discogs pull** brings back what changed only on Discogs, every hour and whenever you ask;
- a **Discogs conflict** waits for you when a field changed on both sides.

One Discogs account goes with one Collection, and one Collection with one account. A Discogs release is also what a Release can be linked to ([Linking to MusicBrainz and Discogs](links.md)): that's the catalogue, and this chapter is about collections.

## Connecting

Discurator reaches Discogs with your account in one of two ways:
- **Your Discogs connection**, made once in **Settings › Discogs**. Press **Connect Discogs**: Discogs asks you to sign in there and to let this server use your account, then sends you back, and the page says "Connected as …". Your Collections then link to it in one click, with no token. This works once whoever runs the server has registered a Discogs app for it ([Optional features](../server/optional.md#discogs-accounts)); without one, link your Collections with a token.
- **A personal access token**, made on discogs.com under Settings › Developers (**Generate token**), and pasted when you link a Collection. It's stored encrypted, and used only for that Collection.

Your connection, or a Collection's link, is also what Discurator asks Discogs with when you look a release up there: when you add a Copy, pull a Release's fields, or search Discogs in a Link search.

**Disconnect**, in Settings › Discogs, forgets your connection. Nothing changes on Discogs, and the Collections linked through it need linking again before they reach Discogs. To stop this server using your account for good, also revoke it on discogs.com (Settings › Applications).

## Linking a Collection

1. Open the Collection (Collections › **Open**) and its **Discogs** tab, and press **Link to Discogs**.
2. Pick **Use my Discogs account**, or **Use a personal access token** and paste it.
3. Leave **Import its items as Suggested Copies** ticked to import straight away. You review them before anything is added.
4. Press **Link and import**.

A token Discogs refuses says so: "Discogs refused the token: check it is the account's personal access token".

![The Link to Discogs dialog, asking for a personal access token, with Import its items as Suggested Copies ticked](../images/discogs-link.png)

The Discogs tab then has these cards:
- **Discogs account**: its username, when it was linked and how (your connection, or a token), its folders and how many items its collection has. **Refresh** reads the account again, such as after you add a folder on Discogs. **Link again** relinks it (with another token, say), and **Unlink** unlinks it, changing nothing on Discogs.
- **What it imports**: the Import filter (below).
- **Fields**: which Discogs field fills which part of a Copy. Media Condition is the Copy's Media Condition (its worst Disc's), Sleeve Condition its Sleeve Condition, then Sleeve Type, Notes, and the folder.
- **Condition options** (below).
- **Sync**: how Discogs pushes and pulls are going, with **Sync now**.
- **Needs a look**, when Discogs pushes failed or left something out: each with why, and **Retry** or where to fix it.
- **Folders from Locations** (below).

Someone who may only see the Collection sees all of this as facts, without the buttons.

## Importing

### The Import filter

A Discogs collection can hold more than one Collection's worth: CDs and vinyl, or the records of several Users in folders. **What it imports** says which items are this Collection's:
- **Formats**: type the Formats to take, such as CD, Vinyl or Box Set, or any other that Discogs names. An item is taken when any of its formats is listed: a box set of CDs is both "Box Set" and "CD".
- **Folders**: pick the Discogs folders to take.

Leave a list empty to take everything ("Any Format", "Any folder"). Press **Edit** to change it, then **Save**. Saving withdraws the Suggested Copies it no longer takes. It never touches a Copy: an item that's a Copy stays linked whatever the filter says.

### Condition options

Discogs grades Conditions on the same scale as Discurator (M, NM, VG+, VG, G+, G, F, P), but an account can add options of its own, such as "Needs Cleaning" or "OK". Discurator can't guess what those mean, so the **Condition options** card lists them, and you say which grade each means:
1. Press **Edit** on Condition options.
2. For each option, choose a grade (or Generic, No Cover or Not graded for a sleeve).
3. If several options mean one grade, pick which one a Copy of that grade is pushed as.
4. Press **Save**.

An option that names its grade, such as "Very Good Plus (VG+)", is read as that grade without asking. Until an option is mapped, the import leaves those Conditions empty, the Suggested Copies with it need a look, and a grade it would mean can't be pushed. The mapping is the Collection's.

### Suggested Copies

The import reads the account's collection and suggests each item it takes that isn't a Copy yet. The **Suggested Copies** tab lists them, with how many there are to review. Each row shows the Discogs item (title, artist, year), what it **Becomes**, and the Media and Sleeve Conditions, folder and notes it would bring. What it **Becomes** is one of these (**Filters** names them "Matches a Copy", "Matches a Release" and "New Release from Discogs"):
- **Existing Copy**: the Collection already has a Copy of it that isn't linked to a Discogs item, found by its Discogs release, barcode, catalogue number or name. Accepting links that Copy rather than making a new one. When several Copies could be the one, or the evidence is only a name, it asks: open the row with its arrow, and pick the Copy, or **New Copy**.
- **Existing Release**: a Release already in the catalogue is linked to the item's Discogs release. Accepting adds a Copy of it.
- **New Release**: accepting makes the Release from Discogs, then the Copy.

One that needs a look, because something stops it, such as a Condition option that isn't mapped, says why under its title.

Above the list, **To review** and **Dismissed** switch between the two, and **Filters** narrows it to one kind, to some Discogs folders or to some Formats, each with its count. **Filter titles, Artists…** finds items by title, Artist or catalogue number.

Press a column's header to sort by it: under **Discogs item** are the title, the artist, the year and when it was added on Discogs. On phones, sorting has a menu of its own. **Columns** hides the columns you don't need.

To accept:
1. Pick a **Location for this batch**, if the Copies all go in one place.
2. Press **Accept N Copies** to accept every suggestion the filter shows (leaving out those that need a look), or tick some rows and accept those from the bar above the list.
3. It runs in the background, a Release at a time: "Accepting: 3 of 20". Making a Release fetches it from Discogs, which takes about a second each.

When it's done, the tab says what it did: "Last accepted 2 Copies, making 2 new Releases." **Dismiss**, in the bar, says an item isn't to be a Copy; **Bring back** takes that back. Once the Condition options are mapped, **Run the import again** fills in the Conditions it couldn't read.

## Discogs pushes and pulls

### What goes to Discogs

When you save a Copy in a linked Collection, Discurator pushes it: in the background, a moment later, it
- adds the Copy as an item of the account's collection, if it isn't one yet, in its folder;
- or sets the item's folder, Media and Sleeve Conditions, Sleeve type and notes to the Copy's.

Moving a Copy to another Collection removes the item from the old account (and adds it to the new one, if that one is linked). Deleting a Copy asks whether to **Also remove it from the Discogs collection**; otherwise the item stays there. Digital Copies are never sent to Discogs.

The Copy's panel shows where it stands under **Discogs**: "In example-user's Discogs collection", its item number, **View on Discogs** to open its release there, and how its last Discogs push went ("Pushed to Discogs just now"). What couldn't be pushed is listed there, with why, and **Push again**. A Copy of a Release that isn't linked to Discogs can't be added, since Discogs files items by release.

### What comes back

A **Discogs pull** runs the import again: every hour (the Sync card says when the next one is), and whenever you press **Sync now**. For each Copy that's an item, it compares each field with how both sides had it when they last agreed:
- changed only on Discogs: the change is written to the Copy;
- changed only in Discurator: the Discogs push sends it;
- changed on both sides, to different values: a **Discogs conflict**;
- the item gone from the Discogs collection: a Discogs conflict too.

New items the filter takes become Suggested Copies. The Sync card sums up the last Discogs pull ("1 change applied", "2 new items suggested") and how the Discogs pushes are doing ("Up to date").

### Folder from Location

A Discogs folder can follow where a Copy is kept. In **Folders from Locations**, press **Map a Location**, pick a Location and a Discogs folder, and press **Map**. From then on, a Copy put in that Location, or in any Location inside it, is filed in that folder: the closest mapped Location above it, or its own, decides. Its Discogs push moves the item there.

The Copy's panel says "From Location …" beside its folder while the mapping sets it; choosing another folder there overrides it for that Copy. A Copy already in a mapped Location when you add the mapping isn't moved by itself: **Apply to N Copies** does that, and queues their Discogs pushes. Discurator decides: moving an item to another folder on Discogs sets no Location. A mapping whose folder was deleted on Discogs is dropped, and the tab says so.

## Discogs conflicts

A **Discogs conflict** is a field of a Copy that changed both in Discurator and on Discogs since the two last agreed, to different values. Neither side wins by itself: nothing is written over until you choose. The Collection's card on the Collections page and its **Conflicts** tab say how many Discogs conflicts there are, the Sync card on its Discogs tab has **Resolve**, and the Copy's Discogs push says which field it left alone.

The **Conflicts** tab lists them by Copy. For each field it shows Discurator's value and Discogs', with when each changed. To settle them:
1. For each field, choose **Keep Discurator's** (it's then pushed to Discogs) or **Take Discogs'** (it's written to the Copy). Press the Copy's title to open it, if you need to look at it first. **Decide later** takes back what you've chosen for a Copy.
2. Press **Apply N decisions**.

An item that's gone from the Discogs collection while its Copy is still here is a Discogs conflict of its own: **Add it to Discogs again** adds it back (as a new item), and **Delete the Copy** deletes the Copy.

## When something goes wrong

- **Rate limits.** Discogs lets each account make about 60 requests a minute. Discurator spaces its requests to fit, so a big import, a long list of Suggested Copies to accept or a Link search takes time: about a second for each Release it fetches. Several Collections linked to different accounts don't wait for each other. When Discogs answers that it's busy, Discurator waits and tries again a few times before saying Discogs is busy; try again a little later.
- **A refused or expired token.** If you revoke the token on discogs.com, or the app's access in Settings › Applications, Discogs refuses it: the import, Discogs pulls and Discogs pushes fail, saying Discogs refused the token. Make a new token (or connect again) and press **Link again** on the Collection's Discogs tab.
- **A connection that's gone.** If the account a Collection was linked through is disconnected, its Discogs tab says "The Discogs account it was linked through was disconnected". Press **Link again** and pick your account, or a token.
- **Pushes turned off.** On a test server, whoever runs it can turn pushing off, so a copy of real data never writes to real accounts. The Discogs tab then says so above its cards, and nothing is pushed.
