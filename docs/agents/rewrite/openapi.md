# OpenAPI

The REST API is described by an OpenAPI document generated from the code. The web app's TypeScript client and the Mac app's Swift client are generated from it, so it is the API's contract. It has the server's version: there is one API at a time, with no `/v1` in its paths, because keeping two working would double the routes and the tests for a handful of clients.

- Every route is documented: annotate the handler with `#[utoipa::path(...)]` (method, path, `tag`, every response with its status, description and `body`) and register it with `.routes(routes!(handler))`, never plain `.route()`. The doc comment's first line becomes the operation's summary, the rest its description.
- The handler's name is its operationId, which must be unique across the whole API, ignoring case and underscores: name a handler after its area, not just its action (`get_musicbrainz_release`, `list_discogs_folders`, not `get_release`, `list_folders`). The web client's generator names its functions after the ids and numbers clashing ones by their place in the document (`getRelease3`), so a new route could quietly point a caller at another operation. `tests/openapi.rs` fails on a clash.
- Request and response types derive `utoipa::ToSchema` next to `Serialize`/`Deserialize`. Field doc comments become the schema's descriptions. Give schemas names that stay unique across the whole API (`HealthStatus`, not `Status`), since they all share one namespace. utoipa names a schema after its type and keeps only one of two that share a name, so `tests/openapi.rs::schema_names_are_unique` fails on a clash and names the handler on each side; rename one with `#[schema(as = …)]`. It sees only what `routes!` recorded, so register routes with `crate::openapi::routes!` (imported as `use crate::openapi::routes;`), never `utoipa_axum::routes!`: the test also fails on a schema in the document that nothing recorded.
- Error responses are `ApiError` bodies (`error::ErrorBody`, `{code, message}`). A new `ApiError` variant gets a new `ErrorCode`, which the spec lists. Document the error statuses a route can return with `body = ErrorBody`.
- Schemas no single route owns, and the tags, are listed in `openapi.rs`. So is the type of every query parameter (a sort key, an enum to filter by), which utoipa refers to but doesn't collect: list it there, or inline it with `#[param(inline)]`. `every_reference_is_defined` fails on one that is missing.
- After changing a route or a type it uses, regenerate the checked-in document and commit it with the change:

  ```bash
  cargo run -p discurator-server -- openapi > crates/server/openapi.json
  ```

  `cargo test` fails while `crates/server/openapi.json` differs from what the code generates (`tests/openapi.rs`, which names the first line that differs), and so does CI's `rust` job, which runs the check only as part of the tests. The running server serves the same document at `/openapi.json`.
- Then regenerate the web app's client from it (`npm --prefix web run generate`) and commit that too; CI fails while `web/src/client/` is stale (`docs/agents/web.md`).
- When merging `dev` conflicts in either, regenerate rather than merge them.

## The contract

Other clients are built against a released server's document, not `dev`'s, so a change has to keep working for a client built against any earlier release of the same major.

- **Additive only,** unless the PR closes a `kind/breaking` issue: a new endpoint, optional request field or parameter, response field, response enum value or capability. These are breaking:
  - a new required request field or parameter, or an optional one made required;
  - a removed or renamed endpoint, field, parameter or enum value;
  - a changed type or format, or a field that may now be null;
  - a response that stops sending an optional field, which a client may rely on;
  - a narrowed request enum or range, so that a value the API took before is refused;
  - a changed meaning: a field that counts something else, a default that changes, or another status for the same request.

  A client's part is to ignore a field it doesn't know, and to take an enum value it doesn't know as "something else": that's what makes a new one additive. The project's own CI compares the document with the last release's and fails a breaking change. It can't see a changed meaning, so look for one in review.
- **Deprecate before removing.** Mark the handler or field `#[deprecated]`, which utoipa writes as `deprecated: true`, and say in its doc comment what to use instead. It keeps working until the next major, and the release notes say so.
- **A new feature adds its capability** to `GET /api/version` in the same PR: a snake_case name of the feature in the glossary's language (`suggested_links`, `running_rip_log`), never a version or an endpoint, so a client can gate on it. Once released, a capability stays for the rest of the major. Add one for something a client would show or hide: a new area or action, not a new field on something it already has. To add one, append a `Capability` to `capabilities.rs`'s `CAPABILITIES`, with the release it comes in and its evidence: an operation, an operation's parameter, a schema's property or an enum's value that the feature brought. Then add a line to `routes/version.rs`'s list in the `ServerVersion::capabilities` doc comment, which is what clients read in the document. `tests/openapi.rs::capabilities_match_the_features_present` fails if the evidence isn't in the document, or if the two lists differ.
