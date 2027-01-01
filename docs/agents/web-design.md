# The web app's design

The web app's look and screens were designed before they were built. This page says which choices are settled, area by area, which component is for what, and what each icon means. Read `docs/agents/web.md` first for the dev server and the client.

## Settled choices

These are decided; don't reopen them in a PR that builds something.

- **Style:** Kumimono's, the UI kit. It decides the components' look, spacing, radii and states; don't restate them here. The Boundary rule (`web/eslint.config.js`) keeps markup, classes and stylesheets out of `web/src`. What the Kit has no part for is a gap to report, not to work around (`docs/agents/web/checks.md`, The Boundary rule).
- **Theme:** dark is the default. Light is a warm off-white, never pure white. Settings › Preferences offers Dark, Light or Match system, and beside it the accent; both follow the User to every browser.
- **Accent:** safety orange is the default, as Kumimono draws it, brighter on dark than on light, where the brighter orange is too pale behind text. Each User may pick teal or violet instead (Tokens). Never write an accent's colour anywhere: the Kit's Theme config holds them, and its components follow whichever accent is chosen.
- **Users' names:** by full name (the default), username or both, "Kim Sato (kim)", as each User chooses in Settings › Preferences. It is called "Users' names", never "Names" alone, since Names and Variants beside it is about titles and Artists' names. A list with a line under the name has the one that the choice leaves out there. The User menu, at the sidebar's foot, has the name that shows on its first line, and under it the other one, small and muted, then the Administrator badge. A long name is cut and the badge stays whole. Its initials are those of the name that shows, "AM" or "A", and with both the full name's.
- **Type:** IBM Plex Sans, with IBM Plex Mono for machine values (disc IDs, offsets, paths, patterns, tags, Condition grades, logs, catalogue numbers, barcodes, and an Agent's host name where it stands as a value, not in a sentence or a dialog's question) and IBM Plex Sans JP for Japanese.
- **Verdicts:**
  - **Accurate:** green, with a check.
  - **Secure:** neutral grey, with an "i": nothing is wrong, and nobody else has confirmed it.
  - **Suspect:** yellow, with an ×.
  - **Two icons each,** both in `web/src/components/catalogue/verdicts.tsx`. Beside its word, as in a table, a Verdict has Lucide's badge icon: `BadgeCheck`, `BadgeInfo` or `BadgeX`. Where there is a shape around it already, it has the plain sign alone (`Check`, the app's own "i", `X`), which stays clear at 12px: a status badge, a Track's square on a Drive's card, and the mark on a cover. A cover's mark, and its place in the legend under the covers, is the Kit's `shape: "badge"`: the badge icon's own shape, filled with the Verdict's colour.
  - **Not ripped** is text alone, and no mark on a cover.

  These hold wherever a Verdict shows, in a list, on a badge or in a Sheet. Yellow also marks the other warnings: paths out of date, a newer Rip exists, Discogs conflicts, and anything waiting for the User. Destructive actions are rose (`#f43f5e`), so they never read as the orange accent.
- **Layout:**
  - **Shell:** Kumimono's `AppShell`: a sidebar that folds to an icon rail, a header with the page title, the page's actions and the search button (⌘K), then the content.
  - **Status bar:** along the bottom of the content area.
  - **Phones:** the sidebar becomes the off-canvas sheet.
- **Page layouts:** every page is one of three. The shell gives every page its margins, 16px on phones and 24px from `md` (768px) up, and a page adds none of its own.
  - **List page** (the Kit's `ListPage`): a list, table or board takes the whole content width: Copies, Releases and Artists, Jobs, Locations, Media libraries, Ripping, Collections and Add Copy.
  - **Detail page** (the Kit's `DetailPage`): a page about one thing (Release, Artist, Collection) grows to 1600px, left-aligned like every other page, so its two equal columns are up to 780px each. Below `lg` (1024px) the columns stack; phones have their own order of sections.
  - **Settings section** (the Kit's `SettingsLayout`): every section, whichever it is, grows to 1024px beside the 200px section nav. The layout sets it, so no section sets its own width.
- **Chosen options:** in every segmented control, the chosen option has an accent border, an accent tint and an accent label, the same look as a picked match on Add and the active nav item. Hover is neutral, so it never looks chosen. The Kit draws this. A pair of actions like Keep mine / Take theirs starts with nothing chosen, so it reads as two buttons until the User picks one.
- **Active filters:** an active filter wears the chosen-option look too, so the active ones stand out at a glance: the Filters button while any filter is set, and each filter's chip (List toolbar, below). The Kit's `ListToolbar` draws both.
- **List toolbar:** every list with filters (Copies, Releases, Artists, Jobs) has the same toolbar, the Kit's `ListToolbar`, so it keeps one predictable shape at any width with any number of filters. The user picked this layout from three prototypes; the others folded Columns, the view and Export into one menu, or showed only the active filters with an "Add filter" button.
  - **Desktops, one row:** the list's own leading control (Jobs' quick filter), the filter field (up to 384px, shrinking to 160px), then Filters. On the right, kept together: the list's `controls` (Columns in the table view; in the cover view the Status toggle, the cover size and the sort), and the display style switch. Nothing on this row grows with the filters, so it never wraps at 1024px and up.
  - **Filters:** one button, with a count of the filters set, opens every filter at once in a Popover: two columns of sections, each filter's choices as checkboxes, a long list (over 10 choices) with a field above it that narrows it. Every change applies at once. A list never puts a button per filter in its toolbar.
  - **Chips, a second row only while filters are set:** one chip per filter, "Genre: Jazz, Rock" or "Genre: 3 selected", which removes that filter, then "Reset filters". They wrap on desktops. The filter field's text is not a chip; the field has its own clear button.
  - **Phones:** the filter field on its own row, then Filters (a drawer with the same sections), and on the right the sort and the view menu (an icon button showing the current view, opening List or Covers). Leading controls (Jobs' quick filter) go on a row of their own above. The chips are one row that scrolls sideways, so many filters don't push the list down. Phones have no Columns.
  - **What counts as a filter:** anything that narrows or widens which rows are listed, such as Artists' "Include Artists credited only on Tracks" (the Credits filter). The sort, the view and the page size are not filters.
- **Page footer:** a paged list's pages, and the batch or selection actions that go with them, stay in view without scrolling to the bottom. They sit in one `PageFooter`, the Kit's:
  - **What goes in it:** the `Pager` of every paged list (Copies, Releases and Artists as a table or as covers, Jobs, a Location's Copies, Suggested Copies), and nothing else: the footer is the list's view controls. Actions on picked rows go in the picks bar (below). Apply on Conflicts, which has no pages, uses the footer alone.
  - **How it behaves:** the footer stays directly above the status bar, whatever the content does: on a short list, at the end of a long one, and while the content overscrolls. The Kit's `AppShell` has a slot for it between the scrolling content and the status bar, and `PageFooter` portals into it wherever the page renders it, so the content scrolls under nothing and its last row always ends above the footer. It spans the content area's whole width. It has an opaque `background` and a top border. A `sticky` footer inside the scrolling content moved up with the end of a page, bounced with overscrolling, and sat high up a short list, so never make one.
  - **The picks bar:** picked rows and what to do with them sit between a list's toolbar and its table, once something is picked: "N picked" or "All N that match are picked", "Select all N that match" once a whole page is, Clear, then the actions (the Kit's `PicksBar`). The user chose it over the footer, which keeps only the view controls on every list. Holdings, a Scan's Found albums, Copies, a Location's Copies, Artists and Suggested Copies have it. An action on the whole list rather than the picks (Suggested Copies' "Accept N Copies") sits beside the list's heading, above its toolbar (Kumimono's guide), and gives way to the bar while something is picked. On phones a Location's picks stay along the bottom, above the pages, in reach of a thumb.
  - **Notes go above it:** notes and legends stay in the page, after the list (the cover view's Status legend) or above it (Jobs' "Jobs update live"), never in the footer.
  - **Where the Pager's controls sit:** together at the right end ("Copies per page", "Copies 1–50 of …", then the page buttons), on every list, naming its rows (Lists, under Consistency between pages), with a note on the left where the list has one.
  - **On phones** the Pager is one row (size, First, Previous, "Page N of M", Next, Last). "Copies 1–50 of …" is read out but not shown, so the footer stays short.
- **Nav:** one level, nothing expands, in three groups under small headings: **Browse** (Copies, Releases, Artists, Locations, Media libraries), **Add** (Add Copy, Ripping) and **Manage** (Collections, Jobs, Settings). Collapsed to icons, the headings give way to thin rules. Media libraries sits beside Locations: both are places to browse by, one physical and one files. A list's item stays active on the pages under it (an Artist is under Artists, a Release under Releases) and leads back to the list as the User left it. A page under a list has a breadcrumb that starts at the list ("Artists › <name>"). The sidebar header holds the scope switcher: All Collections, or one Collection. Releases reuse the Copies table and cover views; Artists have a table only. All three follow the Collection scope.
- **Landing page:** Browse. It has a List and a Covers display style, switched with the Kit's display style switch, which remembers the choice. A summary line next to the title replaces stat cards: "1,284 Copies · 912 ripped (71%) · 37 Suspect · 58 without Location", where the last two are links that apply those filters.
- **Summary line:** a page's counts beside its title, joined with " · ", from one component (`SummaryLine` in `components/shell/summary-line.tsx`) on every page that has one. Plain counts are muted text. A count that's a link (it applies a filter, as "37 Suspect" does, or opens a page, as "3 suggested merges" does) is the Kit's `SummaryLink`, in the accent's text colour and underlined, so it reads as a link without hovering. Each part wraps as a whole. On phones, Browse's three lists show the line at the top of the content, since the header has no room for it.
- **Cover view:** a Status toggle shows or hides the Verdict marks, and a size control (minus, `Slider`, plus) sets the cover size. Both are remembered.
- **Release editing:** one section at a time. Each card (Details, Artist credit, Tracklist, Notes, Links) has its own Edit, Cancel and Save, and only one section edits at a time; leaving it with changes, for another card, tab or page, asks first. On phones a card is edited in a Sheet, and the Tracklist's Tracks are rows that each open a drawer. Images change at once, each from its own menu. The Release page has four tabs, which are links: Overview, Files, Sources, History. Its two-column layouts use equal columns (the detail page layout, in Page layouts).
- **Copy editing:** a `Sheet` over whatever page you were on, with its own URL. On phones it goes full screen.
- **Settings:** three groups in a secondary nav. **Account** holds Preferences, Names and Variants, Security, API tokens, and Discogs. **Access**, an Administrator's, holds Users and User groups. **System** holds Agents and Drives, Media libraries, and MCP server. A list in Settings is the Kit's rows (Agents, Drives, libraries, tokens), a setting that applies at once is a `SwitchField`, and one that waits for Save is a checkbox. An Agent has a page of its own, with what it does, its Drives and its Media libraries. A settings page of several cards has a Cancel and Save in each. The Users may be a household or a few friends, so never say "household" in the UI. The README, the guide and the website may, to say who Discurator is for.
- **Ripping:** one card per Drive, grouped by Agent. The per-track squares are explicitly wanted (see Track grid below).

### A Media library and its Holdings

- **Media libraries** get a nav item of their own, now under Browse. A library is picked from a column of them beside it, as Locations has its tree, not from sub-items in the nav. Under 1024px the column is a page of its own.
- **A library's Holdings** are a list page with the lists' toolbar and footer. A row opens the Holding's Sheet over the list (its own URL), not the Release; the Sheet and the row's menu open the Release. Tags differ and paths out of date are yellow statuses in a Files column, a line each. The counts above the list are links that apply their filters.
- **Picks** are an Administrator's, on phones too: the select column and "Select all N that match". Their bulk actions, with a dry run, are under Bulk jobs, Jobs and Transfers below.
- **Not an Administrator:** no picks, no Scan, and one `AdminNotice`.

### Bulk jobs, Jobs and Transfers

- **Bulk jobs live under Jobs**, as every long-running piece of work does: Jobs › Bulk jobs lists every library's, and each has a page of its own there that is its dry run, progress and result. A library has no Bulk jobs tab. Jobs, Bulk jobs and Transfers are link tabs; each one's own views (Active, Failed…) are a quick filter.
- **Starting one:** from the picks bar. Rename, fix tags, ReplayGain and verify go straight to the dry run; copy and move ask for the target first, and a move what to do with files left behind. On a dry run the left-behind choice can change, which plans it again.
- **A partial failure** gets the warning banner (as an offline Agent does) and the badge says so ("Finished: 5 not renamed"), with running it again on just those.
- **Status bar:** a bulk job is one task; a dry run waits for you.
- **Transfers** are Jobs' third tab, across every library, with Retry as a failed one's button and Stop in the More menu; each is its own task in the status bar, muted while it waits for an offline Agent. One Holding is copied or moved from its menu on the Files tab, through a dialog with its dry run inline.

### The Scan review

- **The Scan review** is the library page's Scan tab, an Administrator's, beside Holdings: the latest Scan's progress or summary, then To review, Confirmed, Ignored and Changes, in a quick filter in the toolbar. Match strength is a filter in Filters, not a control of its own; "Confirm N strong matches" is a banner over To review, behind a dialog, never automatic.
- **An album's detail** is a Sheet over the list with Previous and Next, moving on after Confirm or Ignore. Its tags sit beside the proposed Release, track by track, differences in yellow.
- **A source that didn't answer** shows on the album in yellow, with Match again.
- **Changes** show the server's message for each, and fill in the Release's title lazily, never holding the list up.

### The edit history

- **History is a tab** wherever a page has tabs: the Release page, a Collection, a Media library (for everyone), and a Location, beside its Copies, so the Copies table keeps its height. The Copy Sheet gets Details | History. The Artist page has no tabs, so it's a card under Releases and Appears on.
- **A Change set is an entry under its day**, as the Kit draws it, not a card: who and what they did, how and when, then each field old → new, neutral (the old value muted, an arrow, the new one), not tinted. Undo… on every card opens the preview, which decides. A Merge and deletions can be undone too.
- **Recent Changes** is under Manage, after Jobs. Its rows open the set in a Sheet, as Jobs' rows open a log, so a large run is one row.

### Suggested links

- **Suggested links** is under Manage, after Jobs and before Recent Changes, with the count to review. It's one queue for Releases and Artists, in Scan review's shape: To review | Dismissed (a quick filter in the toolbar), Filters (Kind, Looking in, Best candidate, Preselected), an "N match strongly" banner whose "Link N strong matches…" goes through a confirmation, and rows that open a Sheet with Previous and Next. A split review and rows opening in place were drawn and not chosen.
- **A Link search starts from the lists' picks bar** ("Find missing links…", over the picks or all that match), through a dialog that says what will be searched and skipped and how long it takes. Discogs without a Discogs account, and a second search while one runs, are refused in the dialog, not after. It's one task in the status bar and a card at the top of the page while it runs.
- **A row's one action** is Link (only when a candidate is preselected), Choose…, Merge into… (an Artist whose candidate another Artist has) or Search again. A candidate linked elsewhere is shown faded, with why, and can't be picked.
- **The Sheet** puts the picked candidate's values beside the item's own, differences in yellow, which Tracks' lengths differ in words, then Search and "ID or link". Linking says nothing was pulled and offers Pull; Pull stays on the Release's Sources.
- **Dismissing** means no match on that source. Dismissed ones have their own quick filter, with who and when and Bring back.

### The Pull page

- **Pull is a page of its own** (Releases › <title> › Pull), replacing the per-source Dialog, and every "Pull from MusicBrainz" or "from Discogs" opens it. It lists each field as it will be, with a Keep / MusicBrainz / Discogs switch, and Combine for Labels, Genres and ISRCs. The other values are listed under each field, marked same or changed upstream; on Kumimono a source that can't be picked isn't in the switch, and a line says why. A side column has "What changes" (old → new, as History will show it) and each source's Snapshot picker. A side-by-side grid and a field-by-field Sheet were drawn and not chosen.
- **Nothing is picked to begin with.** A source with no value for a field can't be picked, so a Pull never clears a field. A source whose value is the same as the Release's can't be picked either. Fields the same everywhere are hidden behind a switch. "Take all N that differ from MusicBrainz" (or Discogs) is allowed, since the page shows the result before Pull.
- **Combine shows the list it makes,** with where each entry came from and what was left out as a duplicate. The first entry stays the Main label; reordering is done on the Release afterwards.
- **Long fields open in place:** the Tracklist shows only the Tracks that differ; Tracklist Variants and ISRCs show Track by Track. A tracklist is taken whole.
- **A source that didn't answer,** or that refused its token, shows in its card in yellow with Retry. Its values can't be picked when there's no Snapshot of it. A source that isn't linked has no switch at all. After Pull, the Release shows a toast at the top centre with Undo.
- **The Release's Labels** read as label and catalogue-number pairs, the Main label first and marked "Main"; a box set's dozen shows four and "Show all". In editing, each entry is a row (label, catalogue number, move up and down, remove) with "Add Label". Genres are chips. Packaging is a menu in MusicBrainz's terms, with "Not set" apart from "None". Comes with is two checkboxes. Original date sits beside the Date.
- **The Copy Sheet:** Missing parts lists only what the Release comes with, as "Obi missing" checkboxes, and isn't shown when it comes with nothing. Each Disc's Pressing details (matrix/runout, several lines; mastering and mould SID) sit in a Disclosure above the Discogs release's identifiers, those that agree in green. When none agree, a yellow note says it's likely another pressing and offers a Discogs search. The Sleeve type suggestion reads "Release Packaging: Digipak · Use" under an empty field; the new Copy form and Add fill it in, with a hint saying so, and editable.
- **An Artist's details** are a card under its Name: Type, Country, Area, Begin and End (read "Formed" and "Broke up" for a group, "Born" and "Died" for a person), Disambiguation. Its links and Snapshots are on a Sources tab, as a Release's are. Its Pull is the Release's page, offering only the sources that have a value.
- **Fill-in pull starts from the lists' picks bar** ("Fill-in pull…", over the picks or all that match). Its dialog lists each field with a source ("Both: Combine" for lists) and how many it would fill from the Snapshots kept. "Fetch the sources again first" is off by default, says how long it takes, and is needed for ISRCs and Discogs' Original date. A second one while one runs is refused in the dialog. It runs as one task in the status bar and a card on the list it was started from, with "Stop Fill-in pull". Its result breaks down by field, with skipped and failed counts and Undo…, whose preview keeps any field edited since. A run that stopped (a refused token, a restart) offers Carry on.

### Mirrors

- **A Mirror is an item of its own in the libraries column,** right after its source: "Mirror of Lossless" and its state, where an ordinary library has its counts. Its Holdings aren't in the page's totals. Nesting it under its source, and showing it only on the source's page, were drawn and not chosen.
- **Its page opens on a Mirror tab,** then Holdings, Restore (an Administrator's) and History. The tab has the state with what's waiting and the time left, then what it protects (where it is, its trash, its last verify, its speed), then the latest repairs. Scan, naming patterns and the bulk actions it doesn't take are absent, not refused.
- **A Mirror on the source's own machine** says it isn't an offsite copy in the form, in its settings and under "What it protects", in yellow.
- **Setting one up** is the New Media library form, whose first question is "Its own music" or "A Mirror of another". The source's "Mirror it…" opens the same form with the source filled in, and "Make it a Mirror…" in Settings turns a library you have into one. An empty folder starts copying at once; one with files shows its dry run, and nothing changes before it's confirmed. When Holdings the source doesn't have would go to the trash, a checkbox must be ticked first.
- **On the source's page** an "Its Mirrors" card sits above the tabs. In a Release's Files tab the Mirrors are lines under the one Holding, never Holdings of their own. When only a Mirror still has the files, the tab says so and offers to restore them.
- **A large removal:** keeping is the safe choice, and the page's main button. The notice has "Keep all 312", one click with no confirmation, and "See what would go". Remove is only on the page that lists the Holdings, quieter than Keep and behind a confirmation that says how long the trash keeps them. Each Mirror of a source asks for its own answer.
- **Restore is on the Mirror,** and the source's page and the Files tab link to it. Its tab has Removed, Kept, and Damaged or missing, with the days left in the trash, and picks as other lists have. The dry run, progress and result are a page under Jobs › Bulk jobs.
- **Taking over** is in the Mirror's More menu, and a notice offers it once the source's Agent has been offline for 7 days. Its page lists what's missing before a button that counts it ("Take over without 19 Holdings"), with a checkbox to tick first. When the source still works, the page points to Restore and needs a tick to go on. Nobody types a name to confirm.
- **Afterwards** the new library says it's now the only copy and offers "Mirror it…". The old source's page has the two ways on: it comes back and becomes a Mirror, or it's forgotten. Forgetting lists the Holdings only it has, and needs a tick for them.
- **Status bar:** each of the three problems (paused, behind for over 7 days, files that keep failing) is a task waiting for an Administrator, with one action that opens the Mirror. Other Users see the state on the Mirror's page, not the tasks.
- **Not an Administrator:** the Mirror's page and the list of what would go stay readable, with one `AdminNotice` and no Restore tab.

### Consistency between pages

From a review of every page for consistency. The app follows page by page, so one may still differ.

- **States:** a state has one word, one tone and one icon, wherever it shows.
  - **Done** is green, for a Job, a Transfer and a Bulk job's Holding alike. A Bulk job with failures says "Finished: 3 not renamed".
  - **Waiting for someone** is yellow: "3 to review", "Dry run ready", Tags differ and Paths out of date (both with the warning triangle).
  - **Waiting for something else** names it: "Waiting for Agent", "Waiting for space".
  - **Under way** is the accent colour with a spinner, and no ellipsis: "Running", "Checking".
  - **Stopped** is neutral, **Failed** is rose. Something a User chose, such as files that go to the trash, is never rose.
  - A state's badge has an icon. A count ("3 to review") and a plain fact ("Digital") have none.
  - What isn't graded is a dash in a table and muted "Not graded" elsewhere, never a badge.
- **Stop and Cancel:** Stop, with the Kit's `stop` icon, ends something that runs or is queued, and names it: "Stop Rip", "Stop Scan", "Stop Job", "Stop Bulk job". A row's button may say only "Stop". The state is "Stopped by User", or "Stopped" when the server ended it. Cancel only leaves a dialog or an edit, and stands alone. A finished dry run isn't running, so it has "Discard dry run".
- **Destructive actions:** the button that opens one is danger-subtle, and its confirmation's last step is danger. (The Artist page's "Merge…" stays plain, beside its Delete.) An action counts as destructive when it deletes or trashes something, throws work away, or cuts off something that works, as a new token for an Agent does. An undo does when all it does is delete.
  - **All of them ask first.** The safe button says "Cancel", with the X, in every question, whatever its last step does. Only a question that can do nothing, since something is in the way, has "Close" instead.
  - **It says so when it can't be undone,** and nothing when the History can undo it. Never say it of a Merge or of deleting an Artist.
  - **No question, no danger colour:** stopping a Scan, a Fill-in pull or a Link search (nothing is lost), discarding a dry run, Dismiss and Ignore (they can be brought back), and removing a row while editing (nothing happens before Save).
- **Lists:** a page's own list with pages is a proper table, and has a filter field, Filters, sorting and Columns. The small tables inside a page (a Rip's Tracks, a Suspect Rip's review, a rename's paths) have none.
  - **Filter, not search:** the field's label and placeholder say Filter, with what it looks in, the most useful first: "Filter titles, Artists, Labels, catalogue numbers…". It looks in every useful text column. Search is for a real search, such as the header's. A menu that picks one thing says Find ("Find a Location").
  - **Nothing matches:** "No Copies match", with "Reset filters" (`FunnelX`), on every list that is filtered.
  - **Rows have their name:** "Copies 1–26 of 26", "Jobs per page", in the cover view too.
  - A count of 0 in a summary line isn't a link; leave the part out.
- **Buttons have a text and an icon.** These are all the exceptions:
  - **Text alone:** a menu button that has the menu's arrow, show-more toggles, links inside a sentence, and the naming patterns' fields.
  - **Icon alone, with a name for screen readers:** pagination, a Sheet's or dialog's X, a row's "…" menu, the table and covers switch, the global search, a Drive's settings, and on phones the page's main action, the sort and the view menu.
- **One wording and one icon per action:** "New …" opens a form for something new and "Create …" finishes it. "Add …" puts a thing into a list, with a plus; the barcode is for scanning. Also "Open Release" (and Copy, Artist, Holding, Media library), "Bring back", "Retry" ("try again" only in a sentence), "Save", "Settings", "Log" in a row and "Open log" in a message. A token has the Kit's `token` icon, Unlink and Disconnect its `unbind`, and anything that looks for something the magnifier.

### User groups

- **User groups are a table** below Users in Access, with a filter field, sorting and Columns: User group, Members (how many), Collections (which are shared with it) and, on a server with an identity provider, "Group at Authentik". The "…" menu has Rename and Delete User group. There is no Filters button: a server has only a few of them.
- **A User group's page** has Rename and Delete in its header, and the cards Members, From single sign-on and Collections. Members change at once, one at a time, not in an edit form.
- **Where a member comes from** is in the muted line under their name, after the name that the User's choice leaves out: "kim · From Authentik" or "kim · Added here, and from Authentik". For a User added here alone it isn't said, since that's the usual way.
- **New User group** takes the provider's group too, with the page's own field and hint, so that its members are in it from the start.
- **Only an Administrator has these pages,** as with Users: Access isn't in anyone else's menu, and a typed address says who the Administrators are.

### Settings' menu and Users

- **Settings' menu has three groups:** Account (the User's own), Access (an Administrator's: Users, then User groups) and System (the server's, which every User sees). There is no Grants page: Grants are on each Collection's Sharing card.
- **The list is a table,** with a filter field, Filters, sorting and Columns like the other lists: User (the name, with the one that Users' names leaves out and "you" under it), Source, Role, State and Last sign-in, and a "…" menu per row with everything that can be done. A Temporary password that has expired is said in yellow under the Source.
- **The role is written "Administrator",** on these pages and in the sidebar's User menu. On a User's page and in the User menu it is a badge in the accent's colour, which is the Kit's `info` tone. In the Users table's Role column it is regular text, as "User" is.
- **A User's badges** are always in this order: Active (green) or Disabled (yellow), Administrator, You.
- **A User's page** has everything that can be done to one as buttons in its header, and two cards, Details and Collections. Disable and Delete are danger-subtle. Reset password is an ordinary button and its question ends in an ordinary one: it makes a new way in rather than taking one away. Making a User an Administrator, or no longer one, asks first and isn't a danger action either: nothing is lost by it, as with a Collection's owner.
- **A User from the identity provider** has a notice above the cards: what the provider decides, and what an Administrator can still do here.
- **What can't be done stays, disabled, with why:** the last Administrator, an Administrator from the provider's group, one's own password. That's for an Administrator, who could do it otherwise. Nothing leads anyone else here, so the page they'd get is only for an old link or a typed address.

### Sharing with Users and User groups

- **"User" and "User group" are the only words** for someone who uses the server and for several of them: never "person", "people" or "group" alone, in a label, a sentence or an error. So "Add User", "Find a User", "The Users in it". The identity provider's own groups are still "group", with the provider's name: "group at Authentik".
- **Users and User groups share one list** on the Sharing card, and one menu that has Users first and then User groups. The icon, `User` or `Users`, tells them apart in the menu and on the row, and a User group's member count is a muted line under its field.

### Signing in

- **The sign-in page** is one card on the Kit's `StandalonePage`, whichever way in the server has. With both, "Sign in with Authentik" is the primary button, then "or with a password" and the form, whose Sign in is an outline button. With a password only, Sign in is primary and Username has the focus. A provider without a name is "single sign-on".
- **Later steps stay on the same card:** a new title, the username it is for, and "Not kim? Sign in as someone else" under the button.
- **Two-factor's step** is "Enter your code", with one field and Verify. Under them, small and muted, it says that an Administrator can reset two-factor for someone who has lost their phone.
- **A new password is typed twice,** with its one rule under the first field: "At least 12 characters. There are no other rules."
- **A refusal is one danger notice above the button.** A wrong username or password and an expired Temporary password get the same sentence, which covers both.
- **Setting up** says where the Setup code is, under its field: `docker compose logs server`.
- **Usernames are typed in mono,** as passwords and other machine values are.

### The mark and the icons

- **The icon keeps its own colours.** The full-colour mark (silver disc, rainbow glint, orange squares) looks the same whichever accent a User picks, as an app's logo does. Where one colour is wanted, the single-colour mark draws in `currentColor`.
- **Two drawings:** the full one from 40 px up, and a small one (no hub ring, no glint, a bigger notch) for the 20–32 px logo. The favicon is drawn again for 16 and 32 pixels, the same 4+2 on the pixel grid.
- **The mark fills its space:** 78% of the app icon's tile, like macOS 27's own icons; the logos' boxes cut to the drawing.
- **lucide's `Disc3` stays the Ripping icon** and the empty cover's placeholder; it's no longer the logo.

### Security in Settings

- **Settings › Security** has a card for each way in: Password (`KeyRound`), and the identity provider by its name, or "Single sign-on" (`LogIn`), with a green Connected badge. Each card's one action is in its footer.
- **Changing the password** is a dialog that says what it ends (the User's other browsers) and what it doesn't (API tokens and the Mac app). A wrong current password is said under its field.
- **Coming back from the provider:** a toast when it's connected, and otherwise a danger notice in the card, which stays until the User leaves the page.
- **Disconnect** asks first, and says what goes with it: what the provider's groups gave.
- **Two-factor** is a card between the two, with a green On badge or a grey Off. Setting it up is one dialog: the password, then "Step 1 of 2" with the QR code, the key in groups of four and a button that opens an authenticator app on this device, then "Step 2 of 2" with the first code. On a phone the button comes first, and the QR code is folded under the key.
- **Turning it off** asks for the password, and its button is a danger one. An Administrator's Reset two-factor, on a User's page, is an ordinary one, as Reset password is, and its question says to make sure who asks.

### Artists, refused saves and other states

- **Artist page:** the Release page's style, in two equal columns. Name, Variants from MusicBrainz and Links are on the left; Releases and Appears on are on the right, as rows (cover thumbnail, title with the Original beneath, year · label). Appears on lists Releases where a Track credits the Artist but the Release's own credit doesn't, and names each such Track (with the credited name when it differs). On phones, Releases and Appears on come first.
- **Refused Release save:** inline in the section card, never a Dialog. After Reload, each field whose reloaded value differs from where the editor started shows "Theirs: …" in the warning colour under your draft, with a Keep mine / Take theirs toggle. A field both of you changed has no pick until you make one; a field only they changed starts on Take theirs. Save stays disabled until every field is picked. Say "saved elsewhere", not who saved.
- **Add with one source busy:** each source's column (a segment on phones) shows its own state: still asking (skeletons, up to the 14 s of busy retries), busy or timed out (yellow notice), failed (rose). Each has Retry for that source alone, and the other source's results are usable meanwhile.
- **Discogs pushes and condition options:** both go on the Collection's Discogs tab. A "Needs a look" card heads the right column, under Sync, in two groups: Failed (each with why, its attempts and Retry, plus "Retry N failed") and Done with problems (each linking to the fix). "Condition options" is a card under Fields: one row per account option with a grade Select, and a "VG is pushed as" radio group only where several options mean one grade. Options that name their grade are listed read-only. The first import's Needs a look points to it and to running the import again.
- **Locations by Collection:** the line under the Location's name counts every Collection the User can see ("120 in Alex's · 78 in Sam's"), the picked one first. "Copies here" and the tree's counts are totals. The scope notice is neutral (not yellow), names the hidden Collections and their count, and offers Show all Collections.
- **A Collection's owner:** a field in its Collection card, under Default Media library, for the owner and Administrators; everyone else sees the name. It saves with the card. Save then asks "Give Jazz CDs to Alex?", with what Alex can do and what the old owner keeps, and "Change owner". That isn't a danger action: nothing is lost, and the new owner or an Administrator can give it back. A name the new owner has already is said in the card. Someone who can't see it afterwards goes to Collections, with a toast.
- **Not an Administrator:** Shared pages stay readable, with their actions hidden (not disabled) and switches shown as plain facts. One neutral notice per page says only an Administrator can change them, and names the Administrators (needs a list of Administrators from the API). A refused action (403) shows a toast "Only an Administrator can do that". An Administrator gets an "Administrator" badge in the User menu.
- **Suspect Rips:** the "Suspect Rips" button on Ripping goes to Browse filtered on Suspect. There's no separate review queue.

## Tokens

The colours, fonts and Mode come from Kumimono, the UI kit. Its build checks their contrast and how far apart the Accents are; don't restate the values here.

- **Theme config** (`web/src/theme.ts`): the Kit's warm Neutral scale, the Accents orange (the default), teal and violet, Dark until the User chooses a Mode, and Lucide for the Kit's icons. The `kumimono()` plugin in `vite.config.ts` builds it into `kumimono/theme.css` and puts the pre-paint script in `index.html`. A new Accent goes here, and the build fails if it doesn't pass the Kit's checks.
- **No stylesheet of its own:** Discurator's components are Kumimono's, so there are no colour tokens, utilities or classes in `web/src`. `web/index.html` paints the Kit's page colour behind the app.
- **Fonts:** IBM Plex Sans and Mono come with the Kit's stylesheet and IBM Plex Sans JP with `kumimono/fonts/jp.css` (`main.tsx`).

## Components

Kumimono's, for everything. Icons are Lucide's, passed to a Kit component's `icon`: which one means what is under Icons, below.

**Approved patterns built from those components:**

- **Status bar:** the Kit's `StatusBar`. Every running operation, including Rip sessions, Media library scans, transfers and jobs. It's part of the layout at the bottom of the content area, so it never floats over the page.
  - **Collapsed (default):** one summary line. Anything waiting for the User comes first, then the main running task with a mini progress bar, then "+N more", then a "3 running" toggle.
  - **Expanded:** a panel with one row per task: a dot, label and context, progress or a "Waiting for you" badge, and one action.
  - **Idle:** "Nothing running", with a link that says "Jobs".
  - **Phones:** the same line, opening a drawer.

  It's fed by the event stream.
- **Drive card:** a Kumimono `Card` per Drive, two to a row. The header holds the name, and under it the Agent (a link, for an Administrator) with the model and offset in mono. At its right are the state as a `Badge`, with a spinner while something runs, and an Administrator's cog for the Drive's settings. The buttons are at the right of the footer, the main one last. Drives aren't grouped under their Agents.
- **Track grid:** Kumimono's `StatusSquares`, one per Track inside a Drive card: the Track's own Verdict once the Rip is done, and ripped, ripping or still to rip until then. Each square's tooltip has the Track's title and result.
- **Variant field** (VariantField): the Kit's `NamesField`, an Original input, then one row per Variant: a BCP 47 tag `Combobox`, a value and a remove button. "Add Variant" ends the list. A helper line underneath says which form this User will see.
- **Section edit card:** the Kit's `EditCard`, on the Release and Artist pages. A card with Edit in its header. While editing, it takes an Accent border, with Cancel and Save in its footer.
- **Condition badge:** `Badge` `outline` in mono. Grades share one neutral colour; the grade text is the information.

## Icons

**One icon, one meaning.** Every icon the app gives the Kit is in these tables, and each has one meaning there. A new page takes the icon of what it means from here. ESLint refuses one that isn't in a table (`web/eslint.icons.js`), so a new meaning gets a row first: an icon that no row has, and that doesn't look like another's.

- **Where the Kit has a name for it,** in brackets below, use the name (`icon="retry"`) or Lucide's component, whichever reads better. Both count as the same icon. What the Kit draws by itself (a menu's arrow, sorting, a spinner, a notice's own icon) isn't here.
- **"Open …" has the icon of what it opens,** and a plain "Open" has the eye.
- **An empty page has the icon of what will be there,** `SearchX` when filters hide it, and `CircleCheck` when it is good that nothing is there.
- **"Also, on purpose"** has the only exceptions. Don't add to one because it looks close.

### Copies and what they are about

| Icon | Means | Also, on purpose |
| --- | --- | --- |
| `LibraryBig` | Copies, a Copy | |
| `DiscAlbum` | Releases, a Release | Picking the Release or Copy that a disc or a Found album is ("Pick the Copy", "Set Copy"). |
| `MicVocal` | Artists, an Artist | |
| `MapPin` | Locations, a Location, and moving something to one | |
| `MapPinOff` | No Location | |
| `Layers` | Collections, a Collection | |
| `Share2` | Sharing a Collection | |
| `Disc3` | A disc: Ripping, a Drive, a Medium, and a cover that is missing | |
| `FileMusic` | A Rip | |
| `ListMusic` | A tracklist | |
| `StickyNote` | A Release's notes | |
| `FolderTree` | Media libraries, a Media library | |
| `FolderOpen` | A Holding | |
| `FolderSync` | A Mirror | |
| `Folder` | A folder on Discogs | |
| `Database` | What MusicBrainz or Discogs has, and the Snapshots of it | |
| `CircleUser` | A Discogs account | |
| `TableProperties` | A Collection's Discogs fields | |
| `Camera` | The camera, and photos of a Copy | |
| `Image` | A Release's images | |
| `ImageOff` | An image that is missing | |

### Pages, people and machines

| Icon | Means | Also, on purpose |
| --- | --- | --- |
| `ListChecks` | Jobs | |
| `ListTodo` | Bulk jobs | |
| `ArrowLeftRight` | Transfers | |
| `History` | Recent Changes, and the History of one thing | |
| `Settings` (`settings`) | Settings | |
| `ClipboardCheck` | A Collection's Condition options | |
| `SlidersHorizontal` | Settings' Preferences | |
| `Palette` | How the app looks: the theme and the accent | |
| `CalendarDays` | How dates and times read | |
| `Rows3` | Lists, and how many rows they have | The Kit's switch to the List display style has the same. |
| `Languages` | Names and Variants | |
| `ShieldCheck` | Settings' Security page | |
| `KeyRound` | A password | |
| `Smartphone` | Two-factor | |
| `User` | A User | |
| `Users` | User groups | |
| `UserCog` | Only an Administrator can do it | Making a User an Administrator, or no longer one. |
| `UserX` | A disabled User, and Disable | |
| `UserCheck` | An active User, and Enable | |
| `UserRoundCheck` | Giving a Collection to another User | |
| `UserPlus` | Adding an Artist from a credit | Not a User: it is older than the icons for Users. |
| `Server` | Agents, an Agent | |
| `Ticket` (`token`) | An API token, an Agent's token | |
| `TicketX` (`revoke`) | Revoking an API token | |
| `Monitor` | Changed in the web app | |
| `Laptop` | Changed in the Mac app, and its sign-in | |
| `Bot` | The MCP server, and changed through it | |
| `Workflow` | Changed by the server itself | |
| `Info` | Details, and About Discurator | |
| `LogIn` | Signing in, and what comes from the identity provider: single sign-on | |

### States

| Icon | Means | Also, on purpose |
| --- | --- | --- |
| `BadgeCheck` | The Verdict Accurate, beside its word | |
| `BadgeInfo` | The Verdict Secure, beside its word | |
| `BadgeX` | The Verdict Suspect, beside its word | |
| `letter-i` | The Verdict Secure on a badge, a Track's square and a cover | Discurator's own (`verdicts.tsx`): Lucide's `Info` has a circle around it. |
| `CircleCheck` | A good result, and nothing left to do | |
| `CircleAlert` | It ended before it was done | |
| `TriangleAlert` | A warning, such as Tags differ and Paths out of date | |
| `CirclePause` | A Mirror is paused | |
| `CircleArrowUp` | An Agent needs an upgrade | |
| `Clock` | Waiting, behind, or for later | |
| `WifiOff` | Offline | |
| `Unplug` | A Drive that isn't there | |
| `Lock` (`lock`) | You can see this, but not change it | |
| `FolderLock` | Files the Agent can't write | |
| `FileWarning` | Files that couldn't be read, or that keep failing | |
| `FileX` | Files that a Mirror lacks | |
| `Flag` | Things on Discogs that need a look | |
| `Archive` | Kept in a Mirror | |
| `SearchX` | Nothing matches, or no such page | |

### Actions

| Icon | Means | Also, on purpose |
| --- | --- | --- |
| `Plus` (`add`) | New and Add | |
| `ScanBarcode` | Add Copy, and scanning a barcode | |
| `Keyboard` | Typing a barcode | |
| `PencilLine` | Entering a Release by hand | |
| `Flashlight` | The camera's light | |
| `Pencil` (`edit`) | Edit and rename | |
| `TextCursorInput` | Naming files by the library's patterns | |
| `Tags` | Fixing files' tags | |
| `AudioLines` | Writing ReplayGain | |
| `FileCheck` | Verifying files | |
| `Check` (`check`) | Yes: Save, Confirm, Apply, Keep | The Verdict Accurate on a badge, a Track's square and a cover, and a Track that is ripped. |
| `CheckCheck` | All of a source's values, or all of them the same already | |
| `X` (`close`) | No, or close: Cancel, Close, Dismiss, Ignore, None of these | The Verdict Suspect on a badge, a Track's square and a cover: it always has its word or its place in a legend, and can't be clicked. Also a push to Discogs that failed. |
| `Trash2` (`delete`) | Delete, and a library's trash | |
| `Eraser` (`clear`) | Forgetting a Media library that was replaced | Clearing what was picked for Discogs conflicts, which is the Kit's meaning. |
| `Undo2` (`undo`) | Undo, and Bring back | |
| `ArchiveRestore` | Restoring files from a Mirror | |
| `RotateCw` (`retry`) | Do it again: Retry, Reload, Fetch again, Match again, Rip again | |
| `FunnelX` (`reset`) | Reset filters | |
| `ChevronDown` (`chevronDown`) | Show more | |
| `Eye` (`show`) | Open, show, preview and review | |
| `Search` (`search`) | Looking for something | |
| `List` | Listing what was skipped or failed | |
| `Columns2` | Side by side | |
| `ExternalLink` | An image's own page on the web | |
| `FileText` (`log`) | A log | |
| `Link2` (`link`) | A link to MusicBrainz or Discogs, and Suggested links | |
| `Unlink` (`unbind`) | Not linked, Unlink, Disconnect | |
| `CloudDownload` | Fetching from MusicBrainz or Discogs: Pull, Import, Fetch | |
| `Download` (`download`) | Saving a file to one's own computer | |
| `FileDown` | Exporting a Collection | |
| `FileSpreadsheet` | A CSV file | |
| `FileJson` | A JSON file | |
| `RefreshCw` | Keeping in step: syncing with Discogs, and a Mirror with its library | |
| `Umbrella` | What a Mirror protects | |
| `Wrench` | Repairs | |
| `CalendarClock` | A schedule | |
| `GitCompare` | What would change | |
| `Sparkles` | A Fill-in pull | |
| `GitMerge` | Merging Artists | |
| `Copy` (`copy`) | Copying: text, and files to another library | |
| `FolderInput` | Moving files to another library, and what is left behind | |
| `Replace` | Replacing files with a Suspect Rip's | |
| `ArrowUpToLine` | Taking over from a Media library | |
| `ScanSearch` | A Scan of a Media library | |
| `FlaskConical` | A dry run, or a plan | |
| `Play` (`start`) | Start, and Carry on | |
| `CircleStop` (`stop`) | Stop, and what was stopped | |
| `Eject` | Opening a Drive's tray | |
| `ArrowDownToLine` | Closing a Drive's tray | |
| `Star` | Making an image the Front | |
| `MessageSquare` | An image's kind and comment | |
| `ArrowLeft` (`back`) | Back, or earlier | |
| `ArrowRight` (`forward`) | On, or later | |

### By a card's title, and in Settings' menu

An icon before a title helps to find a card. It is the Kit's: `icon` on a `Card`, an `EditCard` or one of the `SettingsSection`s in `web/src/components/settings/nav.tsx`. A screen reader doesn't read it.

- **Where a page or tab has more than one card, every card with a title has an icon.** One that is alone on its page doesn't need any. A card without a title has none, nor has a dialog, a Sheet or a card inside one.
- **A card about something with a place in the sidebar has that icon.** So a list with a card for each Collection has `Layers` on every one.
- **A card whose icon shows a state keeps it:** a Fill-in pull and a Link search. A Drive's card has its state in a badge instead, and no icon.
- **Never take a Verdict's or a state's icon as decoration.** `FileWarning` and `FileX` are on cards about just that.
- **A card's other states have the same icon,** as while it loads, or can't.
- **Every section in Settings' menu has an icon.**
- **A card that the Kit draws by itself takes its icon too:** `PreferencesSection`'s `icons`, and `PreviewLayout`'s `icon`, which its button on phones has as well.

| Where | Cards |
| --- | --- |
| Release | Details `Info`, Artist credit `MicVocal`, Tracklist `ListMusic`, Notes `StickyNote`, Copies `LibraryBig`, Images `Image`, Links `Link2`, MusicBrainz's and Discogs's Snapshots `Database`, Holdings `FolderOpen`, Rename preview `TextCursorInput`, Rips `FileMusic`, Log `FileText` |
| Artist | Name `MicVocal`, Details `Info`, Links `Link2`, MusicBrainz's and Discogs's Snapshots `Database`, Variants from MusicBrainz `Languages`, Releases and Appears on `DiscAlbum` |
| Suggested merges | Each of them `GitMerge` |
| Pull | MusicBrainz and Discogs `Database`, What changes `GitCompare`, the result `DiscAlbum` or `MicVocal` |
| Collections | Each of them `Layers` |
| A Collection's Settings tab | Collection `Layers`, Sharing `Share2` |
| A Collection's Discogs tab | Discogs account `CircleUser`, Sync `RefreshCw`, Fields `TableProperties`, Folders from Locations `MapPin`, Condition options `ClipboardCheck`, What it imports `CloudDownload`, Needs a look `Flag` |
| Media library and Mirror | Its Mirrors `FolderSync`, Keeping in step `RefreshCw`, What it protects `Umbrella`, Latest repairs `Wrench`, Files that keep failing `FileWarning` |
| Taking over | What it lacks `FileX`, What else changes `GitCompare`, Keep it as a Mirror `FolderSync`, Forget it `Eraser` |
| A User in Settings | Details `Info`, Collections `Layers` |
| Security in Settings | Password `KeyRound`, Two-factor `Smartphone`, single sign-on `LogIn` |
| A User group in Settings | Members `Users`, From single sign-on `LogIn`, Collections `Layers` |
| An Agent in Settings | Settings `Settings`, Drives `Disc3`, Media libraries `FolderTree` |
| Preferences in Settings | Appearance `Palette`, Dates and times `CalendarDays`, Lists `Rows3` |
| Names and Variants in Settings | Preferred Variants `Languages`, You'll see `Eye` |
| A Media library in Settings | Media library `FolderTree` (someone who isn't an Administrator has this card alone), Preview `Eye`, Folders and files `TextCursorInput`, Names and covers `Languages`, Copying `RefreshCw`, Trash `Trash2`, Scheduling `CalendarClock` |
| MCP server in Settings | Settings `Settings`, Connecting a client `Bot` |
| Settings' menu | Preferences `SlidersHorizontal`, Names and Variants `Languages`, API tokens `Ticket`, Discogs `CircleUser`, Security `ShieldCheck`, Users `User`, User groups `Users`, Agents and Drives `Server`, Media libraries `FolderTree`, MCP server `Bot` |

## Content rules that bite

- Use the Glossary's terms, every one of them capitalised wherever it is a noun, also inside a value ("No Jobs yet"). `GLOSSARY.md` has the rule and its few exceptions, such as when "the library" is enough, at the top. Never "album" or "CD" for a Release.
- Show names in the User's preferred Variant, with the Original underneath in muted text (or in a Tooltip where space is short). The API resolves it: show each Text's `display.value`, and the Original underneath only when `display.tag` isn't `null`; an Artist credit's `display` is the credit as the User sees it, beside its `original`.
- Write in sentence case, badges too. Buttons start with a verb and name their object ("Move 3 Copies", "Accept 165 Copies").
- Errors say what happened and what to do next.
