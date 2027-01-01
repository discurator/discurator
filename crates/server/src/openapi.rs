//! The API's OpenAPI document (ADR 0002): the contract the web app's and
//! native clients' generated code is built from.
//!
//! Each route module documents its handlers with `#[utoipa::path]` and
//! registers them through [`routes!`], so a route can't be served without
//! appearing here. The document is checked in at
//! `crates/server/openapi.json` (`discurator-server openapi` writes it), and
//! CI fails when that file is stale.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};

use utoipa::{
    Modify, OpenApi,
    openapi::{
        RefOr,
        schema::Schema,
        security::{ApiKey, ApiKeyValue, Http, HttpAuthScheme, SecurityScheme},
    },
};

use crate::{
    artist_credits::{ArtistCredit, ArtistCreditInput},
    artist_list::{ArtistSort, Credited},
    auth::session,
    error::ErrorBody,
    following::restorable::RestorableSort,
    holdings::list::HoldingSort,
    listing::{ArtistRole, CopySort, Order, ReleaseSort},
    routes::images::ImportSource,
    scans::albums::FoundAlbumSort,
    suggested_copies::Sort as SuggestedCopySort,
    suggested_links::SuggestedLinkSort,
    text::{Preferences, Text},
    work_filters::StartedBy,
};

/// What the route modules don't say themselves: the document's metadata and
/// the schemas no single route owns.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Discurator",
        // The contract's version, not the server's: a release doesn't change
        // the document unless the API changed.
        version = "1",
        description = "The Discurator server's REST API.\n\n\
            Every error response (4xx and 5xx) has an `ApiError` body.",
    ),
    tags(
        (name = "health", description = "Whether the server is up, its version, and what it can do."),
        (name = "auth", description = "Signing in through the OIDC provider, and out."),
        (name = "users", description = "The Users, their User groups and their personal API tokens."),
        (name = "events", description = "Live updates, as server-sent events."),
        (name = "agents", description = "The Agents on the ripping and library machines, and their tokens."),
        (name = "drives", description = "The optical drives the Agents report, and their read offsets."),
        (name = "media_libraries", description = "Media libraries: trees of audio files on the Agents' machines, and how they name things."),
        (name = "bulk_jobs", description = "Bulk jobs: one action on many Holdings of a Media library, surveyed and planned as a dry run, then executed as one job per Holding."),
        (name = "transfers", description = "Transfers: copying and moving Holdings between Media libraries, on one Agent or relayed between Agents through the server's spool."),
        (name = "scans", description = "Scans of Media libraries: reconciling them with the disk, and reviewing the Found albums they find."),
        (name = "jobs", description = "Plans of file operations in Media libraries, carried out by their Agents."),
        (name = "artists", description = "Artists, and the Artist credits Releases and Tracks are credited to."),
        (name = "suggested-links", description = "Link searches, which find Releases' missing MusicBrainz or Discogs release in the background, and the Suggested links they find, to link or dismiss."),
        (name = "fill-in-pull", description = "The Fill-in pull, which fills chosen empty fields of many Releases or Artists from their Snapshots in the background."),
        (name = "texts", description = "Names and titles: which form of one the signed-in User is shown."),
        (name = "releases", description = "Releases, with their Media and Tracks, and the snapshots of what MusicBrainz and Discogs said about them."),
        (name = "collections", description = "The Collections Users own, and their links to Discogs accounts."),
        (name = "copies", description = "The Copies in Collections, with their Discs and conditions."),
        (name = "export", description = "The catalogue as JSON or CSV, to download."),
        (name = "add", description = "Adding Copies: looking a barcode up in Discurator, MusicBrainz and Discogs, and adding a Copy of what was picked, with its Release."),
        (name = "rips", description = "The Rips Agents made of Discs, with their Verdicts and logs."),
        (name = "rip-sessions", description = "The discs in the Drives, and ripping them: one Rip session per Drive at a time."),
        (name = "holdings", description = "The files of Releases in Media libraries, and finishing staged Rips into them."),
        (name = "locations", description = "The tree of Locations Copies are kept in, shared by every Collection."),
        (name = "musicbrainz", description = "Searching MusicBrainz, and looking up its releases and disc IDs."),
        (name = "discogs", description = "Searching Discogs, and looking up its releases."),
        (name = "images", description = "Release images: uploading them, importing them from the Cover Art Archive and Discogs, and their files and thumbnails."),
        (name = "pull", description = "Creating Releases from MusicBrainz or Discogs, and pulling their fields into a Release."),
        (name = "history", description = "The edit history: who changed what in Releases, Artists, Copies, Collections, Locations and Media libraries, and undoing it."),
        (name = "settings", description = "The server's settings, which an Administrator changes for everyone: whether the MCP server answers."),
    ),
    components(schemas(
        ErrorBody, Text, Preferences, ArtistCreditInput, ArtistCredit, ReleaseSort, CopySort, Order, ArtistRole,
        ImportSource, ArtistSort, Credited, HoldingSort,
        RestorableSort, SuggestedCopySort, StartedBy, SuggestedLinkSort, FoundAlbumSort,
    )),
    modifiers(&SessionCookie, &PersonalTokenScheme, &AgentToken),
)]
struct ApiDoc;

/// The `session` security scheme: the cookie `/api/auth/callback` sets.
struct SessionCookie;

impl Modify for SessionCookie {
    fn modify(&self, spec: &mut utoipa::openapi::OpenApi) {
        let mut scheme = ApiKeyValue::new(session::COOKIE);
        scheme.description = Some(
            "The session cookie, set by signing in (`/api/auth/login`). Browsers send it \
             themselves."
                .to_owned(),
        );
        spec.components
            .get_or_insert_with(Default::default)
            .add_security_scheme("session", SecurityScheme::ApiKey(ApiKey::Cookie(scheme)));
    }
}

/// The `agent_token` security scheme: an Agent's token as a bearer token.
struct AgentToken;

impl Modify for AgentToken {
    fn modify(&self, spec: &mut utoipa::openapi::OpenApi) {
        let mut scheme = Http::new(HttpAuthScheme::Bearer);
        scheme.description = Some(
            "An Agent's token (`dsa_…`), from registering the Agent or regenerating its token."
                .to_owned(),
        );
        spec.components
            .get_or_insert_with(Default::default)
            .add_security_scheme("agent_token", SecurityScheme::Http(scheme));
    }
}

/// The `personal_token` security scheme: a User's personal API token, or a
/// Device token, as a bearer token. Every route that takes the signed-in User takes one in place
/// of the session, except making tokens (`tests/openapi.rs` checks this).
struct PersonalTokenScheme;

impl Modify for PersonalTokenScheme {
    fn modify(&self, spec: &mut utoipa::openapi::OpenApi) {
        let mut scheme = Http::new(HttpAuthScheme::Bearer);
        scheme.description = Some(
            "A User's personal API token (`dsp_…`), from `POST /api/me/tokens`, or a native \
             app's Device token (`dsd_…`), from signing in to it (`/api/auth/device/start`). It \
             acts as that User."
                .to_owned(),
        );
        spec.components
            .get_or_insert_with(Default::default)
            .add_security_scheme("personal_token", SecurityScheme::Http(scheme));
    }
}

/// The document's metadata, before the routes add their paths.
pub(crate) fn base() -> utoipa::openapi::OpenApi {
    let mut spec = ApiDoc::openapi();
    // utoipa fills it from Cargo.toml's (unset) `license`, as an empty name.
    spec.info.license = None;
    if let Some(components) = &spec.components {
        let schemas: Vec<_> = components.schemas.clone().into_iter().collect();
        SCHEMAS.record(&schemas, concat!(module_path!(), "::ApiDoc"));
    }
    spec
}

/// `utoipa_axum::routes!`, which registers handlers on an `OpenApiRouter`,
/// that also records the schemas each handler publishes in [`SCHEMAS`].
///
/// utoipa names a schema after its type, and when two types share a name the
/// document keeps whichever came last, silently (#201). Register every route
/// with this one: [`Schemas::problems`] also fails on a schema in the
/// document that nothing recorded.
macro_rules! routes {
    ($($handler:ident),+ $(,)?) => {{
        $(
            let schemas = {
                let mut schemas = Vec::new();
                utoipa_axum::routes!(@path [schemas(&mut schemas)] of $handler);
                schemas
            };
            $crate::openapi::SCHEMAS.record(
                &schemas,
                concat!(module_path!(), "::", stringify!($handler)),
            );
        )+
        utoipa_axum::routes!($($handler),+)
    }};
}
pub(crate) use routes;

/// Every schema the document has been given, so far in this process.
pub(crate) static SCHEMAS: Schemas = Schemas::new();

/// The schemas handed to the document by name, with who handed each in
/// first, and the names two different schemas were handed in under.
pub(crate) struct Schemas(Mutex<SchemasSeen>);

#[derive(Default)]
struct SchemasSeen {
    /// Each name's schema as JSON, and the handler (or `ApiDoc`) it came from.
    by_name: BTreeMap<String, (String, &'static str)>,
    /// The names that clash, each with what to say about it.
    clashes: BTreeSet<(String, String)>,
}

impl Schemas {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(SchemasSeen {
            by_name: BTreeMap::new(),
            clashes: BTreeSet::new(),
        }))
    }

    /// Notes that `by` publishes `schemas`. A name already published with
    /// another schema is a clash.
    pub(crate) fn record(&self, schemas: &[(String, RefOr<Schema>)], by: &'static str) {
        let mut seen = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (name, schema) in schemas {
            let json = serde_json::to_string(schema).expect("a schema always serializes");
            match seen.by_name.get(name) {
                None => {
                    seen.by_name.insert(name.clone(), (json, by));
                }
                Some((first, _)) if *first == json => {}
                Some((first, first_by)) => {
                    let clash = format!(
                        "`{name}` is published by `{first_by}` as {} and by `{by}` as {}",
                        abridged(first),
                        abridged(&json),
                    );
                    seen.clashes.insert((name.clone(), clash));
                }
            }
        }
    }

    /// Every clash so far, and every schema in `spec` that wasn't recorded
    /// as it is there (a route registered with `utoipa_axum::routes!`
    /// itself), one line each.
    pub(crate) fn problems(&self, spec: &utoipa::openapi::OpenApi) -> Vec<String> {
        let seen = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut problems: Vec<String> = seen.clashes.iter().map(|(_, c)| c.clone()).collect();
        let documented = spec.components.iter().flat_map(|c| &c.schemas);
        for (name, schema) in documented {
            let json = serde_json::to_string(schema).expect("a schema always serializes");
            let unrecorded = match seen.by_name.get(name) {
                None => true,
                // With a clash, the document holds one of the two.
                Some((recorded, _)) => {
                    *recorded != json && !seen.clashes.iter().any(|(n, _)| n == name)
                }
            };
            if unrecorded {
                problems.push(format!(
                    "`{name}` is in the document as {}, but no route registered with \
                     `openapi::routes!` publishes it so",
                    abridged(&json)
                ));
            }
        }
        problems
    }
}

/// `json` cut short enough to read in a test failure.
fn abridged(json: &str) -> String {
    const MAX: usize = 300;
    match json.char_indices().nth(MAX) {
        Some((at, _)) => format!("{}…", &json[..at]),
        None => json.to_owned(),
    }
}

/// `spec` as the checked-in file has it: pretty-printed, ending in a newline.
pub(crate) fn to_json(spec: &utoipa::openapi::OpenApi) -> String {
    let mut json = spec
        .to_pretty_json()
        .expect("an OpenAPI document always serializes");
    json.push('\n');
    json
}

#[cfg(test)]
mod tests {
    use utoipa::ToSchema;

    use super::*;

    mod images {
        /// Why an image wasn't imported.
        #[derive(utoipa::ToSchema)]
        #[serde(rename_all = "snake_case")]
        #[allow(dead_code)]
        pub enum SkipReason {
            AlreadyThere,
            Failed,
        }
    }

    mod aliases {
        /// Why an alias wasn't offered.
        #[derive(utoipa::ToSchema)]
        #[serde(rename_all = "snake_case")]
        #[allow(dead_code)]
        pub enum SkipReason {
            Original,
            Present,
        }
    }

    fn schemas_of<T: ToSchema>() -> Vec<(String, RefOr<Schema>)> {
        let mut schemas = vec![(T::name().into_owned(), T::schema())];
        T::schemas(&mut schemas);
        schemas
    }

    #[test]
    fn two_types_with_one_name_clash() {
        let seen = Schemas::new();
        seen.record(&schemas_of::<images::SkipReason>(), "import_images");
        seen.record(&schemas_of::<images::SkipReason>(), "import_image");
        let none = utoipa::openapi::OpenApi::default();
        assert!(
            seen.problems(&none).is_empty(),
            "one type published twice isn't a clash"
        );

        seen.record(&schemas_of::<aliases::SkipReason>(), "offer_aliases");
        let clashes = seen.problems(&none);
        assert_eq!(clashes.len(), 1, "{clashes:?}");
        for part in [
            "`SkipReason`",
            "`import_images`",
            "already_there",
            "`offer_aliases`",
            "original",
        ] {
            assert!(
                clashes[0].contains(part),
                "{part} missing from {}",
                clashes[0]
            );
        }
    }

    #[test]
    fn a_schema_nobody_recorded_is_a_problem() {
        let seen = Schemas::new();
        let mut spec = utoipa::openapi::OpenApi::default();
        spec.components = Some(
            utoipa::openapi::ComponentsBuilder::new()
                .schemas_from_iter(schemas_of::<images::SkipReason>())
                .build(),
        );
        let problems = seen.problems(&spec);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("`SkipReason`"), "{}", problems[0]);

        seen.record(&schemas_of::<aliases::SkipReason>(), "offer_aliases");
        let problems = seen.problems(&spec);
        assert_eq!(problems.len(), 1, "another type of that name: {problems:?}");

        let seen = Schemas::new();
        seen.record(&schemas_of::<images::SkipReason>(), "import_images");
        assert!(seen.problems(&spec).is_empty());
    }

    #[test]
    fn long_schemas_are_abridged() {
        assert_eq!(abridged("abc"), "abc");
        let long = "é".repeat(400);
        assert_eq!(abridged(&long).chars().count(), 301);
    }
}
