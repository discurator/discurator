//! Backups restore whole (#1089): a migrated database with data in it is
//! dumped and restored with the commands `docs/guide/backups.md` gives, with
//! no error and every row back.
//!
//! The commands are `pg_dump` and `pg_restore` of the server's own major
//! version: from the `PATH` (as in CI), or else those in the PostgreSQL
//! container, through `docker exec`. That container is the dev database's
//! unless `DISCURATOR_TEST_PG_CONTAINER` names another.

use std::{
    collections::BTreeMap,
    io::Write,
    process::{Command, Output, Stdio},
};

use serde_json::Value;
use sqlx::{AssertSqlSafe, ConnectOptions, PgConnection, PgPool};

/// Where `pg_dump` and `pg_restore` are run.
enum Tools {
    /// From the `PATH`, connecting with this URL.
    Path { url: String },
    /// In this container, connecting as this user, as the guide does.
    Container { name: String, user: String },
}

impl Tools {
    async fn for_server(pool: &PgPool) -> Self {
        let version: String = sqlx::query_scalar("SHOW server_version_num")
            .fetch_one(pool)
            .await
            .unwrap();
        let major = (version.parse::<u32>().unwrap() / 10_000).to_string();
        // Only the same major version: an older pg_dump refuses the server,
        // and a newer one's dump may set what the server doesn't know.
        let on_path = ["pg_dump", "pg_restore"].iter().all(|tool| {
            // "pg_dump (PostgreSQL) 18.6 (Debian 18.6-1.pgdg13+2)"
            Command::new(tool)
                .arg("--version")
                .output()
                .is_ok_and(|output| {
                    String::from_utf8_lossy(&output.stdout)
                        .split_whitespace()
                        .nth(2)
                        .and_then(|version| version.split('.').next())
                        == Some(&major)
                })
        });
        let mut url = url::Url::parse(
            &std::env::var("DATABASE_URL").expect("#[sqlx::test] needs DATABASE_URL"),
        )
        .unwrap();
        if on_path {
            url.set_path(&database(pool));
            return Self::Path { url: url.into() };
        }
        let name = std::env::var("DISCURATOR_TEST_PG_CONTAINER")
            .unwrap_or_else(|_| "discurator-dev-pg".to_owned());
        let found = Command::new("docker")
            .args(["exec", &name, "pg_dump", "--version"])
            .output()
            .is_ok_and(|output| output.status.success());
        assert!(
            found,
            "this test needs pg_dump and pg_restore {major}: on the PATH, or in the PostgreSQL \
             container, which DISCURATOR_TEST_PG_CONTAINER names ({name:?} isn't it)"
        );
        Self::Container {
            name,
            user: url.username().to_owned(),
        }
    }

    fn command(&self, tool: &str) -> Command {
        match self {
            Self::Path { .. } => Command::new(tool),
            Self::Container { name, user } => {
                let mut command = Command::new("docker");
                command.args(["exec", "-i", name, tool, "-U", user]);
                command
            }
        }
    }

    /// The guide's `pg_dump -U discurator -Fc discurator`.
    fn dump(&self, database: &str) -> Vec<u8> {
        let mut command = self.command("pg_dump");
        command.arg("-Fc").arg(match self {
            Self::Path { url } => url,
            Self::Container { .. } => database,
        });
        let output = command.output().unwrap();
        succeeded("pg_dump", &output);
        output.stdout
    }

    /// The guide's `pg_restore -U discurator -d discurator --clean
    /// --if-exists`, which must have nothing to complain about.
    fn restore(&self, database: &str, dump: &[u8]) {
        let mut command = self.command("pg_restore");
        command
            .arg("-d")
            .arg(match self {
                Self::Path { url } => url,
                Self::Container { .. } => database,
            })
            .args(["--clean", "--if-exists"]);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // When pg_restore ends early this fails, and its status says why.
        let _ = child.stdin.take().unwrap().write_all(dump);
        succeeded("pg_restore", &child.wait_with_output().unwrap());
    }
}

const PODMAN_NOTICE: &str =
    "Emulate Docker CLI using podman. Create /etc/containers/nodocker to quiet msg.\n";

/// That the command succeeded and wrote nothing on stderr. `pg_restore`
/// carries on after an error, and says so there.
fn succeeded(tool: &str, output: &Output) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    // Podman's `docker` starts by saying what it is.
    let stderr = stderr.trim_start_matches(PODMAN_NOTICE);
    assert!(
        output.status.success() && stderr.is_empty(),
        "{tool}: {}\n{stderr}",
        output.status
    );
}

fn database(pool: &PgPool) -> String {
    pool.connect_options().get_database().unwrap().to_owned()
}

/// A connection of its own: the pool's remember types and statements of the
/// tables a restore has replaced.
async fn connect(pool: &PgPool) -> PgConnection {
    pool.connect_options().connect().await.unwrap()
}

/// Every table's rows (how many, and a digest of them all, generated columns
/// too), and every sequence's last value.
async fn contents(pool: &PgPool) -> BTreeMap<String, (i64, String)> {
    let mut db = connect(pool).await;
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename::text FROM pg_tables WHERE schemaname = 'public' ORDER BY 1",
    )
    .fetch_all(&mut db)
    .await
    .unwrap();
    let mut contents = BTreeMap::new();
    for table in tables {
        let rows: (i64, String) = sqlx::query_as(AssertSqlSafe(format!(
            "SELECT count(*), coalesce(md5(string_agg(t::text, E'\\n' ORDER BY t::text)), '') \
             FROM public.\"{table}\" t"
        )))
        .fetch_one(&mut db)
        .await
        .unwrap();
        contents.insert(table, rows);
    }
    let sequences: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT sequencename::text, last_value FROM pg_sequences WHERE schemaname = 'public'",
    )
    .fetch_all(&mut db)
    .await
    .unwrap();
    for (sequence, last) in sequences {
        contents.insert(sequence, (last.unwrap_or(0), String::new()));
    }
    contents
}

/// The seeded household, with Snapshots of both sources on its Releases.
async fn fill(pool: &PgPool) {
    sqlx::raw_sql(include_str!("fixtures/seed.sql"))
        .execute(pool)
        .await
        .unwrap();
    for (offset, source, document) in [
        (
            0,
            "musicbrainz",
            include_str!("fixtures/musicbrainz/release-1d231286-61e1-45b4-8d83-a83638088cb4.json"),
        ),
        (
            1,
            "discogs",
            include_str!("fixtures/discogs/release-1516285.json"),
        ),
        (
            2,
            "discogs",
            include_str!("fixtures/discogs/release-7789130.json"),
        ),
    ] {
        let document: Value = serde_json::from_str(document).unwrap();
        sqlx::query(
            "INSERT INTO source_snapshots (release_id, source, external_id, payload)
             SELECT id, $2::text::metadata_source, btrim(($3::jsonb->'id')::text, '\"'), $3
             FROM releases ORDER BY id OFFSET $1 LIMIT 1",
        )
        .bind(i64::from(offset))
        .bind(source)
        .bind(document)
        .execute(pool)
        .await
        .unwrap();
    }
    // A bulk job's items count the files in their plans.
    sqlx::query(
        "WITH agent AS (
             INSERT INTO agents (name, can_rip, can_host_media_libraries, token_hash)
             VALUES ('backed up', false, true, '\\x00') RETURNING id
         ), library AS (
             INSERT INTO media_libraries (name, agent_id, root_path, folder_pattern,
                                          medium_pattern, track_pattern)
             SELECT 'Backed up', id, '/srv/backed-up', '<album>', '', '<title>' FROM agent
             RETURNING id
         ), bulk AS (
             INSERT INTO bulk_jobs (media_library_id, action) SELECT id, 'verify' FROM library
             RETURNING id
         )
         INSERT INTO bulk_job_items (bulk_job_id, position, folder, state, plan)
         SELECT bulk.id, position, 'Album', 'planned', plan
         FROM bulk, (VALUES (0, '{\"files\": [\"a.flac\", \"b.flac\"]}'::jsonb), (1, NULL)) p (position, plan)",
    )
    .execute(pool)
    .await
    .unwrap();
    // A Change's name is kept folded, for finding it.
    sqlx::query(
        "WITH made AS (INSERT INTO change_sets (key, via) VALUES (gen_random_uuid(), 'system')
                       RETURNING id)
         INSERT INTO changes (change_set_id, object, object_id, action, revision, label, fields)
         SELECT id, 'location', 1, 'created', 1, 'Étagère', '{}' FROM made",
    )
    .execute(pool)
    .await
    .unwrap();
    // Restoring a row runs its table's generated columns' functions, so
    // every table that has one needs rows here.
    let generated: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT table_name::text FROM information_schema.columns
         WHERE table_schema = 'public' AND is_generated = 'ALWAYS'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    for table in generated {
        let rows: i64 =
            sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM \"{table}\"")))
                .fetch_one(pool)
                .await
                .unwrap();
        assert!(rows > 0, "no rows in {table}, which has a generated column");
    }
    let codes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM source_snapshots WHERE catalogue_codes <> '{}'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(codes, 3);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_restored_dump_has_every_row(pool: PgPool) {
    fill(&pool).await;
    let tools = Tools::for_server(&pool).await;
    let database = database(&pool);
    let before = contents(&pool).await;
    let dump = tools.dump(&database);

    // Over a database that has everything, as a test instance is refreshed.
    tools.restore(&database, &dump);
    assert_eq!(contents(&pool).await, before);

    // Into an empty one, as on a new host.
    sqlx::raw_sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public")
        .execute(&mut connect(&pool).await)
        .await
        .unwrap();
    assert_eq!(contents(&pool).await, BTreeMap::new());
    tools.restore(&database, &dump);
    assert_eq!(contents(&pool).await, before);
}
