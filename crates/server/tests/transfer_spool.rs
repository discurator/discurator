//! The room Transfers between Agents take in the server's spool (#1169):
//! a cancelled one gives it back, a failed one gives way to others, and one
//! that found none carries on once there is some, all without a restart.
//! Real Agents where they can be, and hand-driven ones where a Transfer is
//! cancelled in the middle of an upload or a fetch.

use crate::{
    bulk_jobs::{
        RealAgent, Scratch, World, bulk_in, hashed, id, status, tree, world, world_spooling,
    },
    support,
};

use std::{path::PathBuf, time::Duration};

use axum::http::StatusCode;
use discurator_agent::{fixtures::library, relay::Relay, session::Target};
use discurator_protocol::{
    AgentMessage, Command, Job, JobFinished, JobOutcome, JobProgress, Operation, OperationOutcome,
    ServerMessage,
};
use discurator_server::{
    agents::{self, NewAgent},
    transfers,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::agent::TestAgent;

/// A spool with room for `files` of the synthetic library's files, which
/// are all about one size, and not for one more.
pub(crate) fn room_for(files: u64) -> u64 {
    let scratch = Scratch::new("spool-size");
    let paths = library::many(&scratch.0, 4, 2);
    let largest = paths
        .iter()
        .map(|path| std::fs::metadata(scratch.0.join(path)).unwrap().len())
        .max()
        .unwrap();
    largest * files + largest / 2
}

/// Another Agent with an empty library.
pub(crate) struct Far {
    agent_id: i64,
    pub(crate) token: String,
    pub(crate) root: PathBuf,
    library: i64,
}

impl Far {
    /// It, offline: its Agent has reported its root and gone.
    pub(crate) async fn new(world: &mut World) -> Self {
        let root = world.scratch.0.join("far");
        std::fs::create_dir_all(&root).unwrap();
        let (agent, token) = agents::create(
            &world.server.state.db,
            NewAgent {
                name: "far".to_owned(),
                can_rip: false,
                can_host_media_libraries: true,
            },
        )
        .await
        .unwrap();
        let token = token.into_string();
        let real = RealAgent::start(&world.server, agent.id, &token, &root).await;
        let library = world.library("Far", agent.id, &root).await;
        real.stop().await;
        Self {
            agent_id: agent.id,
            token,
            root,
            library,
        }
    }

    pub(crate) async fn start(&self, world: &World) -> RealAgent {
        RealAgent::start(&world.server, self.agent_id, &self.token, &self.root).await
    }
}

/// Start copying the Holding of album `index` to `far`; its Transfer.
pub(crate) async fn copy(world: &mut World, index: usize, far: &Far) -> Value {
    let holding = world.holding(index);
    let bulk = world
        .transfer("copy", &[holding], far.library, "leave")
        .await;
    let items = world.items(id(&bulk)).await;
    items[0]["transfer_id"].clone()
}

async fn transfer(world: &mut World, transfer_id: &Value) -> Value {
    status(
        world
            .browser
            .get(&format!("/api/transfers/{transfer_id}"))
            .await,
        StatusCode::OK,
    )
}

/// Wait until the Transfer `transfer_id` has `spooled` files in the spool,
/// each of them there whole.
pub(crate) async fn spooled(world: &mut World, transfer_id: &Value, spooled: i64) {
    let mut sent = 0;
    for _ in 0..1000 {
        sent = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM transfer_files
             WHERE transfer_id = $1 AND state IN ('sent', 'fetching')",
        )
        .bind(transfer_id.as_i64().unwrap())
        .fetch_one(&world.server.state.db)
        .await
        .unwrap();
        // The job that sent them has ended too, as nothing is sending.
        if sent == spooled && jobs_pending(world, transfer_id, "transfer_upload").await == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "the spool has {sent} files, not {spooled}: {}",
        transfer(world, transfer_id).await
    );
}

async fn jobs_pending(world: &World, transfer_id: &Value, kind: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM transfer_jobs tj JOIN jobs j ON j.id = tj.job_id
         WHERE tj.transfer_id = $1 AND j.kind::text = $2
           AND j.state IN ('planned', 'queued', 'running')",
    )
    .bind(transfer_id.as_i64().unwrap())
    .bind(kind)
    .fetch_one(&world.server.state.db)
    .await
    .unwrap()
}

/// The names in the spool's folder.
fn in_spool(world: &World) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(world.scratch.0.join("data/transfers"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Wait until the spool is empty. A Transfer reads as ended a moment before
/// its placed files leave the spool (`forget_placed`), so this comes after
/// [`World::transferred`]. A cancelled one's are gone once `cancel` answers.
async fn spool_empties(world: &World) {
    let mut left = Vec::new();
    for _ in 0..1000 {
        left = in_spool(world);
        if left.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the spool still has {left:?}");
}

pub(crate) async fn cancel(world: &mut World, transfer_id: &Value) -> Value {
    let cancelled = status(
        world
            .browser
            .post(&format!("/api/transfers/{transfer_id}/cancel"), None)
            .await,
        StatusCode::OK,
    );
    assert_eq!(cancelled["state"], "cancelled", "{cancelled}");
    assert_eq!(cancelled["stopped_by"], "user", "{cancelled}");
    cancelled
}

/// Album `index`'s tracks at `far` are the source's, hash for hash.
fn same_there(world: &World, index: usize, far: &Far) {
    let (here, there) = (hashed(&world.root), hashed(&far.root));
    for track in [1, 2] {
        let name = format!("{track:02} - Track {track}.flac");
        assert_eq!(
            there[&format!("Artist 0000/Album {index:05} ({})/{name}", 1970 + index)].0,
            here[&format!("{}/{name}", library::many_folder(index))].0,
        );
    }
}

/// The hand-driven `agent` says it did all of `job`, `outcomes` each.
async fn finish(agent: &mut TestAgent, job: &Job, outcomes: Vec<OperationOutcome>) {
    for (operation, outcome) in outcomes.into_iter().enumerate() {
        agent
            .send(&AgentMessage::JobProgress(JobProgress {
                job_id: job.job_id,
                operation: operation as u32,
                outcome,
            }))
            .await;
    }
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: job.job_id,
            outcome: JobOutcome::Succeeded,
        }))
        .await;
}

/// Wait for the job to have ended, as the server sees it.
async fn job_ended(world: &World, job: &Job) {
    for _ in 0..1000 {
        let ended: bool = sqlx::query_scalar(
            "SELECT state NOT IN ('planned', 'queued', 'running') FROM jobs WHERE id = $1",
        )
        .bind(job.job_id.0)
        .fetch_one(&world.server.state.db)
        .await
        .unwrap();
        if ended {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("job {} never ended", job.job_id);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_cancelled_transfer_gives_its_room_in_the_spool_back(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world(&pool, "spool-cancel", 2).await;
    let far = Far::new(&mut world).await;

    let first = copy(&mut world, 0, &far).await;
    spooled(&mut world, &first, 1).await;
    assert_eq!(in_spool(&world).len(), 1);
    let cancelled = cancel(&mut world, &first).await;
    assert_eq!(cancelled["spooled"], 0, "{cancelled}");
    assert_eq!(in_spool(&world), Vec::<String>::new());

    let there = far.start(&world).await;
    let second = copy(&mut world, 1, &far).await;
    let done = world.transferred(&second).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    same_there(&world, 1, &far);
    spool_empties(&world).await;
    there.stop().await;
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_transfer_that_found_no_room_carries_on_once_another_finishes(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world(&pool, "spool-wait", 3).await;
    let far = Far::new(&mut world).await;

    let first = copy(&mut world, 0, &far).await;
    spooled(&mut world, &first, 1).await;
    // No room for these: neither has a job of its own under way.
    let second = copy(&mut world, 1, &far).await;
    let third = copy(&mut world, 2, &far).await;
    for waiting in [&second, &third] {
        let now = transfer(&mut world, waiting).await;
        assert_eq!(now["state"], "copying", "{now}");
        assert_eq!(now["spooled"], 0, "{now}");
        assert_eq!(
            jobs_pending(&world, waiting, "transfer_upload").await,
            0,
            "{now}"
        );
        assert_eq!(now["waiting_on"], "agent", "{now}");
    }
    // With both Agents there, room is what they wait for (#1222). The first
    // has its file on the server, and waits for nothing.
    let (idle, _) = world.server.connect(&far.token).await;
    for waiting in [&second, &third] {
        let now = transfer(&mut world, waiting).await;
        assert_eq!(now["waiting_on"], "space", "{now}");
        assert_eq!(now["waiting_for"], "space on the server", "{now}");
    }
    let now = transfer(&mut world, &first).await;
    assert_eq!(now["waiting_on"], Value::Null, "{now}");
    drop(idle);

    let there = far.start(&world).await;
    for (index, waiting) in [&first, &second, &third].into_iter().enumerate() {
        let done = world.transferred(waiting).await;
        assert_eq!(done["state"], "succeeded", "{done}");
        same_there(&world, index, &far);
    }
    spool_empties(&world).await;
    there.stop().await;
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn cancelling_makes_room_for_the_oldest_transfer_waiting(pool: PgPool) {
    let _turn = support::turn().await;
    let room = room_for(3);
    let mut world = world_spooling(&pool, "spool-oldest", 4, &[], room).await;
    let far = Far::new(&mut world).await;

    let first = copy(&mut world, 0, &far).await;
    spooled(&mut world, &first, 2).await;
    let second = copy(&mut world, 1, &far).await;
    spooled(&mut world, &second, 1).await;
    let third = copy(&mut world, 2, &far).await;
    let fourth = copy(&mut world, 3, &far).await;
    spooled(&mut world, &third, 0).await;

    // Two files' room: the second's other file, and one of the third's.
    cancel(&mut world, &first).await;
    spooled(&mut world, &second, 2).await;
    spooled(&mut world, &third, 1).await;
    spooled(&mut world, &fourth, 0).await;
    assert_eq!(in_spool(&world).len(), 3);
    world.agent.take().unwrap().stop().await;
}

/// Copies to an Agent that is away: stopping their Bulk job stops each of them
/// (#1277), and only the room they had goes to one of another.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn stopping_a_bulk_job_stops_its_transfers(pool: PgPool) {
    let _turn = support::turn().await;
    let room = room_for(3);
    let mut world = world_spooling(&pool, "spool-bulk", 4, &[], room).await;
    let far = Far::new(&mut world).await;
    let three = [0, 1, 2].map(|index| world.holding(index));
    let bulk = world.transfer("copy", &three, far.library, "leave").await;
    let bulk_id = id(&bulk);
    let items = world.items(bulk_id).await;
    let made = [0, 1, 2].map(|at| items[at]["transfer_id"].clone());
    spooled(&mut world, &made[0], 2).await;
    spooled(&mut world, &made[1], 1).await;
    let other = copy(&mut world, 3, &far).await;
    spooled(&mut world, &other, 0).await;

    let uri = format!("/api/bulk-jobs/{bulk_id}/cancel");
    let stopped = status(world.browser.post(&uri, None).await, StatusCode::OK);
    assert_eq!(stopped["state"], "cancelled", "{stopped}");
    let counts = &stopped["counts"];
    assert_eq!(counts["cancelled"], 3, "{stopped}");
    for none in ["running", "failed", "succeeded", "queued"] {
        assert_eq!(counts[none], 0, "{none}: {stopped}");
    }
    for made in &made {
        let now = transfer(&mut world, made).await;
        assert_eq!(now["state"], "cancelled", "{now}");
        assert_eq!(now["stopped_by"], "user", "{now}");
        assert_eq!(now["spooled"], 0, "{now}");
    }
    let failed = format!("/api/bulk-jobs/{bulk_id}/items?failed=true");
    let failed = status(world.browser.get(&failed).await, StatusCode::OK);
    assert_eq!(failed["total"], 0, "{failed}");
    status(world.browser.post(&uri, None).await, StatusCode::CONFLICT);
    spooled(&mut world, &other, 2).await;
    assert_eq!(in_spool(&world).len(), 2);

    // Its Agent back, only the other is copied; then one stopped is, again.
    let there = far.start(&world).await;
    let done = world.transferred(&other).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    same_there(&world, 3, &far);
    assert_eq!(hashed(&far.root).len(), 2, "{:?}", tree(&far.root));
    let again = copy(&mut world, 0, &far).await;
    let done = world.transferred(&again).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    same_there(&world, 0, &far);
    let refused = world
        .browser
        .post(
            &format!("/api/bulk-jobs/{}/cancel", done["bulk_job_id"]),
            None,
        )
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    spool_empties(&world).await;
    there.stop().await;
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_failed_transfers_files_give_way_and_its_retry_sends_them_again(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world(&pool, "spool-failed", 2).await;
    let far = Far::new(&mut world).await;
    // Something else is where its first file goes, which the Agent refuses.
    let in_the_way = far
        .root
        .join("Artist 0000/Album 00000 (1970)/01 - Track 1.flac");
    std::fs::create_dir_all(in_the_way.parent().unwrap()).unwrap();
    std::fs::write(&in_the_way, b"not ours").unwrap();
    let there = far.start(&world).await;

    let first = copy(&mut world, 0, &far).await;
    let failed = world.transferred(&first).await;
    assert_eq!(failed["state"], "failed", "{failed}");
    // What it sent is kept for a retry, while nothing else needs the room.
    assert_eq!(failed["spooled"], 1, "{failed}");
    assert_eq!(in_spool(&world).len(), 1);

    let second = copy(&mut world, 1, &far).await;
    let done = world.transferred(&second).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    same_there(&world, 1, &far);
    let failed = transfer(&mut world, &first).await;
    assert_eq!(failed["state"], "failed", "{failed}");
    assert_eq!(failed["spooled"], 0, "{failed}");
    spool_empties(&world).await;
    assert_eq!(std::fs::read(&in_the_way).unwrap(), b"not ours");

    std::fs::remove_file(&in_the_way).unwrap();
    status(
        world
            .browser
            .post(&format!("/api/transfers/{first}/retry"), None)
            .await,
        StatusCode::OK,
    );
    let done = world.transferred(&first).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    same_there(&world, 0, &far);
    spool_empties(&world).await;
    there.stop().await;
    world.agent.take().unwrap().stop().await;
}

/// A folder that can't be made fails a Transfer after as many tries as a file
/// that can't be put there does, on one Agent and between two (#1258).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_folder_that_cant_be_made_fails_its_transfer(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world_spooling(&pool, "spool-folder", 2, &[], 1 << 20).await;
    let far = Far::new(&mut world).await;
    let there = far.start(&world).await;
    let root = world.scratch.0.join("other");
    let near = Far {
        agent_id: world.agent_id,
        token: world.token.clone(),
        library: world.library("Other", world.agent_id, &root).await,
        root,
    };
    for to in [&far, &near] {
        // Something else has the name of the folder.
        let in_the_way = to.root.join("Artist 0000/Album 00000 (1970)");
        std::fs::create_dir_all(in_the_way.parent().unwrap()).unwrap();
        std::fs::write(&in_the_way, b"not ours").unwrap();

        let id = copy(&mut world, 0, to).await;
        let failed = world.transferred(&id).await;
        assert_eq!(failed["state"], "failed", "{failed}");
        let error = failed["error"].as_str().unwrap();
        assert!(error.contains("isn't a directory"), "{error}");
        let tries: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM transfer_jobs JOIN jobs j ON j.id = job_id
             WHERE transfer_id = $1 AND j.state = 'failed'",
        )
        .bind(id.as_i64().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(tries, i64::from(transfers::FAILURES_MAX));
        assert_eq!(std::fs::read(&in_the_way).unwrap(), b"not ours");

        // Another isn't held up by it.
        let second = copy(&mut world, 1, to).await;
        let done = world.transferred(&second).await;
        assert_eq!(done["state"], "succeeded", "{done}");
        same_there(&world, 1, to);

        std::fs::remove_file(&in_the_way).unwrap();
        let retry = format!("/api/transfers/{id}/retry");
        status(world.browser.post(&retry, None).await, StatusCode::OK);
        let done = world.transferred(&id).await;
        assert_eq!(done["state"], "succeeded", "{done}");
        same_there(&world, 0, to);
    }
    there.stop().await;
    world.agent.take().unwrap().stop().await;
}

/// The source's Agent is in the middle of sending a file when the Transfer
/// is cancelled: what comes after isn't taken, and its late word that it
/// sent the file takes no room.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn cancelling_during_an_upload_takes_nothing_more_of_it(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world(&pool, "spool-upload", 2).await;
    let far = Far::new(&mut world).await;
    // Its dry run needs the real Agent; the hand-driven one then sends.
    let holding = world.holding(0);
    let bulk = status(
        world
            .browser
            .post(
                &format!("/api/media-libraries/{}/bulk-jobs", world.library_id),
                Some(json!({"action": "copy", "holding_ids": [holding],
                            "target_media_library_id": far.library})),
            )
            .await,
        StatusCode::CREATED,
    );
    let bulk_id = id(&bulk);
    bulk_in(&mut world.browser, bulk_id, &["planned"]).await;
    world.agent.take().unwrap().stop().await;
    let (mut source, _) = world.server.connect(&world.token).await;
    status(
        world
            .browser
            .post(&format!("/api/bulk-jobs/{bulk_id}/execute"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    bulk_in(&mut world.browser, bulk_id, &["running"]).await;
    let first = world.items(bulk_id).await[0]["transfer_id"].clone();
    let job = source.take_job().await;
    let [
        Operation::Upload {
            path,
            transfer_file,
            ..
        },
    ] = job.operations.as_slice()
    else {
        panic!("not one upload: {job:?}")
    };
    let bytes = std::fs::read(path).unwrap();
    let relay = Relay::new(
        &Target::new(
            &format!("http://{}", world.server.address),
            world.token.clone(),
        )
        .unwrap(),
    )
    .unwrap();
    let half = relay
        .put(*transfer_file, 0, bytes[..100].to_vec())
        .await
        .unwrap();
    assert_eq!(half.received, 100);

    let cancelled = cancel(&mut world, &first).await;
    assert_eq!(cancelled["spooled"], 0, "{cancelled}");
    assert_eq!(in_spool(&world), Vec::<String>::new());
    // It is asked to stop.
    let asked = loop {
        if let ServerMessage::Command { command, .. } = source.receive().await
            && let Command::CancelJob { job_id } = command
        {
            break job_id;
        }
    };
    assert_eq!(asked, job.job_id);
    relay
        .put(*transfer_file, 100, bytes[100..].to_vec())
        .await
        .unwrap_err();
    relay
        .put(*transfer_file, 0, bytes.clone())
        .await
        .unwrap_err();
    assert_eq!(in_spool(&world), Vec::<String>::new());
    finish(&mut source, &job, vec![OperationOutcome::done(None)]).await;
    job_ended(&world, &job).await;
    let cancelled = transfer(&mut world, &first).await;
    assert_eq!(cancelled["spooled"], 0, "{cancelled}");
    drop(source);

    let there = far.start(&world).await;
    let here = RealAgent::start(&world.server, world.agent_id, &world.token, &world.root).await;
    let second = copy(&mut world, 1, &far).await;
    let done = world.transferred(&second).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    there.stop().await;
    here.stop().await;
}

/// The target's Agent is in the middle of a fetch when the Transfer is
/// cancelled, and gets the file there all the same: it goes to the trash
/// with the Holding, rather than staying as half an album.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_file_fetched_as_its_transfer_was_cancelled_goes_to_the_trash(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world(&pool, "spool-fetch", 2).await;
    let far = Far::new(&mut world).await;
    let first = copy(&mut world, 0, &far).await;
    spooled(&mut world, &first, 1).await;
    let (mut target, _) = world.server.connect(&far.token).await;
    let job = target.take_job().await;
    let Some(Operation::Download { to, .. }) = job.operations.last() else {
        panic!("not a download: {job:?}")
    };

    let cancelled = cancel(&mut world, &first).await;
    let holding = cancelled["target_holding_id"].as_i64().unwrap();
    assert_eq!(in_spool(&world), Vec::<String>::new());
    let from = world
        .root
        .join(library::many_folder(0))
        .join("01 - Track 1.flac");
    let to = PathBuf::from(to);
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::copy(&from, &to).unwrap();
    let hashes = discurator_agent::files::hash(&to).unwrap();
    let mut outcomes = vec![OperationOutcome::done(None); job.operations.len() - 1];
    outcomes.push(OperationOutcome::done(Some(hashes)));
    finish(&mut target, &job, outcomes).await;
    job_ended(&world, &job).await;
    drop(target);

    let there = far.start(&world).await;
    let mut left = StatusCode::OK;
    for _ in 0..1000 {
        left = world
            .browser
            .get(&format!("/api/holdings/{holding}"))
            .await
            .status;
        if left == StatusCode::NOT_FOUND {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(left, StatusCode::NOT_FOUND, "the Holding is forgotten");
    assert_eq!(tree(&far.root), Vec::<String>::new());
    let trash = status(
        world
            .browser
            .get(&format!("/api/media-libraries/{}/trash", far.library))
            .await,
        StatusCode::OK,
    );
    assert_eq!(trash["files"], 1, "{trash}");
    there.stop().await;
    world.agent.take().unwrap().stop().await;
}

/// What 1.8 and earlier left behind: a cancelled Transfer's files, still
/// counted, and files in the spool nothing needs.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_restart_clears_the_spool_of_what_no_transfer_needs(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world(&pool, "spool-restart", 2).await;
    let far = Far::new(&mut world).await;
    let first = copy(&mut world, 0, &far).await;
    spooled(&mut world, &first, 1).await;
    let second = copy(&mut world, 1, &far).await;
    // As 1.8 cancelled one: its file is still there, and still counts.
    sqlx::query("UPDATE transfers SET state = 'cancelled' WHERE id = $1")
        .bind(first.as_i64().unwrap())
        .execute(&world.server.state.db)
        .await
        .unwrap();
    let spool = world.scratch.0.join("data/transfers");
    std::fs::write(spool.join("999999.part"), b"stray").unwrap();
    std::fs::write(spool.join("README"), b"not the spool's").unwrap();

    transfers::resume(&world.server.state).await.unwrap();
    spooled(&mut world, &second, 1).await;
    let needed: i64 = sqlx::query_scalar(
        "SELECT id FROM transfer_files WHERE transfer_id = $1 AND state IN ('sent', 'fetching')",
    )
    .bind(second.as_i64().unwrap())
    .fetch_one(&world.server.state.db)
    .await
    .unwrap();
    assert_eq!(
        in_spool(&world),
        [format!("{needed}.part"), "README".to_owned()]
    );
    let cancelled = transfer(&mut world, &first).await;
    assert_eq!(cancelled["spooled"], 0, "{cancelled}");
    // A file a live Transfer still needs stays.
    transfers::resume(&world.server.state).await.unwrap();
    assert_eq!(in_spool(&world).len(), 2);
    world.agent.take().unwrap().stop().await;
}

fn lose(world: &World, name: &str) {
    std::fs::remove_file(world.scratch.0.join("data/transfers").join(name)).unwrap();
}

/// The spool has lost one of a Transfer's files and most of the other (#1279),
/// as when a database is restored without its data directory.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_the_spool_has_lost_is_sent_again(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world_spooling(&pool, "spool-lost", 1, &[], room_for(3)).await;
    let far = Far::new(&mut world).await;
    let made = copy(&mut world, 0, &far).await;
    spooled(&mut world, &made, 2).await;
    let there = in_spool(&world);
    lose(&world, &there[0]);
    std::fs::OpenOptions::new()
        .write(true)
        .open(world.scratch.0.join("data/transfers").join(&there[1]))
        .unwrap()
        .set_len(10)
        .unwrap();

    let agent = far.start(&world).await;
    let done = world.transferred(&made).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    same_there(&world, 0, &far);
    spool_empties(&world).await;
    agent.stop().await;
    world.agent.take().unwrap().stop().await;
}

/// The same for one that has failed, once it is retried.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_retry_sends_again_what_the_spool_has_lost(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world(&pool, "spool-lost-failed", 1).await;
    let far = Far::new(&mut world).await;
    let in_the_way = far
        .root
        .join("Artist 0000/Album 00000 (1970)/01 - Track 1.flac");
    std::fs::create_dir_all(in_the_way.parent().unwrap()).unwrap();
    std::fs::write(&in_the_way, b"not ours").unwrap();
    let agent = far.start(&world).await;
    let made = copy(&mut world, 0, &far).await;
    let failed = world.transferred(&made).await;
    assert_eq!(failed["state"], "failed", "{failed}");
    let there = in_spool(&world);
    assert_eq!(there.len(), 1);
    lose(&world, &there[0]);

    std::fs::remove_file(&in_the_way).unwrap();
    let retry = format!("/api/transfers/{made}/retry");
    status(world.browser.post(&retry, None).await, StatusCode::OK);
    let done = world.transferred(&made).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    let failures: i64 = sqlx::query_scalar(
        "SELECT sum(failures)::bigint FROM transfer_files WHERE transfer_id = $1",
    )
    .bind(made.as_i64().unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(failures, 0, "it was fetched before it was sent again");
    same_there(&world, 0, &far);
    spool_empties(&world).await;
    agent.stop().await;
    world.agent.take().unwrap().stop().await;
}
