//! An edit of a track's tags or cover reaches a Mirror on another Agent
//! without its audio (#1173, ADR 0021): two real Agents, a FLAC and an MP3
//! file whose metadata grows, shrinks and stays as long, also when edits were
//! missed, the files renamed at once, or the line cut. What was sent is
//! counted on the line. Where it can't be put around the audio the Mirror
//! has, the whole file is sent, which is no failure. Every file ends hash for
//! hash.

use std::path::PathBuf;

use discurator_protocol::Verdict;
use discurator_server::{AppState, following};
use serde_json::Value;
use sqlx::PgPool;

use crate::{
    holdings::{World, catalogue, sha256, staged},
    mirrors::{self, Mirror, hold},
    mirrors_apart::{Far, Line, apart, follows, long, near, near_away, nothing_left},
};

/// How long each track's audio is, about.
const AUDIO: usize = 1 << 20;

/// What of a track isn't audio, in bytes.
#[derive(Clone, Copy, Default)]
struct Edit {
    tags: usize,
    cover: usize,
    padding: usize,
    /// What it is filled with.
    fill: u8,
}

/// A track of the source's, a FLAC or an MP3 file.
struct Track {
    id: i64,
    path: String,
    mp3: bool,
    audio: Vec<u8>,
}

impl Track {
    /// The whole file.
    fn bytes(&self, edit: Edit) -> Vec<u8> {
        let mut bytes;
        if self.mp3 {
            let size = edit.tags + edit.cover + edit.padding;
            bytes = b"ID3\x04\0\0".to_vec();
            bytes.extend([21, 14, 7, 0].map(|shift| (size >> shift) as u8 & 0x7f));
            bytes.resize(bytes.len() + edit.tags + edit.cover, edit.fill);
            bytes.resize(bytes.len() + edit.padding, 0);
            bytes.extend(&self.audio);
            if edit.tags > 0 {
                bytes.extend(b"TAG");
                bytes.resize(bytes.len() + 125, edit.fill);
            }
        } else {
            bytes = b"fLaC".to_vec();
            for (kind, size, fill) in [
                (0, 34, 1),
                (4, edit.tags, edit.fill),
                (6, edit.cover, edit.fill),
                (0x81, edit.padding, 0),
            ] {
                bytes.push(kind);
                bytes.extend(&(size as u32).to_be_bytes()[1..]);
                bytes.resize(bytes.len() + size, fill);
            }
            bytes.extend(&self.audio);
        }
        bytes
    }

    /// Make the file this, and its row say so, as an edit of the source's
    /// would. How much of it isn't audio.
    async fn edit(&self, pool: &PgPool, source: &(i64, PathBuf), edit: Edit) -> usize {
        let bytes = self.bytes(edit);
        let path: String = sqlx::query_scalar(
            "UPDATE library_files SET size = $2, sha256 = $3, audio_sha256 = $4, audio_format = $5
             WHERE id = $1 RETURNING path",
        )
        .bind(self.id)
        .bind(bytes.len() as i64)
        .bind(sha256(&bytes).to_string())
        .bind(sha256(&self.audio).to_string())
        .bind(if self.mp3 { "mp3" } else { "flac" })
        .fetch_one(pool)
        .await
        .unwrap();
        std::fs::write(source.1.join(path), &bytes).unwrap();
        bytes.len() - self.audio.len()
    }
}

/// The world of the test: its album is in step, and both Agents are at the
/// end of a line.
struct Both {
    world: World,
    mirror: Mirror,
    far: Far,
    near: Line,
    tracks: [Track; 2],
}

impl Both {
    async fn new(pool: &PgPool, name: &str) -> Self {
        let (mut world, mirror, far) = apart(pool, name, 64 << 20).await;
        let source = mirror.source.clone();
        let line = Line::new(world.server.address).await;
        near_away(&mut world).await;
        near(&mut world, Some(&line)).await;
        hold(pool, &mirror, true).await;
        let album = catalogue(&mut world.browser, "Field Recordings").await;
        world
            .rip(&staged(
                album.discs[0],
                &source,
                &[b"\xff\xf8one", b"\xff\xf8two"],
                Verdict::Accurate,
            ))
            .await;
        world.settle().await;
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id, path FROM library_files WHERE media_library_id = $1 ORDER BY path",
        )
        .bind(source.0)
        .fetch_all(pool)
        .await
        .unwrap();
        let [(one, flac), (two, was)] = rows.try_into().unwrap();
        // The second is an MP3 file from now on.
        let mp3 = was.replace(".flac", ".mp3");
        std::fs::rename(source.1.join(&was), source.1.join(&mp3)).unwrap();
        sqlx::query("UPDATE library_files SET path = $2 WHERE id = $1")
            .bind(two)
            .bind(&mp3)
            .execute(pool)
            .await
            .unwrap();
        let tracks = [
            Track {
                id: one,
                path: flac,
                mp3: false,
                audio: long(AUDIO, 1),
            },
            Track {
                id: two,
                path: mp3,
                mp3: true,
                audio: discurator_agent::testing::silent_mp3(AUDIO / 417),
            },
        ];
        let mut both = Self {
            world,
            mirror,
            far,
            near: line,
            tracks,
        };
        both.edit(pool, Edit::default()).await;
        both.in_step(pool).await;
        assert_eq!(both.sent_so(pool, true).await, 0);
        both
    }

    fn state(&self) -> AppState {
        self.world.server.state.clone()
    }

    /// Edit both tracks while the Mirror is held: what of them isn't audio.
    async fn edit(&mut self, pool: &PgPool, edit: Edit) -> i64 {
        hold(pool, &self.mirror, true).await;
        let mut size = 0;
        for track in &self.tracks {
            size += track.edit(pool, &self.mirror.source, edit).await;
        }
        following::check(&self.state(), self.mirror.id)
            .await
            .unwrap();
        size as i64
    }

    /// How far the Mirror is behind, as the API says it. The background check
    /// may have looked before an edit and written its figure after the
    /// edit's own check (#1298), so this waits until it is what a check now
    /// finds.
    async fn behind(&mut self) -> Value {
        let mut told = Value::Null;
        for _ in 0..500 {
            let differences = following::check(&self.state(), self.mirror.id)
                .await
                .unwrap();
            let found = serde_json::to_value(following::Behind::of(&differences)).unwrap();
            told = follows(&mut self.world, &self.mirror).await["behind"].clone();
            if told == found {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        told
    }

    async fn in_step(&mut self, pool: &PgPool) {
        hold(pool, &self.mirror, false).await;
        self.mirror.in_step(&self.state()).await;
        nothing_left(&self.world, &self.mirror);
        assert_eq!(count(pool, "following_failures").await, 0);
        assert_eq!(count(pool, "jobs WHERE state = 'failed'").await, 0);
    }

    /// How many files were sent without their audio, or whole.
    async fn sent_so(&self, pool: &PgPool, without: bool) -> i64 {
        let not = if without { "NOT " } else { "" };
        count(
            pool,
            &format!("transfer_files WHERE whole_size IS {not}NULL AND state = 'placed'"),
        )
        .await
    }

    async fn stop(self) {
        self.far.agent.unwrap().stop().await;
        self.world.agent.stop().await;
    }
}

async fn count(pool: &PgPool, what: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {what}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Each line of the jobs' logs about a file sent whole after all.
async fn fallbacks(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT message FROM job_log WHERE message LIKE 'the whole of %' ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_edit_of_tags_or_a_cover_is_sent_without_the_audio(pool: PgPool) {
    let mut both = Both::new(&pool, "metadata-only").await;
    let mut sent = 0;
    for (what, tags, cover, padding) in [
        ("they grow", 4_000, 0, 0),
        ("padding", 500, 0, 5_000),
        ("inside the padding", 2_500, 0, 3_000),
        ("a new cover", 2_500, 90_000, 0),
        ("another as big", 2_500, 90_000, 0),
        ("they shrink", 10, 0, 0),
    ] {
        sent += 2;
        let edit = Edit {
            tags,
            cover,
            padding,
            fill: sent as u8,
        };
        // Each has 8 bytes before it.
        let metadata = both.edit(&pool, edit).await + 16;
        let behind = both.behind().await;
        assert_eq!(behind["bytes"], metadata, "{what}: {behind}");
        assert_eq!(behind["files"], 2, "{what}: {behind}");
        let before = (both.near.passed(), both.far.line.passed());
        both.in_step(&pool).await;
        assert_eq!(both.sent_so(&pool, true).await, sent, "{what}");
        for (line, before) in [(&both.near, before.0), (&both.far.line, before.1)] {
            let passed = line.passed() - before;
            // The jobs themselves are some of it.
            assert!(
                passed > metadata && passed < metadata + 64 * 1024,
                "{what}: {passed} bytes for {metadata}, of an album of {}",
                2 * AUDIO
            );
        }
    }

    // Edits missed while the Mirror's Agent was away.
    both.far.stop().await;
    for fill in 100..103 {
        let edit = Edit {
            tags: 700 * usize::from(fill - 99),
            cover: 2_000,
            padding: 0,
            fill,
        };
        both.edit(&pool, edit).await;
    }
    hold(&pool, &both.mirror, false).await;
    both.far.start(&both.world.server).await;
    both.in_step(&pool).await;
    sent += 2;
    assert_eq!(both.sent_so(&pool, true).await, sent);

    // Renamed as well.
    let edit = Edit {
        tags: 300,
        fill: 110,
        ..Edit::default()
    };
    both.edit(&pool, edit).await;
    let library = both.mirror.source.0;
    mirrors::rename_all(&mut both.world, library, "{album}/{album_artist}").await;
    both.world.settle().await;
    both.in_step(&pool).await;
    sent += 2;
    assert_eq!(both.sent_so(&pool, true).await, sent);
    let there = mirrors::files(&both.mirror.root);
    assert!(both.tracks.iter().all(|it| !there.contains_key(&it.path)));

    // Nothing of an edit is kept, and nothing went whole but the first.
    assert_eq!(mirrors::trash(&both.mirror.root), Vec::<String>::new());
    assert_eq!(both.sent_so(&pool, false).await, 2);
    assert_eq!(fallbacks(&pool).await, Vec::<String>::new());

    // An Agent that doesn't know of it gets whole files.
    for agent_id in [both.world.agent_id, both.far.agent_id] {
        let able: Vec<String> = sqlx::query_scalar("SELECT features FROM agents WHERE id = $1")
            .bind(agent_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        let features = |features: Vec<String>| {
            sqlx::query("UPDATE agents SET features = $2 WHERE id = $1")
                .bind(agent_id)
                .bind(features)
                .execute(&pool)
        };
        features(vec!["mirrors".to_owned()]).await.unwrap();
        let whole = sent_whole(&mut both, &pool, agent_id as u8).await;
        assert!(whole > 2 * AUDIO as i64 - 1000, "{whole}");
        features(able).await.unwrap();
    }
    assert_eq!(both.sent_so(&pool, true).await, sent);
    both.stop().await;
}

/// Edit both tracks, and bring them in step: how much was behind.
async fn sent_whole(both: &mut Both, pool: &PgPool, fill: u8) -> i64 {
    let edit = Edit {
        tags: 100,
        fill,
        ..Edit::default()
    };
    both.edit(pool, edit).await;
    let bytes = both.behind().await["bytes"].as_i64().unwrap();
    both.in_step(pool).await;
    bytes
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_cover_cut_off_in_the_middle_goes_on_where_it_was(pool: PgPool) {
    const COVER: usize = 3 << 20;
    let mut both = Both::new(&pool, "metadata-only-cut").await;
    for (round, (sending, kill)) in [(true, false), (false, false), (false, true)]
        .into_iter()
        .enumerate()
    {
        let edit = Edit {
            tags: 50,
            cover: COVER,
            padding: 0,
            fill: round as u8 + 1,
        };
        // Only the first track, so that what is cut is its cover.
        hold(&pool, &both.mirror, true).await;
        both.tracks[round % 2]
            .edit(&pool, &both.mirror.source, edit)
            .await;
        let line = if sending { &both.near } else { &both.far.line };
        line.break_after(COVER as i64 / 2);
        hold(&pool, &both.mirror, false).await;
        line.has_broken().await;
        if kill {
            both.far.agent.take().unwrap().task.abort();
            both.far.line.mend();
            both.far.start(&both.world.server).await;
        } else {
            line.mend();
        }
        both.mirror.in_step(&both.state()).await;
        nothing_left(&both.world, &both.mirror);
        assert_eq!(count(&pool, "following_failures").await, 0);
        assert_eq!(both.sent_so(&pool, true).await, round as i64 + 1);
    }
    assert_eq!(fallbacks(&pool).await, Vec::<String>::new());
    both.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_cant_be_put_around_the_audio_is_sent_whole(pool: PgPool) {
    let mut both = Both::new(&pool, "metadata-only-whole").await;
    let edit = |fill| Edit {
        tags: 400,
        fill,
        ..Edit::default()
    };
    both.edit(&pool, edit(1)).await;
    both.in_step(&pool).await;
    assert_eq!(both.sent_so(&pool, true).await, 2);

    // The Mirror's copies are damaged, and no verify has found it: one in
    // its tags, and one in its audio.
    for (track, at) in both.tracks.iter().zip([60, AUDIO / 2]) {
        let path = both.mirror.root.join(&track.path);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[at] ^= 0xff;
        std::fs::write(&path, bytes).unwrap();
    }
    both.edit(&pool, edit(2)).await;
    both.in_step(&pool).await;
    let said = fallbacks(&pool).await;
    assert_eq!(said.len(), 2, "{said:?}");
    for track in &both.tracks {
        let about = |line: &&String| {
            line.contains(&track.path) && line.contains("isn't the file it was here")
        };
        assert_eq!(said.iter().filter(about).count(), 1, "{said:?}");
    }
    // What was there is kept, and shown as what it was: a repair.
    let paths: Vec<String> = both.tracks.iter().map(|it| it.path.clone()).collect();
    assert_eq!(mirrors::trash(&both.mirror.root), paths);
    let follow = follows(&mut both.world, &both.mirror).await;
    let mut repaired: Vec<(&str, &str)> = follow["repairs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| (it["path"].as_str().unwrap(), it["found"].as_str().unwrap()))
        .collect();
    repaired.sort();
    let found = [(&*paths[0], "changed"), (&*paths[1], "audio_changed")];
    assert_eq!(repaired, found, "{follow}");

    // They are gone.
    for path in &paths {
        std::fs::remove_file(both.mirror.root.join(path)).unwrap();
    }
    both.edit(&pool, edit(3)).await;
    both.in_step(&pool).await;
    let said = fallbacks(&pool).await;
    assert_eq!(said.len(), 4, "{said:?}");
    assert!(said[2].contains("nothing is at"), "{said:?}");

    // The source's Agent finds other than the server worked out.
    sqlx::query("UPDATE audio_sizes SET bytes = bytes - 1")
        .execute(&pool)
        .await
        .unwrap();
    both.edit(&pool, edit(4)).await;
    both.in_step(&pool).await;
    let said = fallbacks(&pool).await;
    assert_eq!(said.len(), 6, "{said:?}");
    assert!(said[4].contains("without its audio is"), "{said:?}");
    assert_eq!(both.sent_so(&pool, true).await, 2);
    assert_eq!(mirrors::trash(&both.mirror.root).len(), 2);
    both.stop().await;
}
