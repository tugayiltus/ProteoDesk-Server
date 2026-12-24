//! File events, alarms, the scope of the logs and their files (ADR-0015).

mod common;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::{Console, PASSWORD, add_user, admin};
use http_body_util::BodyExt;
use proteodesk_management::retention;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;
use uuid::Uuid;

/// `ada` administers Support with `ben` in it, `cem` is in no group. Each owns the device `<name>-pc` with
/// one connection, whose session has the number 7.
struct World {
    pool: PgPool,
    root: Console,
    ada: Console,
}

async fn world(pool: PgPool) -> World {
    let root = admin(&pool).await;
    let group = root.post("/user-groups", json!({ "name": "Support" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for name in ["ada", "ben", "cem"] {
        let user = add_user(&root, name).await;
        if name != "cem" {
            let path = format!("/user-groups/{group}/members/{user}");
            assert!(root.call(Method::PUT, &path, Value::Null).await.status.is_success());
        }
        if name == "ada" {
            let path = format!("/user-groups/{group}/rights/{user}");
            let rights = json!({ "rights": ["assign_devices"] });
            assert!(root.call(Method::PUT, &path, rights).await.status.is_success());
        }
        sqlx::query("INSERT INTO devices (id, rustdesk_id, uuid, owner_id, hostname, os) VALUES ($1, $2, $3, $4, '', '')")
            .bind(Uuid::new_v4())
            .bind(format!("{name}-pc"))
            .bind(format!("{name}-uuid"))
            .bind(user.parse::<Uuid>().unwrap())
            .execute(&pool)
            .await
            .unwrap();
        connect(&pool, name, 7).await;
    }
    let ada = root.signed_in("ada", PASSWORD).await;
    World { pool, root, ada }
}

/// A connection that is allowed and running.
async fn connect(pool: &PgPool, name: &str, number: i32) -> i64 {
    sqlx::query_scalar(
        "WITH c AS (INSERT INTO connections (id, device_id, rustdesk_id, username, address, transport, allowed, reason, roles, forbidden) \
         SELECT gen_random_uuid(), id, rustdesk_id, 'root', '198.51.100.7', 'tcp', true, 'owner', '{}', '{}' FROM devices WHERE rustdesk_id = $1 RETURNING id) \
         INSERT INTO connection_sessions (connection_id, conn_id, authorized_at) SELECT id, $2, now() FROM c RETURNING id",
    )
    .bind(format!("{name}-pc"))
    .bind(number)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn transfer(name: &str, direction: u8, path: &str) -> Value {
    let info = json!({ "ip": "198.51.100.7", "name": "x", "num": 12, "files": [["big.iso", 5_000_000_000_i64], ["small.txt", 3]] });
    json!({
        "id": format!("{name}-pc"), "uuid": format!("{name}-uuid"), "peer_id": "1", "conn_id": 7, "type": direction, "path": path,
        "is_file": false, "info": info.to_string(), "nonce": Uuid::new_v4(),
    })
}

fn alarm(name: &str, kind: u8) -> Value {
    let info = json!({ "id": "123456789", "ip": "198.51.100.9", "name": "stranger" });
    json!({
        "id": format!("{name}-pc"), "uuid": format!("{name}-uuid"), "typ": kind, "info": info.to_string(), "conn_id": 7,
        "nonce": Uuid::new_v4(),
    })
}

impl World {
    async fn send(&self, kind: &str, body: &Value) -> StatusCode {
        let request = Request::post(format!("/api/audit/{kind}")).body(Body::from(body.to_string())).unwrap();
        let response = self.root.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        // The client takes a reply with a body as a failure.
        assert!(status != StatusCode::OK || bytes.is_empty());
        status
    }

    async fn rows(&self, path: &str) -> Vec<Value> {
        let reply = self.root.get(path).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let rows = reply.body["items"].as_array().unwrap().clone();
        if !path.contains("page") {
            assert_eq!(reply.body["total"], rows.len());
        }
        rows
    }

    async fn sql(&self, statement: &'static str) {
        sqlx::query(statement).execute(&self.pool).await.unwrap();
    }
}

async fn download(console: &Console, path: &str) -> (StatusCode, String) {
    let request = Request::get(format!("/admin/v1{path}"))
        .header(header::COOKIE, console.cookie.as_ref().unwrap())
        .body(Body::empty())
        .unwrap();
    let response = console.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    if status == StatusCode::OK {
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/csv; charset=utf-8");
        let name = response.headers()[header::CONTENT_DISPOSITION].to_str().unwrap();
        assert!(name.starts_with("attachment; filename=\"") && name.ends_with(".csv\""), "{name}");
    }
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[sqlx::test]
async fn both_directions_are_kept_and_a_repeated_report_once(pool: PgPool) {
    let w = world(pool).await;
    let sent = transfer("ben", 0, "/home/ben/out");
    for _ in 0..2 {
        assert_eq!(w.send("file", &sent).await, StatusCode::OK);
    }
    assert_eq!(w.send("file", &transfer("ben", 1, "/home/ben/in")).await, StatusCode::OK);
    let rows = w.rows("/files").await;
    assert_eq!(rows.len(), 2);
    assert_eq!((&rows[0]["direction"], &rows[0]["path"]), (&json!("to_device"), &json!("/home/ben/in")));
    assert_eq!(rows[1]["direction"], "from_device");
    assert_eq!(rows[1]["files"], json!([["big.iso", 5_000_000_000_i64], ["small.txt", 3]]));
    assert_eq!((&rows[1]["file_count"], &rows[1]["is_file"]), (&json!(12), &json!(false)));
    assert_eq!((&rows[1]["device"], &rows[1]["user"]), (&json!("ben-pc"), &json!("root")));
    assert_eq!(rows[1]["session_ended_at"], Value::Null);

    // An interrupted transfer keeps its event and shows when the session ended.
    let end = json!({ "id": "ben-pc", "uuid": "ben-uuid", "conn_id": 7, "action": "close" });
    assert_eq!(w.send("conn", &end).await, StatusCode::OK);
    let rows = w.rows("/files").await;
    assert_eq!(rows.len(), 2);
    assert!(rows[0]["session_ended_at"].is_string());
}

#[sqlx::test]
async fn a_file_event_needs_a_known_session(pool: PgPool) {
    let w = world(pool).await;
    let mut other_uuid = transfer("ben", 0, "/a");
    other_uuid["uuid"] = json!("cem-uuid");
    let mut other_number = transfer("ben", 0, "/a");
    other_number["conn_id"] = json!(8);
    for report in [other_uuid, other_number, transfer("eve", 0, "/a")] {
        assert_eq!(w.send("file", &report).await, StatusCode::OK);
    }
    assert!(w.rows("/files").await.is_empty());

    // A report may arrive a little after the end, but an old session gets nothing from a new one.
    w.sql("UPDATE connection_sessions SET ended_at = now() - interval '4 minutes'").await;
    w.send("file", &transfer("ben", 0, "/late")).await;
    assert_eq!(w.rows("/files").await.len(), 1);
    w.sql("UPDATE connection_sessions SET ended_at = now() - interval '6 minutes'").await;
    w.send("file", &transfer("ben", 0, "/too-late")).await;
    assert_eq!(w.rows("/files").await.len(), 1);
    // The number starts again after a restart of the device. The newest session is meant.
    let newest = connect(&w.pool, "ben", 7).await;
    w.sql("UPDATE connection_sessions SET ended_at = NULL").await;
    w.send("file", &transfer("ben", 0, "/new")).await;
    let session: i64 = sqlx::query_scalar("SELECT session_id FROM file_events WHERE path = '/new'")
        .fetch_one(&w.pool)
        .await
        .unwrap();
    assert_eq!(session, newest);
}

#[sqlx::test]
async fn invalid_and_endless_reports_are_not_stored(pool: PgPool) {
    let w = world(pool).await;
    let mut direction = transfer("ben", 2, "/a");
    let mut info = transfer("ben", 0, "/a");
    info["info"] = json!("{}");
    let mut nonce = transfer("ben", 0, "/a");
    nonce["nonce"] = json!("x");
    for report in [&direction, &info, &nonce, &json!({})] {
        assert_eq!(w.send("file", report).await, StatusCode::BAD_REQUEST);
    }
    assert_eq!(w.send("alarm", &json!({ "id": "ben-pc" })).await, StatusCode::BAD_REQUEST);
    // Control characters could change how a terminal shows an exported file.
    direction["type"] = json!(0);
    direction["path"] = json!(format!("/a\u{1b}[2J\n{}", "x".repeat(2000)));
    let names: Vec<_> = (0..11).map(|number| json!([format!("{number}\r"), 1])).collect();
    direction["info"] = json!(json!({ "num": 11, "files": names }).to_string());
    w.send("file", &direction).await;
    let row = &w.rows("/files").await[0];
    assert_eq!(row["path"].as_str().unwrap().len(), 1024);
    assert!(row["path"].as_str().unwrap().starts_with("/a[2Jx"));
    assert_eq!(row["files"].as_array().unwrap().len(), 10);
    assert_eq!(row["files"][0][0], "0");

    w.sql(
        "INSERT INTO file_events (nonce, session_id, direction, path, is_file, file_count, files) \
         SELECT gen_random_uuid(), session_id, 'to_device', '', true, 1, '[]' FROM file_events, generate_series(1, 9999)",
    )
    .await;
    w.send("file", &transfer("ben", 0, "/one-too-many")).await;
    assert_eq!(w.root.get("/files").await.body["total"], 10_000);
}

#[sqlx::test]
async fn alarms_are_counted_for_one_device_and_kind(pool: PgPool) {
    let w = world(pool).await;
    let first = alarm("ben", 0);
    for report in [&first, &first, &alarm("ben", 0), &first, &alarm("ben", 10), &alarm("cem", 0), &alarm("cem", 77)] {
        assert_eq!(w.send("alarm", report).await, StatusCode::OK);
    }
    let mut foreign = alarm("ben", 0);
    foreign["uuid"] = json!("cem-uuid");
    w.send("alarm", &foreign).await;
    let mut seen: Vec<_> = w
        .rows("/alarms")
        .await
        .iter()
        .map(|row| format!("{} {} {}", row["device"].as_str().unwrap(), row["kind"].as_str().unwrap(), row["count"]))
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            "ben-pc address_not_allowed 2",
            "ben-pc id_not_allowed 1",
            "cem-pc address_not_allowed 1",
            "cem-pc unknown 1"
        ]
    );
    let row = &w.rows("/alarms?device=cem-pc").await[0];
    assert_eq!(
        (&row["peer_id"], &row["peer_name"], &row["address"]),
        (&json!("123456789"), &json!("stranger"), &json!("198.51.100.9"))
    );

    // A repeated report counts once even after the ten minutes, a new one starts another alarm.
    w.sql("UPDATE alarms SET first_at = now() - interval '11 minutes'").await;
    w.send("alarm", &first).await;
    assert_eq!(w.rows("/alarms").await.len(), 4);
    w.send("alarm", &alarm("ben", 0)).await;
    assert_eq!(w.rows("/alarms").await.len(), 5);
}

#[sqlx::test]
async fn parallel_alarms_are_all_counted(pool: PgPool) {
    let w = world(pool).await;
    let reports: Vec<_> = (0..4).map(|_| alarm("ben", 2)).collect();
    tokio::join!(
        w.send("alarm", &reports[0]),
        w.send("alarm", &reports[1]),
        w.send("alarm", &reports[2]),
        w.send("alarm", &reports[3])
    );
    let rows = w.rows("/alarms").await;
    assert_eq!((rows.len(), &rows[0]["count"]), (1, &json!(4)));

    // The second alarm waits until the first is stored. Otherwise both would start a row.
    let mut first = w.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM devices WHERE rustdesk_id = 'ben-pc' FOR NO KEY UPDATE")
        .execute(&mut *first)
        .await
        .unwrap();
    let (report, wait) = (alarm("ben", 3), Duration::from_millis(500));
    assert!(tokio::time::timeout(wait, w.send("alarm", &report)).await.is_err());
    first.rollback().await.unwrap();

    // Only the latest reports are remembered, so that a row does not grow for ever.
    for _ in 0..105 {
        w.send("alarm", &alarm("ben", 2)).await;
    }
    let last = alarm("ben", 2);
    w.send("alarm", &last).await;
    w.send("alarm", &last).await;
    let (count, kept): (i32, i32) = sqlx::query_as("SELECT count, cardinality(nonces) FROM alarms WHERE kind = 'six_attempts_in_a_minute'")
        .fetch_one(&w.pool)
        .await
        .unwrap();
    assert_eq!((count, kept), (110, 100));
}

#[sqlx::test]
async fn a_group_administrator_sees_only_devices_of_the_group(pool: PgPool) {
    let w = world(pool).await;
    for name in ["ada", "ben", "cem"] {
        w.send("file", &transfer(name, 0, "/a")).await;
        w.send("alarm", &alarm(name, 0)).await;
    }
    w.sql("INSERT INTO admin_rights (user_id, user_group_id, name) SELECT u.id, g.id, 'view_members' FROM users u, user_groups g WHERE u.username = 'cem'")
        .await;
    let viewer = w.root.signed_in("cem", PASSWORD).await;
    for log in ["connections", "files", "alarms"] {
        let mut seen: Vec<_> = w.ada.get(&format!("/{log}")).await.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["device"].as_str().unwrap().to_owned())
            .collect();
        seen.sort();
        assert_eq!(seen, ["ada-pc", "ben-pc"], "{log}");
        assert_eq!(w.ada.get(&format!("/{log}?device=cem-pc")).await.body["total"], 0);
        let (_, file) = download(&w.ada, &format!("/{log}.csv")).await;
        assert!(file.contains("ben-pc") && !file.contains("cem-pc"), "{file}");
        assert_eq!(w.rows(&format!("/{log}")).await.len(), 3);
        // Another right in the same group opens no log.
        assert_eq!(viewer.get(&format!("/{log}")).await.body["total"], 0);
    }
    assert_eq!(download(&w.ada, "/audit.csv").await.0, StatusCode::FORBIDDEN);
    // Nobody but a global administrator reads what is left of a deleted device.
    w.sql("DELETE FROM devices WHERE rustdesk_id = 'ben-pc'").await;
    assert_eq!(w.ada.get("/alarms").await.body["total"], 1);
    assert_eq!(w.rows("/alarms").await.len(), 3);
}

#[sqlx::test]
async fn a_file_holds_the_rows_of_the_list(options: PgPoolOptions, server: PgConnectOptions) {
    // One connection reads all files, so nothing of one log may be left for the next.
    let w = world(options.max_connections(1).connect_with(server).await.unwrap()).await;
    // More than one page of the largest size and more than one part of the file. Many rows share one time.
    w.sql(
        "INSERT INTO connections (id, device_id, rustdesk_id, username, address, transport, allowed, reason, roles, forbidden) \
         SELECT gen_random_uuid(), id, rustdesk_id, 'user ' || n, '198.51.100.7', 'tcp', false, 'no_access', '{}', '{}' \
         FROM devices, generate_series(1, 1000) n WHERE rustdesk_id = 'ben-pc'",
    )
    .await;
    let mut listed = Vec::new();
    for page in 1..=11 {
        listed.extend(w.rows(&format!("/connections?device=ben-pc&page_size=100&page={page}")).await);
    }
    assert_eq!(listed.len(), 1001);
    let (status, file) = download(&w.root, "/connections.csv?device=ben-pc").await;
    assert_eq!(status, StatusCode::OK);
    let lines: Vec<_> = file.split_terminator("\r\n").collect();
    assert_eq!(
        lines[0],
        "decided_at,user,device,address,connection_type,transport,state,reason,roles,forbidden,attempts,started_at,ended_at,disconnect,notes,id"
    );
    assert_eq!(lines.len(), 1002);
    for (line, row) in lines[1..].iter().zip(&listed) {
        let start = format!("\"{}\",\"{}\",\"ben-pc\",", row["decided_at"].as_str().unwrap(), row["user"].as_str().unwrap());
        assert!(line.starts_with(&start), "{line}");
        assert!(line.ends_with(&format!(",\"{}\"", row["id"].as_str().unwrap())), "{line}");
    }
    let (_, audit) = download(&w.root, "/audit.csv?device=ben").await;
    assert_eq!(audit.lines().count() - 1, w.rows("/audit?device=ben").await.len());
    assert!(audit.lines().count() > 1);
}

#[sqlx::test]
async fn a_spreadsheet_runs_no_cell(pool: PgPool) {
    let w = world(pool).await;
    for path in ["=1+1", " +1", "@SUM(A1)", "-1", "＝1", "/a \"b\", c", "/plain=1", "/a;=1+1", "/a,\"@b"] {
        w.send("file", &transfer("ben", 0, path)).await;
    }
    let (_, file) = download(&w.root, "/files.csv").await;
    for cell in [
        "\"'=1+1\"",
        "\" '+1\"",
        "\"'@SUM(A1)\"",
        "\"'-1\"",
        "\"'＝1\"",
        "\"/a \"\"b\"\", c\"",
        "\"/plain=1\"",
        // The program may split at another character than the comma.
        "\"/a;'=1+1\"",
        "\"/a,\"\"'@b\"",
    ] {
        assert!(file.contains(&format!(",{cell},")), "{cell} in {file}");
    }
}

#[sqlx::test]
async fn a_failed_file_is_broken_off(pool: PgPool) {
    let w = world(pool).await;
    // The statement fails after the reply has started.
    w.sql("ALTER TABLE connections RENAME COLUMN reason TO gone").await;
    let request = Request::get("/admin/v1/connections.csv")
        .header(header::COOKIE, w.root.cookie.as_ref().unwrap())
        .body(Body::empty())
        .unwrap();
    let response = w.root.app.clone().oneshot(request).await.unwrap();
    assert!(response.into_body().collect().await.is_err());
}

/// The ID of the connection of `<name>-pc`.
async fn connection(w: &World, name: &str) -> String {
    w.rows(&format!("/connections?device={name}-pc")).await[0]["id"].as_str().unwrap().to_owned()
}

async fn note(console: &Console, connection: &str, text: &str) -> StatusCode {
    let path = format!("/connections/{connection}/note");
    console.call(Method::PUT, &path, json!({ "text": text })).await.status
}

#[sqlx::test]
async fn only_its_author_changes_a_note(pool: PgPool) {
    let w = world(pool).await;
    let (ben, cem) = (connection(&w, "ben").await, connection(&w, "cem").await);
    assert_eq!(note(&w.ada, &ben, " =first ").await, StatusCode::NO_CONTENT);
    assert_eq!(note(&w.root, &ben, "other").await, StatusCode::NO_CONTENT);
    assert_eq!(note(&w.ada, &cem, "out of scope").await, StatusCode::NOT_FOUND);
    assert_eq!(note(&w.root, &Uuid::new_v4().to_string(), "none").await, StatusCode::NOT_FOUND);
    assert_eq!(note(&w.root, &ben, &"x".repeat(2001)).await, StatusCode::BAD_REQUEST);
    let texts = |rows: &[Value]| -> Vec<String> {
        let notes = rows[0]["notes"].as_array().unwrap().iter();
        let mut notes: Vec<_> = notes
            .map(|n| format!("{}: {}", n["author"].as_str().unwrap(), n["text"].as_str().unwrap()))
            .collect();
        notes.sort();
        notes
    };
    let path = "/connections?device=ben-pc";
    assert_eq!(texts(&w.rows(path).await), ["ada: =first", "root: other"]);
    assert_eq!(note(&w.root, &ben, "").await, StatusCode::NO_CONTENT);
    assert_eq!(texts(&w.rows(path).await), ["ada: =first"]);
    assert_eq!(note(&w.ada, &ben, "second").await, StatusCode::NO_CONTENT);
    assert_eq!(texts(&w.rows(path).await), ["ada: second"]);
    assert!(download(&w.ada, "/connections.csv").await.1.contains("second"));
    let events = w.rows("/audit?device=ben-pc").await;
    let seen: Vec<_> = events
        .iter()
        .map(|event| (&event["action"], &event["actor"], &event["changes"]["deleted"]))
        .collect();
    assert_eq!(seen.len(), 4);
    assert_eq!(seen[1], (&json!("connection.note"), &json!("root"), &json!(true)));

    // The note outlives the account, and a new account of the same name does not get it.
    w.sql("DELETE FROM devices WHERE rustdesk_id = 'ada-pc'").await;
    w.sql("DELETE FROM users WHERE username = 'ada'").await;
    assert_eq!(texts(&w.rows(path).await), ["ada: second"]);
}

#[sqlx::test]
async fn only_what_is_too_old_is_deleted(pool: PgPool) {
    let w = world(pool).await;
    assert_eq!(w.root.get("/log-retention").await.body, json!({ "days": 180 }));
    for name in ["ada", "ben", "cem"] {
        w.send("file", &transfer(name, 0, "/a")).await;
        w.send("alarm", &alarm(name, 0)).await;
    }
    let events = w.root.get("/audit").await.body["total"].as_i64().unwrap();
    retention::clean_up(&w.pool).await.unwrap();
    assert_eq!(w.root.get("/audit").await.body["total"], events);

    // ben is too old. ada has an old connection, but a file from today. cem is one day short of the limit.
    w.sql("UPDATE connections SET decided_at = now() - interval '181 days' WHERE rustdesk_id <> 'cem-pc'")
        .await;
    w.sql("UPDATE connections SET decided_at = now() - interval '179 days' WHERE rustdesk_id = 'cem-pc'")
        .await;
    w.sql("UPDATE connection_sessions SET reached_at = now() - interval '181 days', authorized_at = now() - interval '181 days'")
        .await;
    w.sql(
        "UPDATE file_events f SET at = now() - interval '181 days' FROM connection_sessions s JOIN connections c ON c.id = s.connection_id \
         WHERE s.id = f.session_id AND c.rustdesk_id <> 'ada-pc'",
    )
    .await;
    w.sql("UPDATE alarms SET first_at = now() - interval '200 days'").await;
    w.sql("UPDATE alarms SET last_at = now() - interval '181 days' WHERE rustdesk_id = 'ben-pc'")
        .await;
    // More than one batch.
    w.sql(
        "INSERT INTO connections (id, rustdesk_id, username, address, transport, allowed, reason, roles, forbidden, decided_at) \
         SELECT gen_random_uuid(), 'gone', '', '', 'tcp', false, '', '{}', '{}', now() - interval '1 year' FROM generate_series(1, 1500)",
    )
    .await;
    w.sql("INSERT INTO audit_events (at, actor_name, action, scope, target) VALUES (now() - interval '10 years', 'x', 'old', 'x', 'x')")
        .await;
    retention::clean_up(&w.pool).await.unwrap();
    let devices = |rows: Vec<Value>| -> Vec<String> {
        let mut devices: Vec<_> = rows.iter().map(|row| row["device"].as_str().unwrap().to_owned()).collect();
        devices.sort();
        devices
    };
    assert_eq!(devices(w.rows("/connections").await), ["ada-pc", "cem-pc"]);
    assert_eq!(devices(w.rows("/files").await), ["ada-pc"]);
    assert_eq!(devices(w.rows("/alarms").await), ["ada-pc", "cem-pc"]);
    let audit = w.rows("/audit").await;
    assert_eq!(i64::try_from(audit.len()).unwrap(), events + 2);
    let event = audit.iter().find(|event| event["action"] == "logs.clean_up").unwrap();
    assert_eq!(event["actor"], "service");
    assert_eq!(
        event["changes"],
        json!({ "days": 180, "deleted": { "files": 2, "connections": 1501, "alarms": 1 } })
    );
}

#[sqlx::test]
async fn a_global_administrator_sets_the_retention(pool: PgPool) {
    let w = world(pool).await;
    let set = |console: Console, days: i32| async move { console.call(Method::PUT, "/log-retention", json!({ "days": days })).await.status };
    for days in [6, 3651] {
        assert_eq!(set(w.root.clone(), days).await, StatusCode::BAD_REQUEST);
    }
    assert_eq!(set(w.ada.clone(), 7).await, StatusCode::FORBIDDEN);
    assert_eq!(w.ada.get("/log-retention").await.status, StatusCode::FORBIDDEN);
    assert_eq!(set(w.root.clone(), 7).await, StatusCode::NO_CONTENT);
    assert_eq!(w.root.get("/log-retention").await.body, json!({ "days": 7 }));
    let event = &w.rows("/audit").await[0];
    assert_eq!(
        (&event["action"], &event["changes"]),
        (&json!("logs.retention"), &json!({ "before": 180, "after": 7 }))
    );
    w.sql("UPDATE connections SET decided_at = now() - interval '8 days'").await;
    w.sql("UPDATE connection_sessions SET reached_at = now() - interval '8 days', authorized_at = NULL")
        .await;
    retention::clean_up(&w.pool).await.unwrap();
    assert!(w.rows("/connections").await.is_empty());
}
