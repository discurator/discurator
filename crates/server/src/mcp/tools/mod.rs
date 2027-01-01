//! The MCP server's tools. Each is a [`Tool`] in [`ALL`]: its name, what it
//! says about itself, its arguments' schema, what it does to the
//! collection, who it is for, the REST routes it uses, and the function
//! that runs it.
//!
//! A tool's function takes the [`Call`] and its arguments, makes its
//! requests through the call's helpers (`get`, `put_if_match`, …), and
//! shapes a compact JSON object from the answers, every object in it with
//! its `id`, its name or title and its `url`. Lists give at most
//! [`PAGE`] at a time and `next` for the following page.

mod admin;
mod api_request;
mod change;
mod collection;
mod fill_in;
mod found_albums;
mod history;
mod library;
mod server_info;
pub mod shape;
mod sources;
mod suggested_links;

use std::{future::Future, pin::Pin, sync::Arc};

use rmcp::model::{JsonObject, ToolAnnotations};
use serde_json::Value;

use super::{Call, ToolError};

/// How many items a list gives at a time.
pub const PAGE: u32 = 50;

/// What running a tool returns.
pub type Running = Pin<Box<dyn Future<Output = Result<Value, ToolError>> + Send>>;

/// What a tool does to the collection, which decides who sees it and the
/// hints clients get.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// It only reads: listed to Read-only tokens too (`readOnlyHint`).
    Reads,
    /// It changes something: not listed to Read-only tokens.
    Changes {
        /// It deletes or merges (`destructiveHint`).
        destructive: bool,
        /// Calling it again with the same arguments changes nothing more
        /// (`idempotentHint`).
        idempotent: bool,
    },
    /// It does whatever its arguments ask (`api_request`): listed to
    /// Read-only tokens, whose changing requests the REST API refuses.
    Any,
}

/// One tool.
pub struct Tool {
    pub name: &'static str,
    /// A short name for people.
    pub title: &'static str,
    /// What it does, for the agent choosing a tool, in the glossary's terms.
    pub description: &'static str,
    /// Its arguments' JSON Schema.
    pub schema: fn() -> Arc<JsonObject>,
    pub effect: Effect,
    /// Listed only to an Administrator's token.
    pub admin: bool,
    /// `api_request`: listed only to a token with both API and MCP, while
    /// the Administrator allows it.
    pub raw_api: bool,
    /// The REST routes it requests, as the OpenAPI document names them
    /// (`("get", "/api/releases/{id}")`). `tests/mcp.rs` checks each is
    /// there, so renaming a route fails the tests.
    pub routes: &'static [(&'static str, &'static str)],
    pub run: fn(Call, Value) -> Running,
}

impl Tool {
    /// The tool as `tools/list` gives it.
    pub fn describe(&self) -> rmcp::model::Tool {
        let annotations = ToolAnnotations::with_title(self.title).open_world(false);
        let annotations = match self.effect {
            Effect::Reads => annotations.read_only(true),
            Effect::Changes {
                destructive,
                idempotent,
            } => annotations
                .read_only(false)
                .destructive(destructive)
                .idempotent(idempotent),
            Effect::Any => annotations.read_only(false).destructive(true),
        };
        rmcp::model::Tool::new(self.name, self.description, (self.schema)())
            .with_title(self.title)
            .with_annotations(annotations)
    }
}

/// Every tool, in the order they are listed.
pub static ALL: &[Tool] = &[
    collection::SEARCH,
    collection::LIST_COPIES,
    collection::LIST_RELEASES,
    collection::LIST_ARTISTS,
    collection::GET_RELEASE,
    collection::GET_COPY,
    collection::GET_ARTIST,
    collection::LIST_COLLECTIONS,
    collection::LIST_LOCATIONS,
    library::LIST_LIBRARY_HOLDINGS,
    found_albums::LIST_MEDIA_LIBRARIES,
    found_albums::LIST_FOUND_ALBUMS,
    found_albums::GET_FOUND_ALBUM,
    found_albums::MATCH_FOUND_ALBUMS,
    found_albums::CHOOSE_FOR_FOUND_ALBUMS,
    found_albums::CONFIRM_FOUND_ALBUMS,
    found_albums::IGNORE_FOUND_ALBUMS,
    found_albums::UNIGNORE_FOUND_ALBUMS,
    sources::SEARCH_MUSICBRAINZ,
    sources::SEARCH_DISCOGS,
    sources::LOOKUP_BARCODE,
    change::ADD_COPY,
    change::UPDATE_COPY,
    change::MOVE_COPIES,
    change::DELETE_COPY,
    change::UPDATE_RELEASE,
    change::PULL_RELEASE,
    change::UPDATE_ARTIST,
    change::MERGE_ARTISTS,
    change::CREATE_LOCATION,
    change::UPDATE_LOCATION,
    suggested_links::START_LINK_SEARCH,
    suggested_links::GET_LINK_SEARCH,
    suggested_links::LIST_SUGGESTED_LINKS,
    suggested_links::LINK_SUGGESTED,
    suggested_links::DISMISS_SUGGESTED_LINK,
    fill_in::FILL_IN_PULL,
    fill_in::GET_FILL_IN_PULL,
    history::GET_HISTORY,
    history::UNDO_CHANGE_SET,
    admin::LIST_JOBS,
    admin::GET_JOB,
    admin::LIST_AGENTS,
    server_info::TOOL,
    api_request::TOOL,
];

/// The tool named `name`.
pub fn find(name: &str) -> Option<&'static Tool> {
    ALL.iter().find(|tool| tool.name == name)
}

/// The JSON Schema of `T`, a tool's arguments.
pub fn schema<T: rmcp::schemars::JsonSchema + 'static>() -> Arc<JsonObject> {
    rmcp::handler::server::common::schema_for_type::<T>()
}
