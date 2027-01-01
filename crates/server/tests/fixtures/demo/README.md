# The demo

A small catalogue to take screenshots of: 24 real releases published under Creative Commons licences, in the CD collections of an invented household (Aino, Mika and Juno), with a Media library, Rips of every Verdict, Holdings and a Scan. Nothing in it is anyone's own collection.

| File | What |
|---|---|
| `seed.sql` | the Users, Collections, Locations, Releases, Copies and Discs. It loads into a migrated database, instead of `../seed.sql` or beside it |
| `covers/` | each Release's cover, at most 640 pixels wide |
| `credits.json` | each cover's credit: who made it (where its source says), its licence, the page that states the licence, and what we changed |
| `dates.sql` | dates the Rips and Holdings by their Copies; the loader runs it last |

**Loading it.** `seed.sql` alone has no covers, Rips or Holdings: `web/demo/load.setup.ts` adds them through a running server, with an Agent of its own (`web/demo/agent.ts`) whose disk is a list in memory. `web/demo/with-server.sh` starts a server on a fresh database with a seed, runs a command against it, and takes both away again. Nothing asks MusicBrainz or Discogs.

**Licences.** The covers aren't under this repository's licence. Each is under the one `credits.json` gives (CC BY, CC BY-SA or CC0), which its source page states for the release; a cover under CC BY-SA stays under it, our copy included. The catalogue data is MusicBrainz's core data (CC0). A picture that shows a cover credits it: the release, the artist, whoever made the cover, the licence, and the change where it was cropped.

**Adding a release.** Take its licence from the page that publishes it, never from a search result, and leave out NC and ND. Add it to `seed.sql`, `covers/` and `credits.json`: `tests/demo.rs` checks that the three agree.
