//! An unknown disc whose Release is here already (#432): the disc ID
//! lookup suggests the Releases that may be it, by each kind of evidence,
//! only with Copies the User may edit, and starting a Rip into one links
//! the Release to the MusicBrainz release and changes nothing else. The
//! disc and its releases are made up here, served by the fake MusicBrainz.

use crate::support;

use axum::http::StatusCode;
use discurator_protocol::{
    AgentMessage, Command, CommandResult, DiscReport, DriveReport, DriveTarget, InsertedDisc,
    Outcome, ServerMessage, Status,
};
use discurator_server::{
    auth::{self, Identity, session},
    connections::Heartbeat,
    router,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    agent::{Server, TestAgent},
    fake_musicbrainz::FakeMusicBrainz,
};

/// The made-up disc: three tracks.
const DISC: &str = "SuggestDiscIdForTests.0123_-";
const TOC: &str = "1+3+60000+150+20000+40000";
/// The two MusicBrainz releases it is on: two editions, years apart.
const FIRST: &str = "0b6f1a0e-4c5e-4a7e-9a51-000000000001";
const SECOND: &str = "0b6f1a0e-4c5e-4a7e-9a51-000000000002";
/// A MusicBrainz release the disc isn't on.
const ELSEWHERE: &str = "0b6f1a0e-4c5e-4a7e-9a51-000000000009";
const SR0: &str = "/dev/sr0";

fn release(id: &str, date: &str, barcode: &str, label: &str, catno: &str) -> Value {
    json!({
        "id": id,
        "title": "Lanterns on the Shore",
        "status": "Official",
        "date": date,
        "country": "JP",
        "barcode": barcode,
        "artist-credit": [{
            "name": "The Example Band",
            "joinphrase": "",
            "artist": {
                "id": "0b6f1a0e-4c5e-4a7e-9a51-0000000000a1",
                "name": "The Example Band",
                "sort-name": "Example Band, The",
            },
        }],
        "label-info": [{
            "catalog-number": catno,
            "label": {"id": "0b6f1a0e-4c5e-4a7e-9a51-0000000000b1", "name": label},
        }],
        "media": [{
            "position": 1,
            "format": "CD",
            "track-count": 3,
            "discs": [{"id": DISC, "sectors": 60000}],
        }],
    })
}

/// What the fake MusicBrainz answers for the disc.
fn disc_document() -> Value {
    json!({
        "id": DISC,
        "sectors": 60000,
        "offset-count": 3,
        "offsets": [150, 20000, 40000],
        "releases": [
            release(FIRST, "2015-03-04", "4988000123456", "Example Records", "EXMP-1001"),
            release(SECOND, "2019", "0012345678905", "Another Label", "ANTH-2002"),
        ],
    })
}

fn id(value: &Value) -> i64 {
    value["id"]
        .as_i64()
        .unwrap_or_else(|| panic!("no id in {value}"))
}

fn ok(response: Response) -> Value {
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    response.body
}

fn created(response: Response) -> Value {
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
    response.body
}

/// A server asking a fake MusicBrainz that knows the disc, with Kim (an
/// Administrator) signed in, and the fake.
async fn server(pool: &PgPool) -> (Server, FakeMusicBrainz) {
    let fake = FakeMusicBrainz::start().await;
    fake.serve(&format!("/ws/2/discid/{DISC}"), disc_document());
    let client = fake.client();
    let server = Server::start_configured(pool, Heartbeat::default(), Default::default(), |s| {
        s.musicbrainz = client;
    })
    .await;
    (server, fake)
}

/// Sam, who isn't an Administrator, signed in to the same server.
async fn sam(pool: &PgPool, server: &Server) -> Browser {
    let user = auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: "sam".to_owned(),
            name: "Sam".to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(router(server.state.clone()));
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    browser
}

/// The Artist `name`'s id, made if it isn't there.
async fn artist(browser: &mut Browser, name: &str) -> i64 {
    id(&created(
        browser
            .post("/api/artists", Some(json!({"name": {"original": name}})))
            .await,
    ))
}

/// A Release: `fields` over a title, a credit and one Medium of `tracks`
/// Tracks.
async fn local_release(browser: &mut Browser, fields: Value, tracks: usize) -> Value {
    let artist = artist(browser, "Someone Else").await;
    let mut body = json!({
        "title": {"original": "Something Else Entirely"},
        "artist_credit": {"entries": [{"artist_id": artist}]},
        "media": [{
            "position": 1,
            "tracks": (1..=tracks)
                .map(|n| json!({"position": n, "title": {"original": format!("Track {n}")}}))
                .collect::<Vec<_>>(),
        }],
    });
    for (key, value) in fields.as_object().unwrap() {
        body[key] = value.clone();
    }
    created(browser.post("/api/releases", Some(body)).await)
}

async fn collection(browser: &mut Browser, name: &str) -> i64 {
    id(&created(
        browser
            .post("/api/collections", Some(json!({"name": name})))
            .await,
    ))
}

/// A Copy of `release` in `collection`: its id and its first Disc's.
async fn copy(browser: &mut Browser, collection: i64, release: i64) -> (i64, i64) {
    let copy = created(
        browser
            .post(
                "/api/copies",
                Some(json!({"collection_id": collection, "release_id": release})),
            )
            .await,
    );
    (id(&copy), id(&copy["discs"][0]))
}

/// The disc ID lookup's matches, as `browser`'s User sees them.
async fn look_up(browser: &mut Browser, toc: Option<&str>) -> Vec<Value> {
    let uri = match toc {
        Some(toc) => format!(
            "/api/musicbrainz/discids/{DISC}?toc={}",
            toc.replace('+', "%2B")
        ),
        None => format!("/api/musicbrainz/discids/{DISC}"),
    };
    let body = ok(browser.get(&uri).await);
    body["matches"].as_array().unwrap().clone()
}

/// Each suggestion for the release `musicbrainz_id`: its Release's id and
/// its evidence.
fn suggested(matches: &[Value], musicbrainz_id: &str) -> Vec<(i64, Vec<String>)> {
    let found = matches
        .iter()
        .find(|m| m["release"]["id"] == musicbrainz_id)
        .unwrap_or_else(|| panic!("no match for {musicbrainz_id}"));
    found["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let evidence = s["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e.as_str().unwrap().to_owned())
                .collect();
            (id(&s["release"]), evidence)
        })
        .collect()
}

fn evidence(kinds: &[&str]) -> Vec<String> {
    kinds.iter().map(|&k| k.to_owned()).collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_with_the_barcode_is_suggested_edition_and_all(pool: PgPool) {
    let (server, _fake) = server(&pool).await;
    let mut kim = server.browser();
    let shelf = collection(&mut kim, "Shelf").await;
    // The first edition's barcode, another year: a different edition
    // perhaps, which the User tells apart.
    let first = local_release(
        &mut kim,
        json!({"barcode": "4988000123456", "date": "2014"}),
        3,
    )
    .await;
    // The second's, written without its leading zeros.
    let second = local_release(&mut kim, json!({"barcode": "12345678905"}), 3).await;
    let (copy_id, _) = copy(&mut kim, shelf, id(&first)).await;
    copy(&mut kim, shelf, id(&second)).await;

    let matches = look_up(&mut kim, None).await;
    assert_eq!(
        suggested(&matches, FIRST),
        vec![(id(&first), evidence(&["barcode"]))]
    );
    assert_eq!(
        suggested(&matches, SECOND),
        vec![(id(&second), evidence(&["barcode"]))]
    );
    let suggestion = &matches[0]["suggestions"][0];
    // Both years, side by side: MusicBrainz's and the Release's.
    assert_eq!(matches[0]["release"]["date"], "2015-03-04");
    assert_eq!(suggestion["release"]["date"], "2014");
    assert_eq!(suggestion["release"]["musicbrainz_id"], Value::Null);
    let copies = suggestion["copies"].as_array().unwrap();
    assert_eq!(copies.len(), 1);
    assert_eq!(id(&copies[0]), copy_id);
    assert_eq!(copies[0]["discs"][0]["position"], 1);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_catalogue_number_counts_when_the_labels_agree(pool: PgPool) {
    let (server, _fake) = server(&pool).await;
    let mut kim = server.browser();
    let shelf = collection(&mut kim, "Shelf").await;
    // Spelt otherwise, and a shorter form of the label.
    let agrees = local_release(
        &mut kim,
        json!({"catalogue_number": "exmp 1001", "label": "Example"}),
        3,
    )
    .await;
    let no_label = local_release(&mut kim, json!({"catalogue_number": "EXMP-1001"}), 3).await;
    let other_label = local_release(
        &mut kim,
        json!({"catalogue_number": "EXMP-1001", "label": "Unrelated Music"}),
        3,
    )
    .await;
    // The number as its second Label, beside another (#863).
    let second = local_release(
        &mut kim,
        json!({"labels": [
            {"label": "Example", "catalogue_number": "EXMP-1000"},
            {"label": "Example", "catalogue_number": "EXMP-1001"},
        ]}),
        3,
    )
    .await;
    for release in [&agrees, &no_label, &other_label, &second] {
        copy(&mut kim, shelf, id(release)).await;
    }

    let matches = look_up(&mut kim, None).await;
    assert_eq!(
        suggested(&matches, FIRST),
        vec![
            (id(&agrees), evidence(&["catalogue_number"])),
            (id(&no_label), evidence(&["catalogue_number"])),
            (id(&second), evidence(&["catalogue_number"])),
        ]
    );
    assert!(suggested(&matches, SECOND).is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_name_counts_only_with_the_same_media_and_tracks(pool: PgPool) {
    let (server, _fake) = server(&pool).await;
    let mut kim = server.browser();
    let shelf = collection(&mut kim, "Shelf").await;
    let band = artist(&mut kim, "the example band").await;
    let named = |tracks: usize| {
        json!({
            "title": {"original": "Lanterns On The Shore!"},
            "artist_credit": {"entries": [{"artist_id": band}]},
            "media": [{
                "position": 1,
                "tracks": (1..=tracks)
                    .map(|n| json!({"position": n, "title": {"original": format!("Track {n}")}}))
                    .collect::<Vec<_>>(),
            }],
        })
    };
    let same = created(kim.post("/api/releases", Some(named(3))).await);
    let longer = created(kim.post("/api/releases", Some(named(4))).await);
    let mut two_discs = named(3);
    two_discs["media"]
        .as_array_mut()
        .unwrap()
        .push(json!({"position": 2, "tracks": [{"position": 1, "title": {"original": "Bonus"}}]}));
    let two_discs = created(kim.post("/api/releases", Some(two_discs)).await);
    // Barcode and name: strongest first.
    let mut both = named(3);
    both["barcode"] = json!("4988000123456");
    let both = created(kim.post("/api/releases", Some(both)).await);
    for release in [&same, &longer, &two_discs, &both] {
        copy(&mut kim, shelf, id(release)).await;
    }

    for toc in [None, Some(TOC)] {
        let matches = look_up(&mut kim, toc).await;
        assert_eq!(
            suggested(&matches, FIRST),
            vec![
                (id(&both), evidence(&["barcode", "name"])),
                (id(&same), evidence(&["name"])),
            ]
        );
        assert_eq!(
            suggested(&matches, SECOND),
            vec![
                (id(&same), evidence(&["name"])),
                (id(&both), evidence(&["name"]))
            ]
        );
    }
    // A disc of four tracks is the four-track Medium, whatever
    // MusicBrainz's medium has.
    let matches = look_up(&mut kim, Some("1+4+80000+150+20000+40000+60000")).await;
    assert_eq!(
        suggested(&matches, FIRST),
        vec![
            (id(&both), evidence(&["barcode"])),
            (id(&longer), evidence(&["name"])),
        ]
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_discogs_link_with_the_barcode_counts(pool: PgPool) {
    let (server, _fake) = server(&pool).await;
    let mut kim = server.browser();
    let shelf = collection(&mut kim, "Shelf").await;
    // Linked to Discogs only, without a barcode of its own: its Discogs
    // snapshot has it.
    let linked = local_release(&mut kim, json!({"discogs_id": 5001}), 3).await;
    // A snapshot of a release it isn't linked to (any more) doesn't count.
    let unlinked = local_release(&mut kim, json!({}), 3).await;
    for (release, discogs_id) in [(&linked, "5001"), (&unlinked, "5002")] {
        sqlx::query(
            "INSERT INTO source_snapshots (release_id, source, external_id, payload)
             VALUES ($1, 'discogs', $2, $3)",
        )
        .bind(id(release))
        .bind(discogs_id)
        .bind(json!({"id": 5001, "identifiers": [
            {"type": "Matrix / Runout", "value": "4988000123456"},
            {"type": "Barcode", "value": "4 988000 123456", "description": "Scanned"},
        ]}))
        .execute(&pool)
        .await
        .unwrap();
        copy(&mut kim, shelf, id(release)).await;
    }

    let matches = look_up(&mut kim, None).await;
    assert_eq!(
        suggested(&matches, FIRST),
        vec![(id(&linked), evidence(&["discogs_link"]))]
    );
    assert!(suggested(&matches, SECOND).is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn releases_linked_to_the_disc_s_releases_are_no_suggestions(pool: PgPool) {
    let (server, _fake) = server(&pool).await;
    let mut kim = server.browser();
    let shelf = collection(&mut kim, "Shelf").await;
    let linked = local_release(
        &mut kim,
        json!({"barcode": "4988000123456", "musicbrainz_id": SECOND}),
        3,
    )
    .await;
    let elsewhere = local_release(
        &mut kim,
        json!({"barcode": "4988000123456", "musicbrainz_id": ELSEWHERE}),
        3,
    )
    .await;
    copy(&mut kim, shelf, id(&linked)).await;
    copy(&mut kim, shelf, id(&elsewhere)).await;

    let matches = look_up(&mut kim, None).await;
    // The second release has its Release; the first is suggested the one
    // linked to another release, which says so.
    let second = matches
        .iter()
        .find(|m| m["release"]["id"] == SECOND)
        .unwrap();
    assert_eq!(second["release"]["release_id"], id(&linked));
    assert_eq!(
        suggested(&matches, FIRST),
        vec![(id(&elsewhere), evidence(&["barcode"]))]
    );
    assert_eq!(
        matches[0]["suggestions"][0]["release"]["musicbrainz_id"],
        ELSEWHERE
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_releases_with_a_copy_the_user_may_edit_are_suggested(pool: PgPool) {
    let (server, _fake) = server(&pool).await;
    let mut kim = server.browser();
    let mut sam = sam(&pool, &server).await;
    let shelf = collection(&mut kim, "Kim's shelf").await;
    let release = local_release(&mut kim, json!({"barcode": "4988000123456"}), 3).await;
    copy(&mut kim, shelf, id(&release)).await;
    // A Release without Copies isn't suggested at all.
    local_release(&mut kim, json!({"barcode": "4988000123456"}), 3).await;

    let sharing = format!("/api/collections/{shelf}/sharing");
    for (level, suggested_to_sam) in [("hidden", false), ("view", false), ("edit", true)] {
        ok(kim
            .put(&sharing, json!({"household_access": level, "grants": []}))
            .await);
        let matches = look_up(&mut sam, None).await;
        let expected = if suggested_to_sam {
            vec![(id(&release), evidence(&["barcode"]))]
        } else {
            Vec::new()
        };
        assert_eq!(suggested(&matches, FIRST), expected, "{level}");
    }
    // Only the Copies Sam may edit come with it.
    let sams = collection(&mut sam, "Sam's shelf").await;
    let (sams_copy, _) = copy(&mut sam, sams, id(&release)).await;
    ok(kim
        .put(&sharing, json!({"household_access": "view", "grants": []}))
        .await);
    let matches = look_up(&mut sam, None).await;
    let copies: Vec<i64> = matches[0]["suggestions"][0]["copies"]
        .as_array()
        .unwrap()
        .iter()
        .map(id)
        .collect();
    assert_eq!(copies, vec![sams_copy]);
}

// --- Starting a Rip into a suggested Release ---

/// An Agent with a Drive at `/dev/sr0` that has the disc in, a read offset
/// and a library: the Agent, the session's id and the library's.
async fn disc_in(server: &Server, browser: &mut Browser) -> (TestAgent, i64, i64) {
    let (agent_id, token) = server.register("ripper").await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&AgentMessage::Status(Status {
            drives: Some(vec![DriveReport {
                device: SR0.to_owned(),
                vendor: "HL-DT-ST".to_owned(),
                model: "BD-RE BH16NS40".to_owned(),
                serial: Some("K9OF4AB1234".to_owned()),
                port: None,
            }]),
            allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
        }))
        .await;
    agent
        .send(&AgentMessage::Disc(DiscReport {
            drive: DriveTarget::new(SR0),
            disc: Some(InsertedDisc {
                musicbrainz_id: DISC.to_owned(),
                toc: TOC.to_owned(),
                tracks: vec![1, 2, 3],
                htoa_sectors: None,
                mcn: None,
                isrcs: Vec::new(),
                cd_text: None,
            }),
            tray: None,
        }))
        .await;
    agent.handled().await;
    let sessions = ok(browser.get("/api/rip-sessions").await);
    let session = &sessions[0];
    // No Medium has the disc ID yet: no candidates.
    assert_eq!(session["candidates"], json!([]));
    ok(browser
        .patch(
            &format!("/api/drives/{}", session["drive_id"]),
            json!({"offset_override": 6}),
        )
        .await);
    ok(browser
        .patch(
            &format!("/api/agents/{agent_id}"),
            json!({"can_host_media_libraries": true}),
        )
        .await);
    let library = created(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Music", "agent_id": agent_id, "root_path": "/srv/music"})),
            )
            .await,
    );
    (agent, id(session), id(&library))
}

/// Start the session's Rip with `input`, and have the Agent refuse it at
/// once, so the session can be started again.
async fn start(
    agent: &mut TestAgent,
    browser: &mut Browser,
    session: i64,
    input: Value,
) -> Response {
    let uri = format!("/api/rip-sessions/{session}/start");
    let response = browser.post(&uri, Some(input)).await;
    if response.status != StatusCode::ACCEPTED {
        return response;
    }
    let command_id = loop {
        if let ServerMessage::Command {
            id,
            command: Command::StartRip(_),
        } = agent.receive().await
        {
            break id;
        }
    };
    agent
        .send(&AgentMessage::CommandResult(CommandResult {
            command: command_id,
            outcome: Outcome::Failed {
                message: "not now".to_owned(),
            },
        }))
        .await;
    agent.handled().await;
    response
}

/// What a link-only update must leave alone: everything but its link,
/// and the disc IDs the Rip teaches its Media.
fn fields(release: &Value) -> Value {
    let mut media = release["media"].clone();
    for medium in media.as_array_mut().unwrap() {
        medium.as_object_mut().unwrap().remove("disc_ids");
    }
    json!({
        "title": release["title"],
        "artist_credit": release["artist_credit"],
        "date": release["date"],
        "label": release["label"],
        "catalogue_number": release["catalogue_number"],
        "barcode": release["barcode"],
        "country": release["country"],
        "genre": release["genre"],
        "notes": release["notes"],
        "discogs_id": release["discogs_id"],
        "media": media,
    })
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn ripping_into_a_suggested_release_links_it_and_changes_nothing_else(pool: PgPool) {
    let (server, _fake) = server(&pool).await;
    let mut kim = server.browser();
    let shelf = collection(&mut kim, "Shelf").await;
    let release = local_release(
        &mut kim,
        json!({
            "barcode": "4988000123456",
            "date": "2014",
            "label": "Example Records",
            "catalogue_number": "EXMP-1001",
            "country": "FI",
            "notes": "Bought second hand.",
            "discogs_id": 5001,
        }),
        3,
    )
    .await;
    let release_uri = format!("/api/releases/{}", id(&release));
    let (_, disc) = copy(&mut kim, shelf, id(&release)).await;
    let (mut agent, session, library) = disc_in(&server, &mut kim).await;

    let response = start(
        &mut agent,
        &mut kim,
        session,
        json!({"disc_id": disc, "media_library_id": library, "musicbrainz_id": FIRST}),
    )
    .await;
    assert_eq!(response.status, StatusCode::ACCEPTED, "{}", response.body);
    let after = ok(kim.get(&release_uri).await);
    assert_eq!(after["musicbrainz_id"], FIRST);
    assert_eq!(fields(&after), fields(&release));
    assert_eq!(after["date"], "2014");
    // The Medium learnt the disc ID, so the disc matches its Disc now.
    let now = ok(kim.get(&format!("/api/rip-sessions/{session}")).await);
    assert_eq!(now["candidates"][0]["disc_id"], disc);
    // And the lookup finds the Release by its link, not as a suggestion.
    let matches = look_up(&mut kim, None).await;
    assert_eq!(matches[0]["release"]["release_id"], id(&release));
    assert!(suggested(&matches, FIRST).is_empty());

    // Linked to another release, it keeps its link unless told otherwise.
    let response = start(
        &mut agent,
        &mut kim,
        session,
        json!({"disc_id": disc, "media_library_id": library, "musicbrainz_id": SECOND}),
    )
    .await;
    assert_eq!(response.status, StatusCode::ACCEPTED, "{}", response.body);
    assert_eq!(ok(kim.get(&release_uri).await)["musicbrainz_id"], FIRST);
    let response = start(
        &mut agent,
        &mut kim,
        session,
        json!({
            "disc_id": disc, "media_library_id": library,
            "musicbrainz_id": SECOND, "relink": true,
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::ACCEPTED, "{}", response.body);
    let after = ok(kim.get(&release_uri).await);
    assert_eq!(after["musicbrainz_id"], SECOND);
    assert_eq!(fields(&after), fields(&release));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_another_release_is_linked_to_is_refused(pool: PgPool) {
    let (server, _fake) = server(&pool).await;
    let mut kim = server.browser();
    let shelf = collection(&mut kim, "Shelf").await;
    local_release(&mut kim, json!({"musicbrainz_id": FIRST}), 3).await;
    let release = local_release(&mut kim, json!({"barcode": "4988000123456"}), 3).await;
    let (_, disc) = copy(&mut kim, shelf, id(&release)).await;
    let (mut agent, session, library) = disc_in(&server, &mut kim).await;

    let response = start(
        &mut agent,
        &mut kim,
        session,
        json!({"disc_id": disc, "media_library_id": library, "musicbrainz_id": FIRST}),
    )
    .await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    let now = ok(kim.get(&format!("/api/rip-sessions/{session}")).await);
    assert_eq!(now["state"], "inserted");
    assert_eq!(now["candidates"], json!([]));
    let after = ok(kim.get(&format!("/api/releases/{}", id(&release))).await);
    assert_eq!(after["musicbrainz_id"], Value::Null);
}
