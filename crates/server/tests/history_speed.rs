//! How long a save takes (#540): a Release saved over and over, and
//! confirming a few thousand Found albums' strong matches in one request.
//! The edit history records a Change for each, so this measures what it
//! adds. Ignored: run it by hand, in a release build (where
//! `history::check` is off), on this tree and on one from before, and
//! compare:
//!
//! ```text
//! cargo test --release -p discurator-server --test integration history_speed::a_release_save_and_confirming_strong_matches_take -- --ignored --exact --nocapture
//! ```

use crate::support;

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use discurator_agent::{
    drives::DriveSource,
    fixtures::library,
    library_roots::LibraryRoots,
    session::{self, Ended, Target},
};
use discurator_protocol::DriveReport;
use discurator_server::{
    agents::{self, NewAgent},
    connections::Heartbeat,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Response, agent::Server};
use tokio::{sync::watch, task::JoinHandle};

/// How many times the Release is saved.
const SAVES: usize = 200;
/// How many Found albums are confirmed at once (`CONFIRM_MAX`).
const ALBUMS: usize = 2_000;

fn status(response: Response, status: StatusCode) -> Value {
    assert_eq!(response.status, status, "{}", response.body);
    response.body
}

struct NoDrives;

impl DriveSource for NoDrives {
    fn drives(&self) -> anyhow::Result<Vec<DriveReport>> {
        Ok(Vec::new())
    }
}

struct Agent {
    _stop: watch::Sender<bool>,
    _task: JoinHandle<Ended>,
}

async fn agent(server: &Server, root: &Path) -> (i64, Agent) {
    let (agent, token) = agents::create(
        &server.state.db,
        NewAgent {
            name: "nas".to_owned(),
            can_rip: false,
            can_host_media_libraries: true,
        },
    )
    .await
    .unwrap();
    let target = Target::new(&format!("http://{}", server.address), token.into_string()).unwrap();
    let roots = LibraryRoots::new([root.to_path_buf()]).unwrap();
    let (stop, mut stopping) = watch::channel(false);
    let task = tokio::spawn(async move {
        let mut unconfirmed = session::Unconfirmed::default();
        session::run(&target, &NoDrives, &roots, &mut unconfirmed, &mut stopping).await
    });
    let wanted = json!([root.to_str().unwrap()]);
    for _ in 0..1500 {
        let record = server.agent_record(agent.id).await;
        if record["online"] == true && record["allowed_library_roots"] == wanted {
            return (
                agent.id,
                Agent {
                    _stop: stop,
                    _task: task,
                },
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the Agent never connected");
}

fn report(what: &str, mut times: Vec<Duration>) {
    times.sort();
    let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize].as_secs_f64() * 1000.0;
    println!(
        "{what}: median {:.2} ms, p90 {:.2} ms, over {}",
        at(0.5),
        at(0.9),
        times.len()
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
#[ignore = "measures: run it by hand in a release build"]
async fn a_release_save_and_confirming_strong_matches_take(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();

    // A Release of 2 Media of 12 Tracks, saved with its notes changed.
    let artist = status(
        browser
            .post("/api/artists", Some(json!({"name": {"original": "Band"}})))
            .await,
        StatusCode::CREATED,
    );
    let tracks: Vec<Value> = (1..=12)
        .map(|n| json!({"position": n, "title": {"original": format!("Track {n}")}}))
        .collect();
    let made = status(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "Album"},
                    "artist_credit": {"entries": [{"artist_id": artist["id"]}]},
                    "media": [
                        {"position": 1, "tracks": tracks},
                        {"position": 2, "tracks": tracks},
                    ],
                })),
            )
            .await,
        StatusCode::CREATED,
    );
    let id = made["id"].as_i64().unwrap();
    let media: Vec<Value> = made["media"]
        .as_array()
        .unwrap()
        .iter()
        .map(|medium| {
            json!({
                "id": medium["id"],
                "position": medium["position"],
                "tracks": medium["tracks"].as_array().unwrap().iter().map(|track| json!({
                    "id": track["id"],
                    "position": track["position"],
                    "title": {"original": track["title"]["original"]},
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let mut times = Vec::with_capacity(SAVES);
    for n in 0..SAVES {
        let body = json!({
            "title": {"original": "Album"},
            "artist_credit": {"entries": [{"artist_id": artist["id"]}]},
            "notes": format!("Save {n}"),
            "media": media,
        });
        let started = Instant::now();
        status(
            browser.put(&format!("/api/releases/{id}"), body).await,
            StatusCode::OK,
        );
        times.push(started.elapsed());
    }
    report("a Release save (24 Tracks)", times);

    // Releases with MusicBrainz IDs, and an album of each tagged with its
    // ID: strong matches.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"
        DO $$
        DECLARE n int; k int; t bigint; c bigint; r bigint; m bigint; a bigint;
        BEGIN
            INSERT INTO texts (original) VALUES ('Strong Artist') RETURNING id INTO t;
            INSERT INTO artists (name_id, sort_name) VALUES (t, 'Strong Artist') RETURNING id INTO a;
            FOR n IN 1..{ALBUMS} LOOP
                INSERT INTO texts (original) VALUES ('Strong ' || n) RETURNING id INTO t;
                INSERT INTO artist_credits DEFAULT VALUES RETURNING id INTO c;
                INSERT INTO artist_credit_entries (credit_id, position, artist_id) VALUES (c, 0, a);
                INSERT INTO releases (title_id, artist_credit_id, date, musicbrainz_id)
                VALUES (t, c, '1999', ('6f1c2e3d-4b5a-4c6d-8e7f-' || lpad(n::text, 12, '0'))::uuid)
                RETURNING id INTO r;
                INSERT INTO media (release_id, position, format) VALUES (r, 1, 'cd') RETURNING id INTO m;
                FOR k IN 1..2 LOOP
                    INSERT INTO texts (original) VALUES ('Track ' || k) RETURNING id INTO t;
                    INSERT INTO tracks (medium_id, position, number, title_id) VALUES (m, k, k::text, t);
                END LOOP;
            END LOOP;
        END $$
        "#
    )))
    .execute(&pool)
    .await
    .unwrap();
    let scratch: PathBuf =
        std::env::temp_dir().join(format!("discurator-history-speed-{}", std::process::id()));
    let root = scratch.join("music");
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    for n in 1..=ALBUMS {
        let mbid = format!("6f1c2e3d-4b5a-4c6d-8e7f-{n:012}");
        library::album_with(
            &root,
            &format!("Strong Artist/{n:05}"),
            (&format!("Strong {n}"), "Strong Artist", "1999"),
            &[("MUSICBRAINZ_ALBUMID", &mbid)],
            2,
            n,
        );
    }
    let digital = status(
        browser
            .post("/api/collections", Some(json!({"name": "Digital"})))
            .await,
        StatusCode::CREATED,
    );
    let (agent_id, _agent) = agent(&server, &root).await;
    let library = status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Music", "agent_id": agent_id,
                            "root_path": root.to_str().unwrap()})),
            )
            .await,
        StatusCode::CREATED,
    );
    let library_id = library["id"].as_i64().unwrap();
    let scan = status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/scans"),
                Some(json!({"look_up": false, "collection_id": digital["id"]})),
            )
            .await,
        StatusCode::CREATED,
    );
    let scan_id = scan["id"].as_i64().unwrap();
    let mut waited = 0;
    loop {
        let scan = status(
            browser.get(&format!("/api/scans/{scan_id}")).await,
            StatusCode::OK,
        );
        if scan["state"] != "running" && scan["unmatched"] == 0 {
            assert_eq!(scan["state"], "succeeded", "{scan}");
            break;
        }
        waited += 1;
        assert!(waited < 60_000, "the Scan never ended");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let started = Instant::now();
    let confirmed = status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/found-albums/confirm"),
                Some(json!({"strong": true})),
            )
            .await,
        StatusCode::OK,
    );
    let took = started.elapsed();
    assert_eq!(
        confirmed["confirmed"].as_array().unwrap().len(),
        ALBUMS,
        "{}",
        confirmed["skipped"]
    );
    println!(
        "confirming {ALBUMS} strong matches (a Holding and a Digital Copy each): {:.2} s, \
         {:.2} ms each",
        took.as_secs_f64(),
        took.as_secs_f64() * 1000.0 / ALBUMS as f64
    );
    let _ = std::fs::remove_dir_all(&scratch);
}
