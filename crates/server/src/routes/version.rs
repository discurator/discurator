//! `GET /api/version`: the server's version, the API's, and the
//! Capabilities a client may gate on (ADR 0016, `crate::capabilities`).

use crate::openapi::routes;
use axum::Json;
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::AppState;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(get_api_version))
}

/// The server's version and what it can do.
#[derive(Serialize, ToSchema)]
pub struct ServerVersion {
    /// The server's version, as `/healthz` reports it: a CI build's has its
    /// commit count and hash.
    #[schema(example = "1.6.0-dev.1024+g9b00383")]
    version: &'static str,
    /// The API's version, which is the server's workspace version, without
    /// a build's commit count and hash. Within a major, the API only grows
    /// (ADR 0016).
    #[schema(example = "1.6.0")]
    api_version: &'static str,
    /// The features of this server a client may check for before using
    /// them, by stable names. A name, once listed, stays for the rest of the
    /// major. A client ignores a name it doesn't know. The names so far,
    /// with the release that brought each:
    ///
    /// - `collection_sharing` (1.1.0): a Collection's sharing.
    /// - `copy_photos` (1.1.0): Photos of a Copy.
    /// - `discogs_connection` (1.1.0): connecting a Discogs account with OAuth.
    /// - `discogs_folders_from_locations` (1.1.0): Discogs folders from Locations.
    /// - `artist_merges` (1.1.0): merging one Artist into another.
    /// - `suggested_merges` (1.1.0): Suggested merges of Artists.
    /// - `mcp_server` (1.2.0): the MCP server, and its setting.
    /// - `token_scopes` (1.2.0): Token scopes and Read-only tokens.
    /// - `apple_music_artwork` (1.2.0): Release images from Apple Music.
    /// - `drive_offsets` (1.2.0): fetching AccurateRip's drive offset list.
    /// - `media_libraries` (1.3.0): Media libraries and their Holdings.
    /// - `scans` (1.3.0): Scans of a Media library, and Scan review.
    /// - `bulk_jobs` (1.3.0): Bulk jobs.
    /// - `transfers` (1.3.0): copying and moving Holdings between libraries.
    /// - `imported_rips` (1.3.0): Imported Rips, and checking them.
    /// - `digital_copies` (1.3.0): Digital Copies.
    /// - `edit_history` (1.3.0): the edit history, and undoing a Change set.
    /// - `musicbrainz_ids` (1.4.0): a Release's and its Tracks' MusicBrainz IDs.
    /// - `missing_discs` (1.4.0): a Disc marked missing.
    /// - `device_sign_in` (1.4.0): an app's sign-in, for a Device token.
    /// - `suggested_links` (1.5.0): Link searches and Suggested links.
    /// - `scheduled_scans` (1.5.0): a Media library's Scan schedule.
    /// - `scheduled_verifies` (1.5.0): a Media library's verify schedule.
    /// - `undo_deletions` (1.5.0): undoing a deletion, and an Artist Merge.
    /// - `snapshot_deletion` (1.5.0): deleting a snapshot of a Release's source.
    /// - `running_rip_log` (1.5.0): a running Rip's log so far, and its read
    ///   errors.
    /// - `label_lists` (1.6.0): a Release's Labels, every label and
    ///   catalogue number, and pulling them.
    /// - `genre_lists` (1.6.0): a Release's Genres, with Discogs' styles, and
    ///   pulling them.
    /// - `packaging` (1.6.0): a Release's Packaging and what it comes with,
    ///   and the Sleeve type it suggests for a Copy.
    /// - `release_status` (1.6.0): a Release's release status.
    /// - `combined_pull` (1.6.0): a Pull picking each field from MusicBrainz or
    ///   Discogs, and combining lists.
    /// - `artist_details` (1.6.0): an Artist's type, area, country, dates and
    ///   disambiguation, and its Snapshots.
    /// - `artist_pull` (1.6.0): pulling an Artist's details from its sources.
    /// - `fill_in_pull` (1.6.0): filling empty fields of many Releases or
    ///   Artists from their Snapshots at once, in the background.
    /// - `missing_parts` (1.6.0): a Copy's Missing parts, an obi or a
    ///   slipcase its Release comes with.
    /// - `pressing_details` (1.6.0): Discs' Pressing details, beside the
    ///   Discogs release's identifiers.
    /// - `isrcs` (1.6.0): Tracks' ISRCs, and pulling them from MusicBrainz.
    /// - `original_date` (1.6.0): a Release's Original date.
    /// - `metadata_list_filters` (1.6.0): the Release and Copy lists' filters
    ///   by Packaging, release status and Comes with, sorting by Original
    ///   date and Packaging, and their counts in the Release summary.
    /// - `combined_pull_failed_sources` (1.6.0): a Pull's comparison that goes
    ///   on with the source that answered, and says which didn't and why.
    /// - `artist_pull_failed_sources` (1.6.0): an Artist's Pull comparison
    ///   that goes on with the source that answered, and says which didn't
    ///   and why.
    /// - `found_album_rematch` (1.7.0): matching again all of a Media
    ///   library's Found albums that wait for review, or some, at once.
    /// - `automatic_job_failures` (1.7.0): the jobs list's `automatic` and
    ///   `superseded` filters, for the jobs the server made by itself that
    ///   failed and still matter.
    /// - `unwritable_files` (1.7.0): whether the Agent could rewrite, move
    ///   and trash each of a Holding's and a Found album's files, as the
    ///   last Scan found; a library's count of Holdings with files it can't
    ///   write, and the Holdings list's filter by them.
    /// - `mirrors` (1.9.0): Media libraries that follow another, kept the same
    ///   by the server, how far behind they are, what each of their
    ///   Holdings waits for, what needs an Administrator, what they repaired,
    ///   the speed and hours their files are copied at, the dry run before one
    ///   starts on a folder that has files already, and taking over from a
    ///   source library that is lost.
    /// - `mirror_restores` (1.9.0): what a library's Mirror has that it no
    ///   longer has, or has damaged, and putting that back, as a bulk job of
    ///   the action `restore`.
    /// - `user_preferences` (1.9.0): a User's theme, times, time zone,
    ///   locales and rows per page, kept with their other preferences.
    /// - `media_library_deletion` (1.9.0): deleting a Media library that has
    ///   Holdings, which the server forgets with it, and what is in the way
    ///   of that.
    /// - `password_sign_in` (1.10.0): signing in with a username and password,
    ///   changing one's own, and setting up a new server with its Setup code.
    /// - `user_groups` (1.10.0): User groups, and grants for them on a
    ///   Collection.
    /// - `user_group_provider_members` (1.10.0): User groups that take
    ///   members from the identity provider's groups.
    /// - `manage_users` (1.10.0): an Administrator adding, changing, disabling
    ///   and deleting Users and giving them passwords, and a User changing
    ///   their own name and email address.
    /// - `connect_identity_provider` (1.10.0): a User with a password
    ///   connecting their identity at the identity provider, and
    ///   disconnecting it.
    /// - `user_names` (1.10.0): a User's username wherever their name is given,
    ///   and the preference for naming Users by full name, username or both.
    /// - `two_factor` (1.10.0): a code from an authenticator app after the
    ///   password: setting it up, signing in with it, and an Administrator
    ///   resetting it.
    /// - `work_list_filters` (1.10.0): text, Agent and Started by filters and
    ///   sorting for Jobs, Bulk jobs and Transfers, and text and sorting for
    ///   a Bulk job's Holdings.
    /// - `review_list_filters` (1.10.0): sorting for Suggested links and
    ///   Found albums, and `q` looking in Artist credits, candidates and
    ///   proposed Releases too.
    /// - `column_sorts` (1.10.0): sorting Copies by Collection, sleeve
    ///   condition, kind and rip state; Releases by country, release status,
    ///   Copies and rip state; Artists by Appears on, Copies and ripped; and
    ///   Holdings by Verdict and what is to be done to their files.
    /// - `delete_several` (1.10.0): deleting several Copies or Releases at
    ///   once, and asking with `dry_run` which of several Copies, Releases or
    ///   Artists can't be deleted.
    /// - `dismissed_suggested_merges` (1.10.0): listing the dismissed
    ///   Suggested merges, and bringing one back.
    /// - `change_set_search` (1.10.0): finding Change sets by the name of
    ///   what they changed, and listing the oldest first.
    /// - `suggested_copy_filters` (1.10.0): narrowing the suggested Copies by
    ///   name, Discogs folder and Format, sorting them, and accepting all of
    ///   those a filter leaves.
    #[schema(example = json!(["suggested_links", "scheduled_scans", "running_rip_log"]))]
    capabilities: Vec<&'static str>,
}

/// The server's version and capabilities
///
/// The server's version, the API's, and the Capabilities a client may gate
/// its features on. Needs no authentication, so an app can check a server
/// before signing in to it.
#[utoipa::path(
    get,
    path = "/api/version",
    tag = "health",
    responses(
        (status = OK, description = "The versions and capabilities.", body = ServerVersion),
    ),
)]
async fn get_api_version() -> Json<ServerVersion> {
    Json(ServerVersion {
        version: crate::VERSION,
        api_version: env!("CARGO_PKG_VERSION"),
        capabilities: crate::capabilities::names(),
    })
}
