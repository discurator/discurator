//! The Administrator's viewing tools (#462): jobs and Agents. Listed only to an
//! Administrator's token, though the routes are open to every User, since they
//! are about running the server rather than the collection.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Effect, Tool, schema,
    shape::{Paging, compact},
};
use crate::mcp::{Call, ToolError, arguments};

#[derive(Deserialize, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct JobFilters {
    /// Only this Agent's jobs.
    #[serde(default)]
    agent_id: Option<i64>,
    /// Only jobs in this Media library.
    #[serde(default)]
    media_library_id: Option<i64>,
    /// Only these kinds: manual, finish_rip, discard_rip, holding_cover,
    /// holding_verify, holding_loudness, holding_replay_gain,
    /// remove_holding, empty_trash, holding_retag, holding_rename or
    /// settle_cut_off.
    #[serde(default)]
    kind: Vec<String>,
    /// Only these states: planned, queued, running, succeeded, failed or
    /// cancelled.
    #[serde(default)]
    state: Vec<String>,
    /// Only jobs that found a file whose audio a change would have altered.
    #[serde(default)]
    corrupted: Option<bool>,
    /// Only jobs the server made by itself (true), such as retagging a
    /// Release's Holdings after it changed, or only those a User or a
    /// schedule made (false).
    #[serde(default)]
    automatic: Option<bool>,
    /// Only jobs retried since, or followed on the same Holding by a job of
    /// the same kind that succeeded (true); or only those not (false): with
    /// state failed, the failures that still matter.
    #[serde(default)]
    superseded: Option<bool>,
    /// Where to start, from a previous answer's `next`.
    #[serde(default)]
    offset: Option<u32>,
}

/// A job, as a list shows it.
fn job(call: &Call, job: &Value) -> Value {
    let id = &job["id"];
    compact(json!({
        "id": id,
        "kind": job["kind"],
        "state": job["state"],
        "agent_id": job["agent_id"],
        "media_library_id": job["media_library_id"],
        "done": job["done"],
        "total": job["total"],
        "cancel_requested": job["cancel_requested"],
        "stopped_by": job["stopped_by"],
        "corrupted": job["corrupted"],
        "error": job["error"],
        "created_at": job["created_at"],
        "started_at": job["started_at"],
        "finished_at": job["finished_at"],
        "retry_of": job["retry_of"],
        "retried_by": job["retried_by"],
        "url": call.url(&format!("/jobs?job={id}")),
    }))
}

pub const LIST_JOBS: Tool = Tool {
    name: "list_jobs",
    title: "List jobs",
    description: "Jobs, newest first: plans of file operations in Media libraries that their \
        Agents carry out (finishing Rips, renaming, retagging, verifying, …), with their state \
        and progress. Filter by Agent, Media library, kind or state. 50 at a time; pass `next` \
        as offset for more. For an Administrator.",
    schema: schema::<JobFilters>,
    effect: Effect::Reads,
    admin: true,
    raw_api: false,
    routes: &[("get", "/api/jobs")],
    run: |call, arguments| Box::pin(list_jobs(call, arguments)),
};

async fn list_jobs(call: Call, given: Value) -> Result<Value, ToolError> {
    let filters: JobFilters = arguments(given)?;
    let paging = Paging {
        offset: filters.offset,
    };
    let query = serde_json::to_value(&filters).map_err(ToolError::internal)?;
    let page = call.get("/api/jobs", &paging.add_to(query)).await?;
    let jobs = page["jobs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|j| job(&call, j))
        .collect();
    Ok(paging.answer("jobs", jobs, &page["total"]))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct JobArguments {
    /// The job's id.
    id: i64,
}

/// How many of a job's operations and log lines `get_job` gives.
const JOB_DETAIL: usize = 200;

pub const GET_JOB: Tool = Tool {
    name: "get_job",
    title: "Get a job",
    description: "One job: its state and progress, its file operations with each one's result, \
        and its log (the first 200 of each). For an Administrator.",
    schema: schema::<JobArguments>,
    effect: Effect::Reads,
    admin: true,
    raw_api: false,
    routes: &[("get", "/api/jobs/{id}"), ("get", "/api/jobs/{id}/log")],
    run: |call, arguments| Box::pin(get_job(call, arguments)),
};

async fn get_job(call: Call, given: Value) -> Result<Value, ToolError> {
    let JobArguments { id } = arguments(given)?;
    let (detail, log) = tokio::try_join!(
        call.read(format!("/api/jobs/{id}")),
        call.read(format!("/api/jobs/{id}/log")),
    )?;
    let first = |value: &Value| -> (Vec<Value>, usize) {
        let all = value.as_array().cloned().unwrap_or_default();
        let count = all.len();
        (all.into_iter().take(JOB_DETAIL).collect(), count)
    };
    let (operations, operation_count) = first(&detail["operations"]);
    let (results, _) = first(&detail["results"]);
    let (log, log_count) = first(&log);
    let log: Vec<Value> = log
        .iter()
        .map(|entry| json!({"at": entry["at"], "level": entry["level"], "message": entry["message"]}))
        .collect();
    let mut answer = job(&call, &detail);
    answer["root_path"] = detail["root_path"].clone();
    answer["operations"] = json!(operations);
    answer["results"] = json!(results);
    answer["operation_count"] = json!(operation_count);
    answer["log"] = json!(log);
    answer["log_count"] = json!(log_count);
    Ok(compact(answer))
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct Nothing {}

pub const LIST_AGENTS: Tool = Tool {
    name: "list_agents",
    title: "List Agents",
    description: "The Agents, the programs on the ripping and library machines: each with \
        whether it is online, what it may do, when it was last seen, the version it runs, the Media \
        library roots it allows, and its Drives (the optical drives it reported) with their read offsets and \
        trays. For an Administrator.",
    schema: schema::<Nothing>,
    effect: Effect::Reads,
    admin: true,
    raw_api: false,
    routes: &[("get", "/api/agents"), ("get", "/api/agents/{id}/drives")],
    run: |call, arguments| Box::pin(list_agents(call, arguments)),
};

async fn list_agents(call: Call, given: Value) -> Result<Value, ToolError> {
    let Nothing {} = arguments(given)?;
    let agents = call.read("/api/agents").await?;
    let mut shaped = Vec::new();
    for agent in agents.as_array().into_iter().flatten() {
        let id = &agent["id"];
        let drives = call.read(format!("/api/agents/{id}/drives")).await?;
        let drives: Vec<Value> = drives
            .as_array()
            .into_iter()
            .flatten()
            .map(|drive| {
                compact(json!({
                    "id": drive["id"],
                    "name": drive["name"],
                    "device": drive["device"],
                    "vendor": drive["vendor"],
                    "model": drive["model"],
                    "present": drive["present"],
                    "offset": drive["offset"],
                    "offset_source": drive["offset_source"],
                    "tray": drive["tray"],
                }))
            })
            .collect();
        shaped.push(compact(json!({
            "id": id,
            "name": agent["name"],
            "online": agent["online"],
            "enabled": agent["enabled"],
            "can_rip": agent["can_rip"],
            "can_host_media_libraries": agent["can_host_media_libraries"],
            "last_seen_at": agent["last_seen_at"],
            "agent_version": agent["agent_version"],
            "allowed_library_roots": agent["allowed_library_roots"],
            "drives": drives,
            "url": call.url(&format!("/settings/agents?agent={id}")),
        })));
    }
    Ok(json!({"agents": shaped}))
}
