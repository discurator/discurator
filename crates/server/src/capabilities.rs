//! The Capabilities `GET /api/version` lists (ADR 0016): stable names for
//! features of the server that a client may check for before using them.
//!
//! A feature that adds API adds its Capability here in the same PR, with
//! what in the OpenAPI document shows it's there, and names it in
//! `routes::version::ServerVersion::capabilities`' doc comment, which is
//! the document's list for clients. `tests/openapi.rs` checks both. Once
//! released, a Capability stays for the rest of the major.

use serde_json::Value;

/// Something in the OpenAPI document a feature brought.
pub enum Evidence {
    /// An operation, by its id (its handler's name).
    Operation(&'static str),
    /// A property of a schema.
    Property(&'static str, &'static str),
    /// A value of a string enum schema.
    EnumValue(&'static str, &'static str),
    /// A parameter of an operation, by the operation's id and its name: a
    /// list's new filter.
    Parameter(&'static str, &'static str),
}

/// A feature a client may gate on.
pub struct Capability {
    /// Its stable name: snake_case, in the glossary's language.
    pub name: &'static str,
    /// The release that brought it.
    pub since: &'static str,
    /// What in the document shows it's there.
    pub evidence: &'static [Evidence],
}

use Evidence::{EnumValue, Operation, Parameter, Property};

/// Every Capability, oldest first: the features since 1.0 a client might
/// check for. A new one goes at the end.
pub const CAPABILITIES: &[Capability] = &[
    Capability {
        name: "collection_sharing",
        since: "1.1.0",
        evidence: &[Operation("get_collection_sharing")],
    },
    Capability {
        name: "copy_photos",
        since: "1.1.0",
        evidence: &[Operation("list_copy_photos")],
    },
    Capability {
        name: "discogs_connection",
        since: "1.1.0",
        evidence: &[Operation("connect_discogs")],
    },
    Capability {
        name: "discogs_folders_from_locations",
        since: "1.1.0",
        evidence: &[Operation("set_discogs_folder_mappings")],
    },
    Capability {
        name: "artist_merges",
        since: "1.1.0",
        evidence: &[Operation("merge_artist")],
    },
    Capability {
        name: "suggested_merges",
        since: "1.1.0",
        evidence: &[Operation("list_suggested_merges")],
    },
    Capability {
        name: "mcp_server",
        since: "1.2.0",
        evidence: &[Property("ServerSettings", "mcp_enabled")],
    },
    Capability {
        name: "token_scopes",
        since: "1.2.0",
        evidence: &[Property("PersonalToken", "read_only")],
    },
    Capability {
        name: "apple_music_artwork",
        since: "1.2.0",
        evidence: &[EnumValue("ImageSource", "apple_music")],
    },
    Capability {
        name: "drive_offsets",
        since: "1.2.0",
        evidence: &[Operation("fetch_drive_offset_list")],
    },
    Capability {
        name: "media_libraries",
        since: "1.3.0",
        evidence: &[Operation("list_media_libraries")],
    },
    Capability {
        name: "scans",
        since: "1.3.0",
        evidence: &[Operation("start_media_library_scan")],
    },
    Capability {
        name: "bulk_jobs",
        since: "1.3.0",
        evidence: &[Operation("create_bulk_job")],
    },
    Capability {
        name: "transfers",
        since: "1.3.0",
        evidence: &[Operation("list_transfers")],
    },
    Capability {
        name: "imported_rips",
        since: "1.3.0",
        evidence: &[
            EnumValue("RipOrigin", "imported"),
            Operation("check_holding_rips"),
        ],
    },
    Capability {
        name: "digital_copies",
        since: "1.3.0",
        evidence: &[EnumValue("CopyKind", "digital")],
    },
    Capability {
        name: "edit_history",
        since: "1.3.0",
        evidence: &[Operation("get_history"), Operation("undo_change_set")],
    },
    Capability {
        name: "musicbrainz_ids",
        since: "1.4.0",
        evidence: &[Property("Release", "musicbrainz_release_group_id")],
    },
    Capability {
        name: "missing_discs",
        since: "1.4.0",
        evidence: &[Property("Disc", "missing")],
    },
    Capability {
        name: "device_sign_in",
        since: "1.4.0",
        evidence: &[
            Operation("start_device_sign_in"),
            Operation("exchange_device_code"),
        ],
    },
    Capability {
        name: "suggested_links",
        since: "1.5.0",
        evidence: &[
            Operation("list_suggested_links"),
            Operation("start_link_search"),
        ],
    },
    Capability {
        name: "scheduled_scans",
        since: "1.5.0",
        evidence: &[Property("MediaLibrary", "scan_schedule")],
    },
    Capability {
        name: "scheduled_verifies",
        since: "1.5.0",
        evidence: &[Property("MediaLibrary", "verify_schedule")],
    },
    Capability {
        // Undoing a deletion, and an Artist Merge (#542, #741).
        name: "undo_deletions",
        since: "1.5.0",
        evidence: &[EnumValue("UndoAction", "restore")],
    },
    Capability {
        name: "snapshot_deletion",
        since: "1.5.0",
        evidence: &[Operation("delete_snapshot")],
    },
    Capability {
        name: "running_rip_log",
        since: "1.5.0",
        evidence: &[
            Operation("get_rip_session_log"),
            Property("SessionProgress", "read_errors"),
        ],
    },
    Capability {
        name: "label_lists",
        since: "1.6.0",
        evidence: &[
            Property("Release", "labels"),
            Property("ReleaseInput", "labels"),
            EnumValue("ReleaseField", "labels"),
        ],
    },
    Capability {
        name: "genre_lists",
        since: "1.6.0",
        evidence: &[
            Property("Release", "genres"),
            Property("ReleaseInput", "genres"),
            EnumValue("ReleaseField", "genres"),
        ],
    },
    Capability {
        name: "packaging",
        since: "1.6.0",
        evidence: &[
            Property("Release", "packaging"),
            Property("Release", "comes_with"),
            EnumValue("ReleaseField", "packaging"),
            // The Sleeve type it suggests (#866), shipped with it.
            Operation("get_release_sleeve_type"),
            Property("Copy", "suggested_sleeve_type"),
        ],
    },
    Capability {
        name: "release_status",
        since: "1.6.0",
        evidence: &[
            Property("Release", "status"),
            EnumValue("ReleaseField", "status"),
        ],
    },
    Capability {
        name: "combined_pull",
        since: "1.6.0",
        evidence: &[
            Operation("combined_pull_diff"),
            Operation("combined_pull"),
            EnumValue("PullPick", "combine"),
        ],
    },
    Capability {
        name: "artist_details",
        since: "1.6.0",
        evidence: &[
            Property("Artist", "artist_type"),
            Property("ArtistInput", "artist_type"),
            Operation("list_artist_snapshots"),
        ],
    },
    Capability {
        name: "artist_pull",
        since: "1.6.0",
        evidence: &[Operation("artist_pull_diff"), Operation("pull_artist")],
    },
    Capability {
        name: "fill_in_pull",
        since: "1.6.0",
        evidence: &[
            Operation("start_fill_in_pull"),
            Operation("preview_fill_in_pull"),
            Operation("resume_fill_in_pull"),
            // Its result's names and per-field outcomes (#946).
            Property("FillInItem", "label"),
            Property("FillInFieldResult", "had_value"),
        ],
    },
    Capability {
        name: "missing_parts",
        since: "1.6.0",
        evidence: &[
            Property("Copy", "missing_parts"),
            Property("CopyInput", "missing_parts"),
            // Set while adding one (#945).
            Property("AddCopyRequest", "missing_parts"),
        ],
    },
    Capability {
        name: "pressing_details",
        since: "1.6.0",
        evidence: &[
            Operation("get_release_pressings"),
            Property("Disc", "matrix"),
            Property("DiscInput", "matrix"),
        ],
    },
    Capability {
        name: "isrcs",
        since: "1.6.0",
        evidence: &[
            Property("Track", "isrcs"),
            EnumValue("ReleaseField", "isrcs"),
        ],
    },
    Capability {
        name: "original_date",
        since: "1.6.0",
        evidence: &[
            Property("Release", "original_date"),
            EnumValue("ReleaseField", "original_date"),
        ],
    },
    Capability {
        name: "metadata_list_filters",
        since: "1.6.0",
        evidence: &[
            Property("ReleaseListSummary", "packagings"),
            EnumValue("ReleaseSort", "original_date"),
        ],
    },
    Capability {
        name: "combined_pull_failed_sources",
        since: "1.6.0",
        evidence: &[Property("CombinedPullDiff", "failed")],
    },
    Capability {
        name: "artist_pull_failed_sources",
        since: "1.6.0",
        evidence: &[Property("ArtistPullDiff", "failed")],
    },
    Capability {
        name: "found_album_rematch",
        since: "1.7.0",
        evidence: &[Operation("match_found_albums")],
    },
    Capability {
        name: "automatic_job_failures",
        since: "1.7.0",
        evidence: &[
            Parameter("list_jobs", "automatic"),
            Parameter("list_jobs", "superseded"),
        ],
    },
    Capability {
        name: "unwritable_files",
        since: "1.7.0",
        evidence: &[
            Property("HoldingFile", "writable"),
            Property("MediaLibrary", "unwritable_holding_count"),
            Parameter("list_media_library_holdings", "unwritable"),
        ],
    },
    Capability {
        name: "mirrors",
        since: "1.9.0",
        evidence: &[
            Property("MediaLibrary", "follows"),
            Property("MediaLibraryInput", "follows"),
            Property("Holding", "followers"),
            Property("HoldingListItem", "following"),
            Parameter("list_media_library_holdings", "in_step"),
        ],
    },
    Capability {
        name: "mirror_restores",
        since: "1.9.0",
        evidence: &[
            Operation("list_media_library_restorable"),
            Operation("list_release_restorable"),
            Operation("create_restore"),
            Property("BulkItem", "removed_holding_id"),
            Property("BulkItem", "undo_change_set_id"),
            Property("ItemPreview", "replaced"),
        ],
    },
    Capability {
        name: "user_preferences",
        since: "1.9.0",
        evidence: &[
            Property("UserPreferences", "theme"),
            Property("UserPreferences", "time_display"),
            Property("UserPreferences", "time_zone"),
            Property("UserPreferences", "format_locale"),
            Property("UserPreferences", "time_locale"),
            Property("UserPreferences", "page_size"),
        ],
    },
    Capability {
        name: "media_library_deletion",
        since: "1.9.0",
        evidence: &[
            Operation("get_media_library_deletion"),
            Parameter("delete_media_library", "forget_holdings"),
        ],
    },
    Capability {
        name: "password_sign_in",
        since: "1.10.0",
        evidence: &[Operation("sign_in_with_password")],
    },
    Capability {
        name: "user_groups",
        since: "1.10.0",
        evidence: &[
            Operation("list_user_groups"),
            Property("CollectionSharingInput", "user_group_grants"),
        ],
    },
    Capability {
        name: "user_group_provider_members",
        since: "1.10.0",
        evidence: &[
            Operation("list_provider_groups"),
            Property("UserGroupUpdate", "provider_group"),
        ],
    },
    Capability {
        name: "manage_users",
        since: "1.10.0",
        evidence: &[
            Operation("list_managed_users"),
            Operation("add_user"),
            Operation("update_me"),
        ],
    },
    Capability {
        name: "connect_identity_provider",
        since: "1.10.0",
        evidence: &[
            Operation("connect_identity_provider"),
            Operation("disconnect_identity_provider"),
        ],
    },
    Capability {
        name: "user_names",
        since: "1.10.0",
        evidence: &[
            Property("UserPreferences", "user_names"),
            Property("UserSummary", "username"),
        ],
    },
    Capability {
        name: "two_factor",
        since: "1.10.0",
        evidence: &[
            Operation("set_up_two_factor"),
            Operation("confirm_two_factor"),
            Property("PasswordSignIn", "code"),
            Property("ManagedUser", "two_factor"),
        ],
    },
    Capability {
        name: "work_list_filters",
        since: "1.10.0",
        evidence: &[
            Parameter("list_jobs", "q"),
            Parameter("list_jobs", "started_by"),
            Parameter("list_jobs", "order"),
            Parameter("list_bulk_jobs", "q"),
            Parameter("list_bulk_jobs", "agent_id"),
            Parameter("list_transfers", "q"),
            Parameter("list_transfers", "agent_id"),
            Parameter("list_bulk_job_items", "q"),
            Parameter("list_bulk_job_items", "sort"),
        ],
    },
    Capability {
        name: "review_list_filters",
        since: "1.10.0",
        evidence: &[
            Parameter("list_suggested_links", "sort"),
            Parameter("list_suggested_links", "order"),
            Parameter("list_found_albums", "sort"),
            Parameter("list_found_albums", "order"),
        ],
    },
    Capability {
        name: "column_sorts",
        since: "1.10.0",
        evidence: &[
            EnumValue("CopySort", "rip_state"),
            EnumValue("ReleaseSort", "copies"),
            EnumValue("ArtistSort", "ripped"),
            EnumValue("HoldingSort", "file_state"),
        ],
    },
    Capability {
        name: "delete_several",
        since: "1.10.0",
        evidence: &[
            Operation("delete_copies"),
            Operation("delete_releases"),
            Property("DeleteArtistsInput", "dry_run"),
        ],
    },
    Capability {
        name: "dismissed_suggested_merges",
        since: "1.10.0",
        evidence: &[
            Parameter("list_suggested_merges", "dismissed"),
            Operation("undismiss_suggested_merge"),
        ],
    },
    Capability {
        name: "change_set_search",
        since: "1.10.0",
        evidence: &[
            Parameter("list_change_sets", "q"),
            Parameter("list_change_sets", "order"),
        ],
    },
    Capability {
        name: "suggested_copy_filters",
        since: "1.10.0",
        evidence: &[
            Parameter("list_suggested_copies", "q"),
            Parameter("list_suggested_copies", "discogs_folder_id"),
            Parameter("list_suggested_copies", "format"),
            Parameter("list_suggested_copies", "sort"),
            Property("SuggestedCopyPage", "discogs_folders"),
            Property("SuggestedCopyAccept", "discogs_folder_ids"),
        ],
    },
];

/// Every Capability's name, in order.
pub fn names() -> Vec<&'static str> {
    CAPABILITIES.iter().map(|c| c.name).collect()
}

/// What's wrong with the list against `spec`, the OpenAPI document: a name
/// that isn't snake_case or comes twice, and evidence the document doesn't
/// have, one line each. Empty when the list is right.
pub fn problems(spec: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    let operations: Vec<(&str, &Value)> = spec["paths"]
        .as_object()
        .into_iter()
        .flat_map(|paths| paths.values())
        .filter_map(Value::as_object)
        .flat_map(|item| item.values())
        .filter_map(|operation| Some((operation["operationId"].as_str()?, operation)))
        .collect();
    let operation = |id: &str| {
        operations
            .iter()
            .find(|(each, _)| *each == id)
            .map(|(_, operation)| *operation)
    };
    let schemas = &spec["components"]["schemas"];
    for (i, capability) in CAPABILITIES.iter().enumerate() {
        let name = capability.name;
        let snake = !name.is_empty()
            && name.starts_with(|c: char| c.is_ascii_lowercase())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            && !name.contains("__")
            && !name.ends_with('_');
        if !snake {
            problems.push(format!("{name}: isn't snake_case"));
        }
        if CAPABILITIES[..i].iter().any(|c| c.name == name) {
            problems.push(format!("{name}: comes twice"));
        }
        if capability.evidence.is_empty() {
            problems.push(format!("{name}: has no evidence"));
        }
        for evidence in capability.evidence {
            match evidence {
                Operation(id) if operation(id).is_none() => {
                    problems.push(format!("{name}: no operation `{id}`"));
                }
                Parameter(id, parameter)
                    if !operation(id).is_some_and(|operation| {
                        operation["parameters"]
                            .as_array()
                            .is_some_and(|all| all.iter().any(|p| p["name"] == *parameter))
                    }) =>
                {
                    problems.push(format!("{name}: no parameter `{parameter}` of `{id}`"));
                }
                Property(schema, property) if schemas[schema]["properties"][property].is_null() => {
                    problems.push(format!("{name}: no property `{schema}.{property}`"));
                }
                EnumValue(schema, value)
                    if !schemas[schema]["enum"]
                        .as_array()
                        .is_some_and(|values| values.iter().any(|v| v == value)) =>
                {
                    problems.push(format!("{name}: `{schema}` has no value `{value}`"));
                }
                _ => {}
            }
        }
    }
    problems
}
