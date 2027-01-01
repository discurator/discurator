# Text fields (Original and Variants)

A displayable name or title (Artist name; Release, Medium and Track title; and any like them) is a `text::Text`, not a plain string: an Original plus any number of Variants, each with a BCP 47 `Tag`. The module docs in `crates/server/src/text/` describe the rules. To give an entity such a field:

- **Schema.** The column references the shared `texts` table and nobody else may share it. The trigger deletes the texts when the row is deleted or repointed:

  ```sql
  CREATE TABLE media (
      ...
      title_id bigint UNIQUE REFERENCES texts,  -- NOT NULL when the field is required
      ...
  );
  CREATE TRIGGER media_delete_texts
      AFTER DELETE OR UPDATE OF title_id ON media
      FOR EACH ROW EXECUTE FUNCTION delete_owned_texts('title_id');
  ```

  List every text column of the table in one trigger.
- **Writes.** Inside the entity's transaction, `text::store::insert` returns the `TextId` to put in the column, and `text::store::replace` overwrites the text in place on update.
- **Reads.** Collect the ids of everything you return and fetch them with one `text::store::load_many`, not one query per row.
- **API.** Put `Text` (or `Option<Text>`) straight into request and response types. It serialises as `{"original": "…", "variants": [{"tag": "…", "value": "…"}], "display": {"value": "…", "tag": "…" | null}}` and validates while it deserialises, ignoring `display`, so a response's Text can be sent back as it is. The API never exposes `TextId`.
- **Which form to show.** Use `Text::resolve` with a `Preferences` list. Don't pick a Variant by hand.
- **Display preferences.** Each User has a preference list, `users.display_variants` (`users.rs`), shown on `GET /api/me` as `preferences.display_variants` and changed with `PATCH /api/me/preferences` (`{"display_variants": ["ja-Latn", "*-Latn"]}`; a field left out stays, `[]` is the Original). It is checked like any `Preferences` (registry tags or `*-` ranges, no duplicates, nothing after `original`), at most 20 entries; a 400 says what is wrong. The same `PATCH` changes `list_views` (`users.list_views`, jsonb; `users::ListViews`): how the User likes each list (`copies`, `releases`, `artists`, `locations`, `jobs`, `bulk_jobs`, `transfers`, `holdings`, `users`, `user_groups`, `recent_changes`, `suggested_copies`, `suggested_links`, `found_albums`): its `page_size` (1 to 200), its table's `hidden_columns` (the web app's column ids; left out, the list's own, while an empty list, every column, is kept and returned), its `sort` (a name) and `order`, its `view` (`table` or `covers`) and its `filters` (`{version, values}`, the client's own filter values by name, at most 50 and 8 KiB, which the server checks only for size). An update (`ListViewsUpdate`) changes each list field by field, under the User's row lock: a field given replaces that field, `null` puts a field or a whole list back as it comes, and the rest stays, so two tabs saving different fields don't undo each other. A stored field that no longer reads is dropped with a warning, keeping the list's other fields. A new list is a field on `ListViews` and `ListViewsUpdate`, and a new field one on `ListView` and `ListViewUpdate`. The User's theme, times, time zone, locales and general rows per page are in `users-and-tokens.md`, Preferences. The same `PATCH` changes `accent` (`users.accent`, text; `users::Accent`): the web app's accent colour, `orange` (the default), `teal` or `violet`. A stored accent the server no longer offers reads as `orange`, with a warning. A new accent is a variant of `Accent` and a block in `web/src/index.css` (`docs/agents/web-design.md`, Accents).
- **`display` in responses.** Every Text in every response carries `display`, the form the signed-in User's list picks, with its tag (`null` for the Original); every Artist credit carries `display`, its entries resolved one by one and joined with their joining phrases (an Artist without the preferred Variant shows its next form, the others theirs). The Original and every Variant are always there too. Nothing in a handler does this: `text::display` keeps the User's list for the request (a layer in `lib.rs` makes room, the `User` extractor fills it), and `Text`'s and `ArtistCredit`'s `Serialize` read it while `Json` builds the body. So a new response type gets it by holding a `Text`; a handler that takes no `User` (an Agent's) shows the Original; and anything serialised outside the request (a streamed body, a stored document) shows the Original too. To serialise as a User would see it, as in a test, wrap it in `text::display::with(&preferences, || …)`.
- **Previewing.** `POST /api/texts/preview` (`routes/texts.rs`) takes a Text and answers it as a response would show it once saved, with `display`, storing nothing. Editors use it to say which form an unsaved draft would show, since clients don't resolve preferences.
- **The OpenAPI document** marks `display` read-only, so the web client's request bodies use `TextWritable` (and `…InputWritable`), which has no `display`.
