//! The /api routes that the stock client calls. Shapes are checked against client-api.yaml by tests/compat.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::{Console, PASSWORD, add_user, admin};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const ID: &str = "100000001";
const UUID: &str = "dXVpZC1zeW50aGV0aWMtMQ==";

struct Reply {
    status: StatusCode,
    text: String,
    json: Value,
}

async fn call(app: &Router, method: Method, path: &str, token: Option<&str>, body: impl Into<Body>) -> Reply {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8");
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app.clone().oneshot(request.body(body.into()).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let json = serde_json::from_str(&text).unwrap_or(Value::Null);
    Reply { status, text, json }
}

async fn post(app: &Router, path: &str, body: Value) -> Reply {
    call(app, Method::POST, path, None, body.to_string()).await
}

async fn get(app: &Router, path: &str, token: &str) -> Reply {
    call(app, Method::GET, path, Some(token), "").await
}

fn login_body(name: &str, password: &str, id: &str, uuid: &str) -> Value {
    json!({ "username": name, "password": password, "id": id, "uuid": uuid, "autoLogin": true, "type": "account",
            "deviceInfo": { "os": "linux", "type": "client", "name": "lab-pc" } })
}

async fn login_on(app: &Router, name: &str, id: &str, uuid: &str) -> String {
    let reply = post(app, "/api/login", login_body(name, PASSWORD, id, uuid)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    reply.json["access_token"].as_str().unwrap().to_owned()
}

async fn login(app: &Router, name: &str) -> String {
    login_on(app, name, ID, UUID).await
}

async fn user_status(app: &Router, token: &str) -> StatusCode {
    call(app, Method::POST, "/api/currentUser", Some(token), "{}").await.status
}

fn sysinfo(id: &str, uuid: &str) -> Value {
    json!({ "id": id, "uuid": uuid, "version": "1.5.5", "os": "linux / Test", "hostname": "reported", "username": "someone", "cpu": "c", "memory": "1GB" })
}

/// A console administrator and two accounts, `alice` and `bob`.
async fn two_users(pool: &PgPool) -> Console {
    let console = admin(pool).await;
    add_user(&console, "alice").await;
    add_user(&console, "bob").await;
    console
}

// Sessions

#[sqlx::test]
async fn login_returns_a_token_and_the_user(pool: PgPool) {
    let app = two_users(&pool).await.app;
    let reply = post(&app, "/api/login", login_body("Alice", PASSWORD, ID, UUID)).await;
    assert_eq!(reply.json["type"], "access_token");
    assert_eq!(
        reply.json["user"],
        json!({ "name": "alice", "display_name": "alice", "status": 1, "is_admin": false })
    );
    let token = reply.json["access_token"].as_str().unwrap();
    let current = call(&app, Method::POST, "/api/currentUser", Some(token), "{}").await;
    assert_eq!(current.json, reply.json["user"]);
}

#[sqlx::test]
async fn refused_logins_look_the_same(pool: PgPool) {
    let console = two_users(&pool).await;
    let id = add_user(&console, "dora").await;
    console.call(Method::PATCH, &format!("/users/{id}"), json!({ "disabled": true })).await;
    let wrong = post(&console.app, "/api/login", login_body("alice", "wrong password", ID, UUID)).await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert!(wrong.json["error"].is_string());
    for body in [
        login_body("nobody", PASSWORD, ID, UUID),
        login_body("dora", PASSWORD, ID, UUID),
        login_body("a\0b", PASSWORD, ID, UUID),
        json!({ "id": ID, "uuid": UUID }),
        json!("not an object"),
    ] {
        let reply = post(&console.app, "/api/login", body).await;
        assert_eq!((reply.status, &reply.text), (wrong.status, &wrong.text));
    }
}

#[sqlx::test]
async fn login_shares_the_attempt_limit_with_the_console(pool: PgPool) {
    let console = two_users(&pool).await;
    for _ in 0..5 {
        console.sign_in("alice", "wrong password").await;
        post(&console.app, "/api/login", login_body("alice", "wrong password", ID, UUID)).await;
    }
    let reply = post(&console.app, "/api/login", login_body("alice", PASSWORD, ID, UUID)).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
}

#[sqlx::test]
async fn client_and_console_sessions_do_not_mix(pool: PgPool) {
    let console = admin(&pool).await;
    let token = login(&console.app, "root").await;
    let forged = Console {
        app: console.app.clone(),
        cookie: Some(format!("__Host-proteodesk_session={token}")),
        csrf: None,
    };
    assert_eq!(forged.get("/session").await.status, StatusCode::UNAUTHORIZED);
    let cookie = console.cookie.unwrap();
    let console_token = cookie.split_once('=').unwrap().1;
    assert_eq!(user_status(&console.app, console_token).await, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn logout_ends_only_its_own_session(pool: PgPool) {
    let app = two_users(&pool).await.app;
    let (first, second) = (login(&app, "alice").await, login(&app, "alice").await);
    let reply = call(&app, Method::POST, "/api/logout", Some(&first), "{}").await;
    assert_eq!((reply.status, reply.text.as_str()), (StatusCode::OK, ""));
    assert_eq!(user_status(&app, &first).await, StatusCode::UNAUTHORIZED);
    assert_eq!(user_status(&app, &second).await, StatusCode::OK);
}

#[sqlx::test]
async fn disabled_expired_and_forced_out_sessions_stop_working(pool: PgPool) {
    let console = two_users(&pool).await;
    let dora = add_user(&console, "dora").await;
    let token = login(&console.app, "dora").await;
    console.call(Method::DELETE, &format!("/users/{dora}/sessions"), Value::Null).await;
    assert_eq!(user_status(&console.app, &token).await, StatusCode::UNAUTHORIZED);

    let token = login(&console.app, "dora").await;
    console.call(Method::PATCH, &format!("/users/{dora}"), json!({ "disabled": true })).await;
    assert_eq!(user_status(&console.app, &token).await, StatusCode::UNAUTHORIZED);

    let token = login(&console.app, "alice").await;
    sqlx::query("UPDATE sessions SET expires_at = now() - interval '1 minute' WHERE kind = 'client'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(user_status(&console.app, &token).await, StatusCode::UNAUTHORIZED);
}

// Devices

#[sqlx::test]
async fn signing_in_again_does_not_duplicate_the_device(pool: PgPool) {
    let console = two_users(&pool).await;
    let logins = (0..4).map(|_| {
        let app = console.app.clone();
        tokio::spawn(async move { login(&app, "alice").await })
    });
    for login in logins.collect::<Vec<_>>() {
        login.await.unwrap();
    }
    post(&console.app, "/api/sysinfo", sysinfo(ID, UUID)).await;
    post(&console.app, "/api/heartbeat", json!({ "id": ID, "uuid": UUID, "ver": 1005005 })).await;
    let devices = console.get("/devices").await.body;
    assert_eq!(devices["total"], 1);
    let device = &devices["items"][0];
    assert_eq!((&device["rustdesk_id"], &device["owner"]), (&json!(ID), &json!("alice")));
    assert_eq!((&device["verified"], &device["stale"]), (&json!(false), &json!(false)));
    let added: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE action = 'device.add' AND actor_name = 'alice'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(added, 1);
}

#[sqlx::test]
async fn knowing_id_and_uuid_does_not_take_over_a_device(pool: PgPool) {
    let app = two_users(&pool).await.app;
    let alice = login(&app, "alice").await;
    for uuid in [UUID, "b3RoZXI="] {
        let bob = login_on(&app, "bob", ID, uuid).await;
        assert_eq!(get(&app, "/api/peers?current=1&pageSize=100", &bob).await.json["total"], 0);
    }
    assert_eq!(get(&app, "/api/peers?current=1&pageSize=100", &alice).await.json["total"], 1);
}

#[sqlx::test]
async fn unusable_device_values_do_not_block_the_login(pool: PgPool) {
    let console = two_users(&pool).await;
    let long = "9".repeat(65);
    for (id, uuid) in [("", UUID), ("a\0b", UUID), (long.as_str(), UUID), (ID, ""), (ID, "a\0b")] {
        login_on(&console.app, "alice", id, uuid).await;
    }
    assert_eq!(console.get("/devices").await.body["total"], 0);
}

#[sqlx::test]
async fn sysinfo_updates_only_a_known_device(pool: PgPool) {
    let console = two_users(&pool).await;
    let app = &console.app;
    let alice = login(app, "alice").await;
    for (id, uuid) in [("999", UUID), (ID, "b3RoZXI=")] {
        // The same answer for both, so it does not show which IDs exist.
        assert_eq!(post(app, "/api/sysinfo", sysinfo(id, uuid)).await.text, "ID_NOT_FOUND");
    }
    let peers = "/api/peers?current=1&pageSize=100";
    assert_eq!(get(app, peers, &alice).await.json["data"][0]["info"]["device_name"], "lab-pc");
    let mut report = sysinfo(ID, UUID);
    report["hostname"] = json!(format!("re\0ported{}", "x".repeat(500)));
    assert_eq!(post(app, "/api/sysinfo", report).await.text, "SYSINFO_UPDATED");
    let page = get(app, peers, &alice).await.json;
    assert_eq!(page["total"], 1);
    let info = &page["data"][0]["info"];
    assert!(info["device_name"].as_str().unwrap().starts_with("reportedx"));
    assert_eq!(info["device_name"].as_str().unwrap().len(), 255);
    assert_eq!((&info["os"], &info["username"]), (&json!("linux / Test"), &json!("someone")));
    assert_eq!(console.get("/devices").await.body["total"], 1);
}

#[sqlx::test]
async fn silent_devices_are_flagged_stale(pool: PgPool) {
    let console = two_users(&pool).await;
    let alice = login(&console.app, "alice").await;
    sqlx::query("UPDATE devices SET last_seen_at = now() - interval '1 hour'")
        .execute(&pool)
        .await
        .unwrap();
    let beat = |uuid: &str| json!({ "id": ID, "uuid": uuid, "ver": 1005005 });
    let reply = post(&console.app, "/api/heartbeat", beat("b3RoZXI=")).await;
    assert_eq!((reply.status, reply.json), (StatusCode::OK, json!({})));
    assert_eq!(console.get("/devices").await.body["items"][0]["stale"], true);
    let note = |page: Reply| page.json["data"][0]["note"].as_str().unwrap().to_owned();
    let peers = "/api/peers?current=1&pageSize=100";
    assert_eq!(note(get(&console.app, peers, &alice).await), "Unverified device, no recent contact");
    post(&console.app, "/api/heartbeat", beat(UUID)).await;
    assert_eq!(console.get("/devices").await.body["items"][0]["stale"], false);
    assert_eq!(note(get(&console.app, peers, &alice).await), "Unverified device");
}

#[sqlx::test]
async fn unreadable_reports_are_refused(pool: PgPool) {
    let app = Console::new(&pool).app;
    for path in ["/api/sysinfo", "/api/heartbeat"] {
        assert_eq!(call(&app, Method::POST, path, None, "{").await.status, StatusCode::BAD_REQUEST);
    }
}

// Lists

#[sqlx::test]
async fn lists_and_counts_hold_only_what_the_caller_may_see(pool: PgPool) {
    let app = two_users(&pool).await.app;
    let (alice, bob) = (login_on(&app, "alice", "", "").await, login_on(&app, "bob", "", "").await);
    sqlx::query(
        "INSERT INTO devices (id, rustdesk_id, uuid, owner_id) \
         SELECT gen_random_uuid(), u.username || '-' || n, 'x', u.id FROM users u, generate_series(1, 101) n \
         WHERE u.username = 'alice' OR (u.username = 'bob' AND n <= 2)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut seen = std::collections::HashSet::new();
    for (current, rows) in [(1, 100), (2, 1), (3, 0)] {
        let page = get(&app, &format!("/api/peers?current={current}&pageSize=100&accessible=&status=1"), &alice)
            .await
            .json;
        assert_eq!(page["total"], 101);
        let data = page["data"].as_array().unwrap();
        assert_eq!(data.len(), rows);
        assert!(data.iter().all(|row| row["user_name"] == "alice"));
        seen.extend(data.iter().map(|row| row["id"].as_str().unwrap().to_owned()));
    }
    assert_eq!(seen.len(), 101);
    assert_eq!(get(&app, "/api/peers?current=1&pageSize=100", &bob).await.json["total"], 2);
    let users = get(&app, "/api/users?current=1&pageSize=100", &bob).await.json;
    assert_eq!((&users["total"], &users["data"][0]["name"]), (&json!(1), &json!("bob")));
    assert_eq!(
        get(&app, "/api/users?current=2&pageSize=100", &bob).await.json,
        json!({ "total": 1, "data": [] })
    );
}

#[sqlx::test]
async fn lists_need_a_session_and_a_valid_page(pool: PgPool) {
    let app = two_users(&pool).await.app;
    let alice = login(&app, "alice").await;
    for list in ["/api/users", "/api/peers", "/api/device-group/accessible"] {
        let path = format!("{list}?current=1&pageSize=100");
        assert_eq!(call(&app, Method::GET, &path, None, "").await.status, StatusCode::UNAUTHORIZED);
        assert_eq!(get(&app, &path, &alice).await.status, StatusCode::OK);
        for query in [
            "current=0&pageSize=100",
            "current=1&pageSize=0",
            "current=1&pageSize=1001",
            "current=x&pageSize=1",
        ] {
            assert_eq!(get(&app, &format!("{list}?{query}"), &alice).await.status, StatusCode::BAD_REQUEST);
        }
    }
    assert_eq!(Console::new(&pool).get("/devices").await.status, StatusCode::UNAUTHORIZED);
}
