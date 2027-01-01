//! What the lists of work find and how they sort (#1233): Jobs, Bulk jobs,
//! Transfers and a Bulk job's Holdings. The rows are written straight into
//! the database, since what is tested is only how they are read.

use std::collections::BTreeMap;

use axum::http::StatusCode;
use discurator_server::connections::Heartbeat;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::support::{Browser, Response, agent::Server};

#[track_caller]
fn status(response: Response, status: StatusCode) -> Value {
    assert_eq!(response.status, status, "{}", response.body);
    response.body
}

async fn number(pool: &PgPool, sql: &'static str, binds: &[i64]) -> i64 {
    let mut query = sqlx::query_scalar(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    query.fetch_one(pool).await.unwrap()
}

/// Two Agents, `nas` with the libraries Lossless and Vinyl, `car` with
/// Glovebox, and two Releases, each a Holding of Lossless.
struct World {
    _server: Server,
    browser: Browser,
    pool: PgPool,
    nas: i64,
    car: i64,
    lossless: i64,
    vinyl: i64,
    glovebox: i64,
    user: i64,
    /// 初恋, Hatsukoi, in `Utada/2018 - First`: its Release and Holding.
    hatsukoi: (i64, i64),
    /// Café Bleu, in a folder that doesn't say so.
    cafe: (i64, i64),
    /// What each row made is called here, by its list and id.
    names: BTreeMap<(&'static str, i64), &'static str>,
}

impl World {
    async fn new(pool: &PgPool) -> Self {
        let server = Server::start(pool, Heartbeat::default()).await;
        let mut browser = server.browser();
        let (nas, _) = server.register("nas").await;
        let (car, _) = server.register("car").await;
        let mut libraries = Vec::new();
        for (name, agent_id) in [("Lossless", nas), ("Vinyl", nas), ("Glovebox", car)] {
            libraries.push(
                sqlx::query_scalar::<_, i64>(
                    "INSERT INTO media_libraries
                         (name, agent_id, root_path, folder_pattern, medium_pattern, track_pattern)
                     VALUES ($1, $2, '/srv/' || $1, '{album}', '', '{track}') RETURNING id",
                )
                .bind(name)
                .bind(agent_id)
                .fetch_one(pool)
                .await
                .unwrap(),
            );
        }
        let artist = status(
            browser
                .post(
                    "/api/artists",
                    Some(json!({"name": {"original": "Somebody"}})),
                )
                .await,
            StatusCode::CREATED,
        );
        let mut albums = Vec::new();
        for (title, folder) in [
            (
                json!({"original": "初恋", "variants": [{"tag": "ja-Latn", "value": "Hatsukoi"}]}),
                "Utada/2018 - First",
            ),
            (json!({"original": "Café Bleu"}), "TSC/1984 - Album"),
        ] {
            let release = status(
                browser
                    .post(
                        "/api/releases",
                        Some(json!({
                            "title": title,
                            "artist_credit": {"entries": [{"artist_id": artist["id"]}]},
                            "media": [{"position": 1, "tracks": [
                                {"position": 1, "title": {"original": "One"}}]}],
                        })),
                    )
                    .await,
                StatusCode::CREATED,
            )["id"]
                .as_i64()
                .unwrap();
            let holding = sqlx::query_scalar(
                "INSERT INTO holdings (release_id, media_library_id, number, folder)
                 VALUES ($1, $2, 1, $3) RETURNING id",
            )
            .bind(release)
            .bind(libraries[0])
            .bind(folder)
            .fetch_one(pool)
            .await
            .unwrap();
            albums.push((release, holding));
        }
        let user = number(pool, "SELECT min(id) FROM users", &[]).await;
        Self {
            _server: server,
            browser,
            pool: pool.clone(),
            nas,
            car,
            lossless: libraries[0],
            vinyl: libraries[1],
            glovebox: libraries[2],
            user,
            hatsukoi: albums[0],
            cafe: albums[1],
            names: BTreeMap::new(),
        }
    }

    /// A Job in `library`, started by `by`: a User, the schedule or neither.
    async fn job(&mut self, name: &'static str, kind: &str, library: i64, by: &str) -> i64 {
        let id = sqlx::query_scalar(
            "INSERT INTO jobs (kind, agent_id, media_library_id, operations, operation_count,
                               created_by, scheduled, root_path)
             SELECT $1::job_kind, l.agent_id, l.id, '[]', 0, $3, $4, l.root_path
             FROM media_libraries l WHERE l.id = $2 RETURNING id",
        )
        .bind(kind)
        .bind(library)
        .bind((by == "user").then_some(self.user))
        .bind(by == "schedule")
        .fetch_one(&self.pool)
        .await
        .unwrap();
        self.names.insert(("jobs", id), name);
        id
    }

    async fn on(&self, job_id: i64, (release, holding): (i64, i64)) {
        sqlx::query(
            "INSERT INTO holding_jobs (job_id, release_id, holding_id) VALUES ($1, $2, $3)",
        )
        .bind(job_id)
        .bind(release)
        .bind(holding)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// The names of the rows `query` lists, in order, and the total it says.
    async fn list(&mut self, list: &'static str, query: &str) -> (Vec<&'static str>, i64) {
        let path = match list {
            "jobs" => "jobs",
            "bulk_jobs" => "bulk-jobs",
            _ => "transfers",
        };
        let page = status(
            self.browser.get(&format!("/api/{path}?{query}")).await,
            StatusCode::OK,
        );
        let rows = page[list].as_array().unwrap();
        let names = rows
            .iter()
            .map(|row| self.names[&(list, row["id"].as_i64().unwrap())])
            .collect();
        (names, page["total"].as_i64().unwrap())
    }

    /// `query` lists exactly `names`, in that order.
    async fn finds(&mut self, list: &'static str, query: &str, names: &[&str]) {
        let (found, total) = self.list(list, query).await;
        assert_eq!(found, names, "{list}?{query}");
        assert_eq!(total, names.len() as i64, "{list}?{query}");
    }

    async fn refuses(&mut self, uris: &[&str]) {
        for uri in uris {
            status(self.browser.get(uri).await, StatusCode::BAD_REQUEST);
        }
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn jobs_are_found_by_what_they_are_about(pool: PgPool) {
    let mut world = World::new(&pool).await;
    let w = &mut world;
    let retag = w.job("retag", "holding_retag", w.lossless, "server").await;
    w.on(retag, w.hatsukoi).await;
    let verify = w
        .job("verify", "holding_verify", w.lossless, "schedule")
        .await;
    w.on(verify, w.cafe).await;
    w.job("trash", "empty_trash", w.vinyl, "user").await;
    // A Transfer's, with the Holding only on the Transfer.
    let copy = w
        .job("copy", "transfer_download", w.glovebox, "server")
        .await;
    let transfer = number(
        &pool,
        "INSERT INTO transfers (kind, relayed, source_agent_id, source_media_library_id,
                                target_media_library_id, holding_id)
         VALUES ('copy', true, $1, $2, $3, $4) RETURNING id",
        &[w.nas, w.lossless, w.glovebox, w.hatsukoi.1],
    )
    .await;
    // A delivery's, whose Transfer has the Rip and no Holding.
    let rip = w
        .job("rip", "transfer_download", w.glovebox, "server")
        .await;
    let delivery = number(
        &pool,
        "WITH rip AS (INSERT INTO rips (verdict, verification, log, medium_id, origin)
                      SELECT 'secure', '{}', '', id, 'imported' FROM media WHERE release_id = $3 RETURNING id)
         INSERT INTO transfers (kind, relayed, source_agent_id, target_media_library_id, rip_id,
                                spool_name)
         SELECT 'rip', true, $1, $2, id, 'x' FROM rip RETURNING id",
        &[w.nas, w.glovebox, w.cafe.0],
    )
    .await;
    for (job, transfer) in [(copy, transfer), (rip, delivery)] {
        sqlx::query("INSERT INTO transfer_jobs (job_id, transfer_id) VALUES ($1, $2)")
            .bind(job)
            .bind(transfer)
            .execute(&pool)
            .await
            .unwrap();
    }
    // A Mirror's, for a Holding that is gone.
    let removal = w.job("removal", "mirror_removal", w.vinyl, "server").await;
    sqlx::query(
        "WITH gone AS (INSERT INTO removed_holdings
                           (media_library_id, release_id, release_title, folder, number)
                       VALUES ($1, $2, 'Café Bleu', 'Gone/Bleu', 1) RETURNING id)
         INSERT INTO following_jobs (job_id, media_library_id, removed_holding_id)
         SELECT $3, $1, id FROM gone",
    )
    .bind(w.vinyl)
    .bind(w.cafe.0)
    .bind(removal)
    .execute(&pool)
    .await
    .unwrap();
    // A survey, of a bulk job with Hatsukoi in it.
    let survey = w.job("survey", "bulk_survey", w.lossless, "user").await;
    sqlx::query(
        "WITH b AS (INSERT INTO bulk_jobs (media_library_id, action) VALUES ($1, 'rename') RETURNING id)
         INSERT INTO bulk_job_items (bulk_job_id, position, holding_id, folder, state, survey_job_id)
         SELECT id, 0, $2, 'Old', 'surveying', $3 FROM b",
    )
    .bind(w.lossless)
    .bind(w.hatsukoi.1)
    .bind(survey)
    .execute(&pool)
    .await
    .unwrap();

    let everything = [
        "survey", "removal", "rip", "copy", "trash", "verify", "retag",
    ];
    w.finds("jobs", "", &everything).await;
    w.finds("jobs", "q=%20", &everything).await;
    // By the title's Variant, its Original, and the folder.
    for q in ["hatsuKOI", "%E5%88%9D%E6%81%8B", "utada/2018"] {
        w.finds("jobs", &format!("q={q}"), &["survey", "copy", "retag"])
            .await;
    }
    // Without its accent, and with the folder of one that is gone.
    w.finds("jobs", "q=cafe", &["removal", "rip", "verify"])
        .await;
    w.finds("jobs", "q=gone/", &["removal"]).await;
    // By the library it is in. What is copied from it is found by its Holding.
    w.finds("jobs", "q=vinyl", &["removal", "trash"]).await;
    w.finds("jobs", "q=nothing+like+it", &[]).await;
    // A LIKE pattern is only text.
    w.finds("jobs", "q=%25", &[]).await;

    // Who started it, beside what `automatic` finds.
    let server = ["removal", "rip", "copy", "retag"];
    w.finds("jobs", "started_by=server", &server).await;
    w.finds("jobs", "automatic=true", &server).await;
    w.finds("jobs", "started_by=schedule", &["verify"]).await;
    w.finds(
        "jobs",
        "started_by=user&started_by=schedule",
        &["survey", "trash", "verify"],
    )
    .await;

    // The oldest first, and with every filter at once.
    let mut oldest = everything;
    oldest.reverse();
    w.finds("jobs", "order=asc", &oldest).await;
    w.finds("jobs", "order=desc", &everything).await;
    let agent = w.car;
    w.finds(
        "jobs",
        &format!("q=cafe&agent_id={agent}&started_by=server&order=asc&state=planned"),
        &["rip"],
    )
    .await;
    // A page of them, and past the last.
    assert_eq!(
        w.list("jobs", "q=cafe&order=asc&limit=1&offset=1").await,
        (vec!["rip"], 3)
    );
    assert_eq!(w.list("jobs", "q=cafe&offset=9").await, (vec![], 3));
    w.refuses(&["/api/jobs?started_by=me", "/api/jobs?order=up"])
        .await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn transfers_are_found_by_what_they_are_about(pool: PgPool) {
    let mut world = World::new(&pool).await;
    let w = &mut world;
    for (name, album, by) in [("old", w.hatsukoi, Some(w.user)), ("new", w.cafe, None)] {
        let id = sqlx::query_scalar(
            "INSERT INTO transfers (kind, relayed, source_agent_id, source_media_library_id,
                                    target_media_library_id, holding_id, created_by)
             VALUES ('copy', true, $1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(w.nas)
        .bind(w.lossless)
        .bind(w.glovebox)
        .bind(album.1)
        .bind(by)
        .fetch_one(&pool)
        .await
        .unwrap();
        w.names.insert(("transfers", id), name);
    }
    let within = number(
        &pool,
        "INSERT INTO transfers (kind, relayed, source_agent_id, source_media_library_id,
                                target_media_library_id, holding_id, created_by)
         VALUES ('move', false, $1, $2, $3, $4, $5) RETURNING id",
        &[w.nas, w.lossless, w.vinyl, w.cafe.1, w.user],
    )
    .await;
    w.names.insert(("transfers", within), "within");
    let delivery = number(
        &pool,
        "WITH rip AS (INSERT INTO rips (verdict, verification, log, medium_id, origin)
                      SELECT 'secure', '{}', '', id, 'imported' FROM media WHERE release_id = $3 RETURNING id)
         INSERT INTO transfers (kind, relayed, source_agent_id, target_media_library_id, rip_id,
                                spool_name)
         SELECT 'rip', true, $1, $2, id, 'x' FROM rip RETURNING id",
        &[w.nas, w.glovebox, w.hatsukoi.0],
    )
    .await;
    w.names.insert(("transfers", delivery), "delivery");
    // What a Mirror is sent stays out unless its kind is asked for.
    let follow = number(
        &pool,
        "INSERT INTO transfers (kind, relayed, source_agent_id, source_media_library_id,
                                target_media_library_id, target_holding_id)
         VALUES ('follow', true, $1, $2, $3, $4) RETURNING id",
        &[w.nas, w.lossless, w.glovebox, w.hatsukoi.1],
    )
    .await;
    w.names.insert(("transfers", follow), "follow");

    let everything = ["delivery", "within", "new", "old"];
    w.finds("transfers", "", &everything).await;
    w.finds("transfers", "q=hatsukoi", &["delivery", "old"])
        .await;
    w.finds("transfers", "q=hatsukoi&kind=follow", &["follow"])
        .await;
    w.finds("transfers", "q=1984", &["within", "new"]).await;
    // From or to a library, by its name.
    w.finds("transfers", "q=GLOVE", &["delivery", "new", "old"])
        .await;
    w.finds("transfers", "q=lossless", &["within", "new", "old"])
        .await;
    // From or to a library of the Agent's.
    let (nas, car) = (w.nas, w.car);
    w.finds("transfers", &format!("agent_id={nas}"), &everything)
        .await;
    w.finds(
        "transfers",
        &format!("agent_id={car}"),
        &["delivery", "new", "old"],
    )
    .await;
    w.finds("transfers", "started_by=user", &["within", "old"])
        .await;
    w.finds("transfers", "started_by=server", &["delivery", "new"])
        .await;
    w.finds("transfers", "started_by=schedule", &[]).await;
    w.finds(
        "transfers",
        "order=asc",
        &["old", "new", "within", "delivery"],
    )
    .await;
    assert_eq!(
        w.list("transfers", "order=asc&limit=2&offset=1").await,
        (vec!["new", "within"], 4)
    );
    w.refuses(&["/api/transfers?started_by=me", "/api/transfers?order=up"])
        .await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn bulk_jobs_are_found_by_what_they_are_about(pool: PgPool) {
    let mut world = World::new(&pool).await;
    let w = &mut world;
    for (name, library, target, action, by, scheduled, albums) in [
        (
            "rename",
            w.lossless,
            None,
            "rename",
            Some(w.user),
            false,
            vec![(w.hatsukoi.1, "Hikaru/Before"), (w.cafe.1, "TSC/Before")],
        ),
        ("verify", w.vinyl, None, "verify", None, true, vec![]),
        (
            "copy",
            w.lossless,
            Some(w.glovebox),
            "copy",
            None,
            false,
            vec![(w.cafe.1, "TSC/Before")],
        ),
    ] {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO bulk_jobs (media_library_id, target_media_library_id, action, state,
                                    created_by, scheduled_for)
             VALUES ($1, $2, $3::bulk_job_action, 'planned', $4, CASE WHEN $5 THEN now() END)
             RETURNING id",
        )
        .bind(library)
        .bind(target)
        .bind(action)
        .bind(by)
        .bind(scheduled)
        .fetch_one(&pool)
        .await
        .unwrap();
        for ((holding, folder), position) in albums.into_iter().zip(0_i32..) {
            sqlx::query(
                "INSERT INTO bulk_job_items (bulk_job_id, position, holding_id, folder, state)
                 VALUES ($1, $2, $3, $4, 'planned')",
            )
            .bind(id)
            .bind(position)
            .bind(holding)
            .bind(folder)
            .execute(&pool)
            .await
            .unwrap();
        }
        w.names.insert(("bulk_jobs", id), name);
    }

    w.finds("bulk_jobs", "", &["copy", "verify", "rename"])
        .await;
    w.finds("bulk_jobs", "q=Hatsukoi", &["rename"]).await;
    // The folder it was in, and the one it is in now.
    w.finds("bulk_jobs", "q=tsc/before", &["copy", "rename"])
        .await;
    w.finds("bulk_jobs", "q=2018", &["rename"]).await;
    w.finds("bulk_jobs", "q=vinyl", &["verify"]).await;
    w.finds("bulk_jobs", "q=glovebox", &["copy"]).await;
    // Counted over all its Holdings, not only those that match.
    let page = status(
        w.browser.get("/api/bulk-jobs?q=hatsukoi").await,
        StatusCode::OK,
    );
    assert_eq!(page["bulk_jobs"][0]["counts"]["holdings"], 2, "{page}");
    let (nas, car) = (w.nas, w.car);
    w.finds(
        "bulk_jobs",
        &format!("agent_id={nas}"),
        &["copy", "verify", "rename"],
    )
    .await;
    w.finds("bulk_jobs", &format!("agent_id={car}"), &["copy"])
        .await;
    w.finds("bulk_jobs", "started_by=user", &["rename"]).await;
    w.finds("bulk_jobs", "started_by=schedule", &["verify"])
        .await;
    w.finds("bulk_jobs", "started_by=server", &["copy"]).await;
    w.finds("bulk_jobs", "order=asc", &["rename", "verify", "copy"])
        .await;
    w.finds(
        "bulk_jobs",
        "active=true&q=tsc&order=asc",
        &["rename", "copy"],
    )
    .await;
    w.refuses(&["/api/bulk-jobs?started_by=me", "/api/bulk-jobs?order=up"])
        .await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_bulk_jobs_holdings_are_filtered_and_sorted(pool: PgPool) {
    let mut world = World::new(&pool).await;
    let w = &mut world;
    // In order: what it was called, where its plan puts it, how many files
    // move and how many others there are, and where it is.
    let rows = [
        ("b/old", Some(("D/new", 3, 0)), "job", Some("succeeded")),
        ("C/old", Some(("C/new", 12, 2)), "job", Some("failed")),
        ("é/old", None, "skipped", None),
        ("a/old", Some(("a/new", 1, 5)), "job", Some("running")),
        ("e/old", None, "surveying", None),
    ];
    let id: i64 = number(
        &pool,
        "INSERT INTO bulk_jobs (media_library_id, action, state) VALUES ($1, 'rename', 'executed')
         RETURNING id",
        &[w.lossless],
    )
    .await;
    for ((folder, plan, state, job), position) in rows.into_iter().zip(0_i32..) {
        let job_id = match job {
            Some(ended) => {
                let job_id = w.job("item", "holding_rename", w.lossless, "user").await;
                sqlx::query(
                    "UPDATE jobs SET state = $2::job_state,
                         finished_at = CASE WHEN $2 <> 'running' THEN now() END WHERE id = $1",
                )
                .bind(job_id)
                .bind(ended)
                .execute(&pool)
                .await
                .unwrap();
                Some(job_id)
            }
            None => None,
        };
        let plan = plan.map(|(new, moves, others)| {
            json!({
                "steps": [],
                "old_folder": folder,
                "new_folder": new,
                "moves": vec![json!({"from": "x", "to": "y"}); moves],
                "files": [],
                "skipped": [],
                "left_behind": vec![json!({"path": "z", "kind": "file", "fate": "left"}); others],
            })
        });
        sqlx::query(
            "INSERT INTO bulk_job_items (bulk_job_id, position, folder, state, plan, job_id)
             VALUES ($1, $2, $3, $4::bulk_item_state, $5, $6)",
        )
        .bind(id)
        .bind(position)
        .bind(folder)
        .bind(state)
        .bind(plan)
        .bind(job_id)
        .execute(&pool)
        .await
        .unwrap();
    }
    for (query, positions) in [
        ("", &[0, 1, 2, 3, 4][..]),
        ("order=desc", &[4, 3, 2, 1, 0]),
        // By where they go, else where they are.
        ("sort=folder", &[3, 1, 0, 4, 2]),
        ("sort=folder&order=desc", &[2, 4, 0, 1, 3]),
        // Those without a plan last either way.
        ("sort=files", &[3, 0, 1, 2, 4]),
        ("sort=files&order=desc", &[1, 0, 3, 2, 4]),
        ("sort=other_files", &[0, 1, 3, 2, 4]),
        ("sort=other_files&order=desc", &[3, 1, 0, 2, 4]),
        ("sort=state", &[4, 3, 0, 2, 1]),
        ("sort=state&order=desc", &[1, 2, 0, 3, 4]),
        // The folder it was in and the one it goes to, without the accent.
        ("q=A/NEW", &[3]),
        ("q=b/old", &[0]),
        ("q=e/old", &[2, 4]),
        ("q=old&sort=files&failed=true", &[1]),
        ("q=x", &[]),
    ] {
        let page = status(
            w.browser
                .get(&format!("/api/bulk-jobs/{id}/items?{query}"))
                .await,
            StatusCode::OK,
        );
        let found: Vec<i64> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["position"].as_i64().unwrap())
            .collect();
        assert_eq!(found, positions, "{query}");
        assert_eq!(page["total"], positions.len(), "{query}");
    }
    // One item is still found by its position.
    let item = status(
        w.browser.get(&format!("/api/bulk-jobs/{id}/items/3")).await,
        StatusCode::OK,
    );
    assert_eq!(item["folder"], "a/old");
    let uri = format!("/api/bulk-jobs/{id}/items?sort=size");
    w.refuses(&[&uri]).await;

    // A verify's are the files it checks, and those it leaves out.
    let verify = number(
        &pool,
        "INSERT INTO bulk_jobs (media_library_id, action, state) VALUES ($1, 'verify', 'planned')
         RETURNING id",
        &[w.lossless],
    )
    .await;
    for (position, files, left_out) in [(0, 2, 1), (1, 1, 3)] {
        sqlx::query(
            "INSERT INTO bulk_job_items (bulk_job_id, position, folder, state, plan)
             VALUES ($1, $2, 'v', 'planned', $3)",
        )
        .bind(verify)
        .bind(position)
        .bind(json!({
            "steps": [], "old_folder": "v", "new_folder": "v", "moves": [], "left_behind": [],
            "files": vec!["f"; files],
            "skipped": vec![json!({"path": "s", "why": "excluded"}); left_out],
        }))
        .execute(&pool)
        .await
        .unwrap();
    }
    for (sort, first) in [("files", 1), ("other_files", 0)] {
        let page = status(
            w.browser
                .get(&format!("/api/bulk-jobs/{verify}/items?sort={sort}"))
                .await,
            StatusCode::OK,
        );
        assert_eq!(page["items"][0]["position"], first, "{sort}: {page}");
    }
}
