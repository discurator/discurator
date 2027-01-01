//! Drives: a test Agent reports its Drives over the Agent WebSocket, and
//! they show over REST, with their read offsets from the drive offset list
//! or set by hand, and stay, absent, when a later report leaves them out.

use crate::support;

use axum::http::StatusCode;
use discurator_protocol::{AgentMessage, DriveReport, Status};
use discurator_server::{connections::Heartbeat, drive_offsets::OffsetList};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    EventStream,
    agent::{Server, TestAgent},
};

/// Made-up drives and offsets, in the drive offset list's format.
const OFFSETS: &str = "\
LG Electronics\tBD-RE BH16NS40\t+6\t2617\t100
ACME\tDVD-RW   DRW-206\t+667\t1065\t100
ACME\tBROKEN 1\tpurged\t\t
";

async fn start(pool: &PgPool) -> Server {
    Server::start_with(
        pool,
        Heartbeat::default(),
        OffsetList::parse(OFFSETS).unwrap(),
    )
    .await
}

fn lg() -> DriveReport {
    DriveReport {
        device: "/dev/sr0".to_owned(),
        vendor: "HL-DT-ST".to_owned(),
        model: "BD-RE BH16NS40".to_owned(),
        serial: Some("K9OF4AB1234".to_owned()),
        port: Some("pci-0000:00:17.0-ata-2".to_owned()),
    }
}

fn acme() -> DriveReport {
    DriveReport {
        device: "/dev/sr1".to_owned(),
        vendor: "ACME    ".to_owned(),
        model: "dvd-rw   drw-206 ".to_owned(),
        serial: None,
        port: Some("pci-0000:00:14.0-usb-0:2:1.0-scsi-0:0:0:0".to_owned()),
    }
}

async fn report(agent: &mut TestAgent, drives: Vec<DriveReport>) {
    agent
        .send(&AgentMessage::Status(Status {
            drives: Some(drives),
            ..Status::default()
        }))
        .await;
}

/// The next `n` events, which must all be `drive_changed`; their Drive ids,
/// sorted.
async fn changed(events: &mut EventStream, agent_id: i64, n: usize) -> Vec<i64> {
    let mut ids = Vec::new();
    for _ in 0..n {
        let (_, event) = events.next_event().await;
        assert_eq!(event["type"], "drive_changed", "{event}");
        assert_eq!(event["agent_id"], agent_id, "{event}");
        ids.push(event["drive_id"].as_i64().unwrap());
    }
    ids.sort();
    ids
}

async fn drives(server: &Server, agent_id: i64) -> Vec<Value> {
    let response = server
        .browser()
        .get(&format!("/api/agents/{agent_id}/drives"))
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    response.body.as_array().unwrap().clone()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_agent_with_two_drives_connects_and_both_show_with_offsets(pool: PgPool) {
    let server = start(&pool).await;
    let (id, token) = server.register("ripper").await;
    assert_eq!(drives(&server, id).await, Vec::<Value>::new());
    let mut events = server.events().await;
    let (mut agent, _) = server.connect(&token).await;
    events.next_event().await; // agent_online

    report(&mut agent, vec![lg(), acme()]).await;
    let ids = changed(&mut events, id, 2).await;

    let listed = drives(&server, id).await;
    assert_eq!(listed.len(), 2);
    let sr0 = &listed[0];
    assert_eq!(sr0["agent_id"], id);
    assert_eq!(sr0["device"], "/dev/sr0");
    assert_eq!(sr0["vendor"], "HL-DT-ST");
    assert_eq!(sr0["model"], "BD-RE BH16NS40");
    assert_eq!(sr0["serial"], "K9OF4AB1234");
    assert_eq!(sr0["port"], "pci-0000:00:17.0-ata-2");
    assert_eq!(sr0["name"], Value::Null);
    assert_eq!(sr0["present"], true);
    // HL-DT-ST is listed as LG Electronics.
    assert_eq!(sr0["offset"], 6);
    assert_eq!(sr0["offset_source"], "looked_up");
    assert_eq!(sr0["looked_up_offset"], 6);
    assert_eq!(sr0["offset_override"], Value::Null);
    let sr1 = &listed[1];
    assert_eq!(sr1["device"], "/dev/sr1");
    // Stored trimmed, and matched ignoring case.
    assert_eq!(sr1["vendor"], "ACME");
    assert_eq!(sr1["model"], "dvd-rw   drw-206");
    assert_eq!(sr1["serial"], Value::Null);
    assert_eq!(sr1["offset"], 667);
    assert_eq!(sr1["offset_source"], "looked_up");
    let mut listed_ids: Vec<i64> = listed.iter().map(|d| d["id"].as_i64().unwrap()).collect();
    listed_ids.sort();
    assert_eq!(listed_ids, ids);

    let one = server
        .browser()
        .get(&format!("/api/drives/{}", sr0["id"]))
        .await;
    assert_eq!(one.status, StatusCode::OK);
    assert_eq!(&one.body, sr0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_reconnect_without_a_drive_marks_it_absent(pool: PgPool) {
    let server = start(&pool).await;
    let (id, token) = server.register("ripper").await;
    let mut events = server.events().await;
    let (mut agent, _) = server.connect(&token).await;
    events.next_event().await; // agent_online
    report(&mut agent, vec![lg(), acme()]).await;
    changed(&mut events, id, 2).await;
    let before = drives(&server, id).await;
    agent.socket.close(None).await.unwrap();
    events.next_event().await; // agent_offline

    // The machine restarted, the LG drive came up as sr1, and the other
    // was unplugged.
    let (mut agent, _) = server.connect(&token).await;
    events.next_event().await; // agent_online
    report(
        &mut agent,
        vec![DriveReport {
            device: "/dev/sr1".to_owned(),
            ..lg()
        }],
    )
    .await;
    changed(&mut events, id, 2).await;

    let after = drives(&server, id).await;
    assert_eq!(after.len(), 2, "absent Drives are kept");
    // The same Drive, recognised by its serial, at its new device path.
    assert_eq!(after[0]["id"], before[0]["id"]);
    assert_eq!(after[0]["device"], "/dev/sr1");
    assert_eq!(after[0]["present"], true);
    assert_eq!(after[0]["first_seen_at"], before[0]["first_seen_at"]);
    // Kept, with what was last known about it, and listed after.
    assert_eq!(after[1]["id"], before[1]["id"]);
    assert_eq!(after[1]["present"], false);
    assert_eq!(after[1]["offset"], 667);
    assert_eq!(after[1]["last_seen_at"], before[1]["last_seen_at"]);

    // Plugged in again where it was, it is the same Drive again.
    report(&mut agent, vec![lg(), acme()]).await;
    changed(&mut events, id, 2).await;
    let again = drives(&server, id).await;
    assert_eq!(again.len(), 2);
    assert!(again.iter().all(|drive| drive["present"] == true));

    // A status that doesn't report Drives leaves them alone; one that
    // reports none makes them all absent.
    agent.send(&AgentMessage::Status(Status::default())).await;
    report(&mut agent, Vec::new()).await;
    changed(&mut events, id, 2).await;
    assert!(
        drives(&server, id)
            .await
            .iter()
            .all(|drive| drive["present"] == false)
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_override_wins_over_the_looked_up_offset(pool: PgPool) {
    let server = start(&pool).await;
    let (id, token) = server.register("ripper").await;
    let mut events = server.events().await;
    let (mut agent, _) = server.connect(&token).await;
    events.next_event().await; // agent_online
    report(&mut agent, vec![lg()]).await;
    let [drive_id] = changed(&mut events, id, 1).await[..] else {
        unreachable!()
    };
    let uri = format!("/api/drives/{drive_id}");
    let mut browser = server.browser();

    let response = browser
        .patch(&uri, json!({"offset_override": 48, "name": "  Top bay "}))
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    assert_eq!(response.body["offset"], 48);
    assert_eq!(response.body["offset_source"], "overridden");
    assert_eq!(response.body["looked_up_offset"], 6);
    assert_eq!(response.body["offset_override"], 48);
    assert_eq!(response.body["name"], "Top bay");
    assert_eq!(
        events.next_event().await.1,
        json!({"type": "drive_changed", "drive_id": drive_id, "agent_id": id})
    );

    // A later report keeps the override and the name.
    report(&mut agent, vec![lg()]).await;
    changed(&mut events, id, 1).await;
    let drive = &drives(&server, id).await[0];
    assert_eq!(drive["offset"], 48);
    assert_eq!(drive["name"], "Top bay");

    // Leaving a field out keeps it; null clears it.
    let response = browser.patch(&uri, json!({"name": null})).await;
    assert_eq!(response.body["name"], Value::Null);
    assert_eq!(response.body["offset"], 48);
    let response = browser.patch(&uri, json!({"offset_override": null})).await;
    assert_eq!(response.body["offset"], 6);
    assert_eq!(response.body["offset_source"], "looked_up");
    assert_eq!(response.body["offset_override"], Value::Null);
    let response = browser.patch(&uri, json!({"offset_override": 0})).await;
    assert_eq!(response.body["offset"], 0, "zero is an offset");
    assert_eq!(response.body["offset_source"], "overridden");

    for bad in [
        json!({"offset_override": 10_001}),
        json!({"offset_override": "six"}),
        json!({"name": "x".repeat(101)}),
        json!({"present": false}),
    ] {
        let response = browser.patch(&uri, bad.clone()).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let response = browser.patch("/api/drives/999999", json!({})).await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_drive_s_read_settings_are_changed_one_at_a_time(pool: PgPool) {
    let server = start(&pool).await;
    let (id, token) = server.register("ripper").await;
    let mut events = server.events().await;
    let (mut agent, _) = server.connect(&token).await;
    events.next_event().await; // agent_online
    report(&mut agent, vec![lg()]).await;
    let [drive_id] = changed(&mut events, id, 1).await[..] else {
        unreachable!()
    };
    let uri = format!("/api/drives/{drive_id}");
    let mut browser = server.browser();

    // The defaults: ask for max, slow under 70% of the usual rate, or 4x
    // without one.
    let drive = &drives(&server, id).await[0];
    assert_eq!(drive["read_speed"], "max");
    assert_eq!(drive["slow_below_percent"], 70);
    assert_eq!(drive["slow_below_times"], 4.0);

    let response = browser
        .patch(
            &uri,
            json!({"read_speed": " 24X ", "slow_below_percent": 60, "slow_below_times": 2.5}),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    assert_eq!(response.body["read_speed"], "24");
    assert_eq!(response.body["slow_below_percent"], 60);
    assert_eq!(response.body["slow_below_times"], 2.5);
    assert_eq!(
        events.next_event().await.1,
        json!({"type": "drive_changed", "drive_id": drive_id, "agent_id": id})
    );

    // Leaving a field out keeps it, so one change doesn't put back what
    // another User changed meanwhile; null turns a limit off.
    let response = browser.patch(&uri, json!({"slow_below_times": null})).await;
    assert_eq!(response.body["slow_below_times"], Value::Null);
    assert_eq!(response.body["slow_below_percent"], 60);
    assert_eq!(response.body["read_speed"], "24");
    let response = browser
        .patch(&uri, json!({"name": "Top bay", "slow_below_percent": null}))
        .await;
    assert_eq!(response.body["slow_below_percent"], Value::Null);
    assert_eq!(response.body["slow_below_times"], Value::Null);
    let response = browser.patch(&uri, json!({"read_speed": "drive"})).await;
    assert_eq!(response.body["read_speed"], "drive");
    assert_eq!(response.body["name"], "Top bay");
    // A later report keeps them.
    report(&mut agent, vec![lg()]).await;
    changed(&mut events, id, 1).await;
    let drive = &drives(&server, id).await[0];
    assert_eq!(drive["read_speed"], "drive");
    assert_eq!(drive["slow_below_percent"], Value::Null);

    for bad in [
        json!({"read_speed": "fast"}),
        json!({"read_speed": "371"}),
        json!({"read_speed": "0"}),
        json!({"read_speed": null}),
        json!({"slow_below_percent": 0}),
        json!({"slow_below_percent": 101}),
        json!({"slow_below_percent": 70.5}),
        json!({"slow_below_times": 0}),
        json!({"slow_below_times": -1}),
        json!({"slow_below_times": 371}),
        json!({"slow_below_times": "4"}),
    ] {
        let response = browser.patch(&uri, bad.clone()).await;
        assert_eq!(
            response.status,
            StatusCode::BAD_REQUEST,
            "{bad}: {:?}",
            response.body
        );
    }
    assert_eq!(drives(&server, id).await[0]["read_speed"], "drive");

    // A Drive with no Rips has no history yet.
    let rates = browser.get(&format!("{uri}/read-rates")).await;
    assert_eq!(rates.status, StatusCode::OK, "{:?}", rates.body);
    assert_eq!(rates.body, json!({"rips": 0, "min_rips": 3, "bands": []}));
    let missing = browser.get("/api/drives/999999/read-rates").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn unknown_and_purged_models_have_an_unknown_offset(pool: PgPool) {
    let server = start(&pool).await;
    let (id, token) = server.register("ripper").await;
    let mut events = server.events().await;
    let (mut agent, _) = server.connect(&token).await;
    events.next_event().await; // agent_online
    let unknown = DriveReport {
        device: "/dev/sr0".to_owned(),
        vendor: "WIDGETS".to_owned(),
        model: "CD-ROM 1X".to_owned(),
        serial: None,
        port: None,
    };
    let purged = DriveReport {
        device: "/dev/sr1".to_owned(),
        vendor: "ACME".to_owned(),
        model: "BROKEN 1".to_owned(),
        serial: None,
        port: None,
    };
    report(&mut agent, vec![unknown, purged]).await;
    changed(&mut events, id, 2).await;
    for drive in drives(&server, id).await {
        assert_eq!(drive["offset"], Value::Null, "{drive}");
        assert_eq!(drive["offset_source"], "unknown", "{drive}");
        assert_eq!(drive["looked_up_offset"], Value::Null, "{drive}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn without_a_list_every_offset_is_unknown(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (id, token) = server.register("ripper").await;
    let mut events = server.events().await;
    let (mut agent, _) = server.connect(&token).await;
    events.next_event().await; // agent_online
    report(&mut agent, vec![lg()]).await;
    changed(&mut events, id, 1).await;
    assert_eq!(drives(&server, id).await[0]["offset_source"], "unknown");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn drives_are_per_agent_and_need_a_user(pool: PgPool) {
    let server = start(&pool).await;
    let (first, first_token) = server.register("ripper").await;
    let (second, second_token) = server.register("other").await;
    let mut events = server.events().await;
    let (mut one, _) = server.connect(&first_token).await;
    let (mut two, _) = server.connect(&second_token).await;
    events.next_event().await;
    events.next_event().await;
    // The same drive model, serial and all, on two Agents is two Drives.
    report(&mut one, vec![lg()]).await;
    changed(&mut events, first, 1).await;
    report(&mut two, vec![lg()]).await;
    changed(&mut events, second, 1).await;
    let a = drives(&server, first).await;
    let b = drives(&server, second).await;
    assert_ne!(a[0]["id"], b[0]["id"]);

    // Without identities, two drives of one model are told apart by device.
    let bare = |device: &str| DriveReport {
        device: device.to_owned(),
        serial: None,
        port: None,
        ..lg()
    };
    report(&mut two, vec![bare("/dev/sr0"), bare("/dev/sr1")]).await;
    changed(&mut events, second, 3).await;
    assert_eq!(drives(&server, second).await.len(), 3);

    let response = server.browser().get("/api/agents/999999/drives").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    let mut anonymous = support::Browser::new(discurator_server::router(server.state.clone()));
    let response = anonymous.get(&format!("/api/agents/{first}/drives")).await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = anonymous
        .patch(&format!("/api/drives/{}", a[0]["id"]), json!({"name": "x"}))
        .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Deleting the Agent deletes its Drives.
    let response = server
        .browser()
        .delete(&format!("/api/agents/{first}"))
        .await;
    assert_eq!(response.status, StatusCode::NO_CONTENT);
    let response = server
        .browser()
        .get(&format!("/api/drives/{}", a[0]["id"]))
        .await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn two_drives_claiming_one_serial_are_two_drives(pool: PgPool) {
    let server = start(&pool).await;
    let (id, token) = server.register("ripper").await;
    let mut events = server.events().await;
    let (mut agent, _) = server.connect(&token).await;
    events.next_event().await; // agent_online
    // As some USB enclosures report their own serial for any drive in them.
    let enclosed = |device: &str| DriveReport {
        device: device.to_owned(),
        port: None,
        ..lg()
    };
    // Neither keeps the serial as its identity, so the order of the report
    // doesn't decide which Drive is which: each stays at its device.
    let mut by_device = None;
    for order in [["/dev/sr0", "/dev/sr1"], ["/dev/sr1", "/dev/sr0"]] {
        report(&mut agent, order.map(enclosed).to_vec()).await;
        changed(&mut events, id, 2).await;
        let listed = drives(&server, id).await;
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().all(|drive| drive["present"] == true));
        let ids: Vec<_> = listed
            .iter()
            .map(|drive| (drive["device"].clone(), drive["id"].clone()))
            .collect();
        assert_eq!(*by_device.get_or_insert_with(|| ids.clone()), ids);
    }
}
