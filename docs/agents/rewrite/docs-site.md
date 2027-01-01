# The docs site

The install and admin guide is an mdBook: `docs/book.toml`, with its pages in `docs/guide/` and their order in `docs/guide/SUMMARY.md`. It's written for an admin outside the project, who installs the public image (`ghcr.io/discurator/discurator`) and packages. `deploy/README.md` points at it.

**Building it.** `mdbook serve docs` serves the book on http://localhost:3000 and rebuilds it on every save. `docs/build.sh [<out>]` builds the site as it's published, into `docs/book/` by default (git ignores it):
- the book;
- `api/openapi.json`, the server's checked-in OpenAPI document;
- `api/openapi.html`, the API reference, which the pinned Redocly CLI renders from it through npx.

The site loads nothing from other hosts: `--inlineBundle` puts Redoc's script in the reference's page, and `REDOCLY_TELEMETRY=off` stops that page, and the CLI, from reporting their use to Redocly. Check a new Redocly version for both in a browser's network log.

`SKIP_API_REFERENCE=1` leaves the reference out, so no network is needed. Install mdBook with `brew install mdbook` or `cargo install mdbook`.

**The look** is the website's colours and fonts over mdBook's own templates, none of which is copied, so a new mdBook version brings its own. It's in `docs/theme/`:

| File | What |
|---|---|
| `colours.css` | the colours, each a `light-dark()` pair, and the fonts: the only file to change when the design system's colours do |
| `book.css` | mdBook's CSS variables set to those colours, then its text, code, tables, bar, sidebar, search and print styles |
| `theme.js` | leaves Auto, Light and Dark in the theme menu. Dark is mdBook's Navy underneath |
| `reference.css`, `reference.hbs` | the API reference's: Redoc's CSS variables, and the page template `docs/build.sh` gives the Redocly CLI. A theme chosen in the guide applies there too |
| `favicon.*`, `fonts/fonts.css` | in place of mdBook's: the app's icon, and no Open Sans |

IBM Plex and its licence are in `docs/guide/fonts/`, and the icon beside the name is `docs/guide/mark.svg`: mdBook copies both to the site as they are.

- **Code panels** are dark in both themes, as on the website, by `color-scheme: dark` alone. Printing sets `color-scheme: light` the same way.
- **Which mdBook:** CI takes the newest release, and the build that's published takes Alpine's package. Both were 0.5.4 when this was made, and it was also checked on 0.5.0 and 0.4.52. `book.css` names mdBook's parts by class, since 0.5 changed their ids.
- **A new Redocly version** can rename Redoc's variables, which then fall back to its own colours without an error: look at the reference in both themes.
- **After a change,** look at a page with code, one with a table, one with a picture, the search results, the 404 page, print and the API reference, in both themes and at phone width. Text needs a contrast of at least 4.5:1.

**Checks.** `scripts/tests/test_docs_site.py` checks that `SUMMARY.md` lists every page once, and that every relative link resolves, which mdBook doesn't check. CI builds the site with `docs/build.sh` on every pull request.

**Publishing.** The site is https://docs.discurator.org. The project hosts it itself, and it describes the newest release: it's built from that release's tree.

**Screenshots**. The guide has pictures of the web app in `docs/guide/images/`, taken by a script from a debug server on a fresh database, most of them with the demo (`crates/server/tests/fixtures/demo/README.md`), so they can be taken again whenever the UI changes:

```bash
DATABASE_URL=postgres://discurator:discurator@127.0.0.1:55432/discurator web/guide-shots/take.sh
```

- **What it does.** `web/demo/with-server.sh` makes a database of its own on `DATABASE_URL`'s server (`SHOTS_DATABASE`, `discurator_shots` by default), builds and starts the debug server with the dev sign-in on `SHOTS_SERVER_PORT` (18490), builds the web app and loads the demo's seed. Playwright then runs with `web/guide-shots.config.ts`, which serves the app with `vite preview` on `SHOTS_WEB_PORT` (4190): first `web/demo/load.setup.ts`, which adds the demo's covers, Rips and Holdings, then `web/guide-shots/guide.spec.ts`. At the end the server is stopped and the database dropped. Then it does the same with an empty database, for `web/guide-shots/new-server.spec.ts`: the first User with the Setup code from the server's log, the Users page, and two-factor. It needs `psql`; the dev database's container has one (`docker exec -i discurator-dev-pg psql …`) when the machine hasn't.
- **Dark Mode**, in both of the site's themes. Dark is the Mode with the most design work, and what the site's own dark theme and the website lead with. On the light theme each picture is a dark panel, as the code panels are, inside the border `book.css` draws. The theme is the User's own preference, so `prefer(page, "dark")` sets it on the server.
- **Codes in a picture.** The Setup code, and two-factor's QR code and key, are real ones of that throwaway server, which is gone when the script ends. Never take them from another server.
- **The pictures.** 1280 × 800, one test per chapter, each saving the files its chapter's image links name. Only the demo's invented household and what the spec does itself (a Rip in progress, a Release's notes): nothing asks MusicBrainz or Discogs, so every run shows the same things (times and small rendering differences aside, so files change a little on each run), and never anyone's real collection. Each image link has alt text saying what the picture shows.
- **Credits.** The covers' licences ask for credit, which `docs/guide/credits.md` gives for every release in the demo. A release added to the demo is added there too: `scripts/tests/test_docs_site.py` checks it.
- **A new picture** is a step in the chapter's test, `shot(page, "<name>")` once the page shows what it should (wait for its text, never `networkidle`: the live event stream never idles), and a `![…](../images/<name>.png)` in the chapter. Run the script, look at the pictures, and commit them with the change.

**Keeping it true.** A change to what an admin does, sees or sets changes the guide in the same PR:
- a setting in `deploy/env.example` or `compose.yaml`;
- a command, or what the Agent's package installs;
- a log message the guide quotes.

`docs/guide/api/index.md` states the API's rules (`openapi.md`, The contract): change it with them.
