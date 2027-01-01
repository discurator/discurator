//! `server_info`: what is running, for testing a build.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Effect, Tool, schema};
use crate::{
    db,
    mcp::{Call, ToolError, call::arguments},
};

/// No arguments.
#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
struct Arguments {}

pub const TOOL: Tool = Tool {
    name: "server_info",
    title: "Server info",
    description: "What is running, for testing a build: Discurator's version and commit, the \
        newest database migration it has, which optional features are configured (OIDC sign-in, \
        the dev sign-in, the Discogs app, the data directory and the secret key), and the Agents \
        that are online. Agents are the programs on the ripping and library machines.",
    schema: schema::<Arguments>,
    effect: Effect::Reads,
    admin: false,
    raw_api: false,
    routes: &[("get", "/api/agents")],
    run: |call, arguments| Box::pin(run(call, arguments)),
};

#[derive(Serialize)]
struct Migration {
    version: i64,
    description: String,
}

async fn run(call: Call, given: Value) -> Result<Value, ToolError> {
    let Arguments {} = arguments(given)?;
    let state = call.state();
    let newest = db::MIGRATOR
        .iter()
        .max_by_key(|migration| migration.version);
    let agents = call.read("/api/agents").await?;
    let online: Vec<Value> = agents
        .as_array()
        .into_iter()
        .flatten()
        .filter(|agent| agent["online"] == true)
        .map(|agent| {
            json!({
                "id": agent["id"],
                "name": agent["name"],
                "url": call.url(&format!("/settings/agents?agent={}", agent["id"])),
            })
        })
        .collect();
    Ok(json!({
        "version": crate::VERSION,
        "commit": commit(crate::VERSION),
        "newest_migration": newest.map(|migration| Migration {
            version: migration.version,
            description: migration.description.to_string(),
        }),
        "features": {
            "oidc_sign_in": state.auth.oidc.is_some(),
            "dev_sign_in": state.auth.dev_sign_in,
            "discogs_app": state.discogs.settings().consumer.is_some(),
            "data_directory": state.images.is_available(),
            "secret_key": state.secret_key.is_some(),
        },
        "agents_online": online,
        "url": call.url("/"),
    }))
}

/// The commit a development version names (`1.2.0-dev.160+g1a2b3c4`), as
/// `packaging/version.sh` spells it. A release's version names none.
fn commit(version: &str) -> Option<&str> {
    version.split_once("+g").map(|(_, commit)| commit)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_dev_version_names_its_commit() {
        assert_eq!(super::commit("1.2.0-dev.160+g1a2b3c4"), Some("1a2b3c4"));
        assert_eq!(super::commit("1.2.0"), None);
    }
}
