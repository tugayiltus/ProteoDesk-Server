//! Connection admission: every row of contracts/admission.md, control roles and the connection log.

mod common;
#[path = "common/overlap.rs"]
mod overlap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{Console, PASSWORD, add_user, admin};
use http_body_util::BodyExt;
use proteodesk_management::accept_service;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const SECRET: &str = "synthetic service secret of enough length";
/// The bits of ControlPermissions in rendezvous.proto, in their order.
const ACTIONS: [&str; 13] = [
    "keyboard",
    "remote_printer",
    "clipboard",
    "file",
    "audio",
    "camera",
    "terminal",
    "tunnel",
    "restart",
    "recording",
    "block_input",
    "settings",
    "privacy_mode",
];

/// `ada` is in Support, `cem` in Sales. Each owns the device `<name>-pc`. The device
/// `cem-pc` is in the device group Lab, which Support sees.
struct World {
    root: Console,
    ada: String,
    cem: String,
    support: String,
    sales: String,
    lab: String,
    ada_token: String,
    cem_token: String,
}

async fn send(console: &Console, method: Method, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = console.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into()),
    )
}

async fn client(console: &Console, name: &str) -> String {
    let login = json!({
        "username": name, "password": PASSWORD, "id": format!("{name}-pc"), "uuid": format!("{name}-uuid"),
        "autoLogin": true, "type": "account", "deviceInfo": { "os": "linux", "type": "client", "name": name },
    });
    let (status, reply) = send(console, Method::POST, "/api/login", "", login).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    reply["access_token"].as_str().unwrap().to_owned()
}

async fn create(console: &Console, path: &str, body: Value) -> String {
    let reply = console.post(path, body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    reply.body["id"].as_str().unwrap().to_owned()
}

async fn done(console: &Console, method: Method, path: &str, body: Value) {
    let reply = console.call(method, path, body).await;
    assert!(reply.status.is_success(), "{path}: {} {}", reply.status, reply.body);
}

async fn device(pool: &PgPool, name: &str) -> String {
    let id: uuid::Uuid = sqlx::query_scalar("SELECT id FROM devices WHERE rustdesk_id = $1")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap();
    id.to_string()
}

async fn world(pool: &PgPool) -> World {
    let mut root = admin(pool).await;
    root.app = accept_service(root.app, SECRET).unwrap();
    let ada = add_user(&root, "ada").await;
    let cem = add_user(&root, "cem").await;
    let ada_token = client(&root, "ada").await;
    let cem_token = client(&root, "cem").await;
    let support = create(&root, "/user-groups", json!({ "name": "Support" })).await;
    let sales = create(&root, "/user-groups", json!({ "name": "Sales" })).await;
    let lab = create(&root, "/device-groups", json!({ "name": "Lab" })).await;
    done(&root, Method::PUT, &format!("/user-groups/{support}/members/{ada}"), Value::Null).await;
    done(&root, Method::PUT, &format!("/user-groups/{sales}/members/{cem}"), Value::Null).await;
    done(&root, Method::PUT, &format!("/device-groups/{lab}/user-groups/{support}"), Value::Null).await;
    let cem_pc = device(pool, "cem-pc").await;
    done(&root, Method::PATCH, &format!("/devices/{cem_pc}"), json!({ "device_group_id": lab })).await;
    World {
        root,
        ada,
        cem,
        support,
        sales,
        lab,
        ada_token,
        cem_token,
    }
}

fn question(token: &str, target: &str) -> Value {
    json!({
        "target": target, "token": token, "request": "punch_hole", "connection_type": "desktop",
        "transport": "tcp", "address": "198.51.100.7",
    })
}

impl World {
    async fn ask(&self, body: Value) -> Value {
        let (status, reply) = send(&self.root, Method::POST, "/internal/v1/admission", SECRET, body).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        reply
    }

    async fn allowed(&self, body: Value) -> Value {
        let reply = self.ask(body).await;
        assert_eq!(reply["decision"], "allow", "{reply}");
        reply
    }

    /// How often the log counted a request for a device with this outcome.
    async fn counted(&self, target: &Value, reason: &str) -> u64 {
        let log = self.log().await;
        let same = log.iter().filter(|record| record["device"] == *target && record["reason"] == reason);
        same.map(|record| record["attempts"].as_u64().unwrap()).sum()
    }

    /// Checks a refusal and that the log counted it once, with its reason.
    async fn refused(&self, body: Value, reason: &str) -> Value {
        let target = body["target"].clone();
        let before = self.counted(&target, reason).await;
        let reply = self.ask(body).await;
        assert_eq!(reply["decision"], "deny", "{reply}");
        assert_eq!(reply.as_object().unwrap().len(), 2, "{reply}");
        assert_eq!(self.counted(&target, reason).await, before + 1, "{reason}");
        reply["message"].clone()
    }

    async fn role(&self, name: &str, forbidden: Value) -> String {
        create(&self.root, "/control-roles", json!({ "name": name, "forbidden": forbidden })).await
    }

    async fn give(&self, device_group: &str, user_group: &str, role: Value) {
        let path = format!("/device-groups/{device_group}/user-groups/{user_group}/control-role");
        done(&self.root, Method::PUT, &path, json!({ "control_role_id": role })).await;
    }

    async fn log(&self) -> Vec<Value> {
        let reply = self.root.get("/connections").await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        assert_eq!(reply.body["total"].as_u64().unwrap() as usize, reply.body["items"].as_array().unwrap().len());
        reply.body["items"].as_array().unwrap().clone()
    }

    async fn event(&self, body: Value) {
        let mut event = json!({ "id": "cem-pc", "uuid": "cem-uuid", "conn_id": 7, "session_id": 1, "nonce": "n" });
        event.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
        let (status, reply) = send(&self.root, Method::POST, "/api/audit/conn", "", event).await;
        // The client takes any other body as a failure and sends the event again.
        assert_eq!((status, reply), (StatusCode::OK, json!("")));
    }
}

#[sqlx::test]
async fn only_the_service_secret_opens_the_internal_api(pool: PgPool) {
    let w = world(&pool).await;
    let body = question(&w.ada_token, "ada-pc");
    for token in ["", "wrong", &w.ada_token, &SECRET[1..]] {
        let (status, _) = send(&w.root, Method::POST, "/internal/v1/admission", token, body.clone()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let without = Console::new(&pool);
    let (status, _) = send(&without, Method::POST, "/internal/v1/admission", SECRET, body).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(accept_service(without.app, "too short").is_err());
}

#[sqlx::test]
async fn unreadable_requests_get_no_decision(pool: PgPool) {
    let w = world(&pool).await;
    for (field, value) in [
        ("target", Value::Null),
        ("request", json!("other")),
        ("connection_type", json!("other")),
        ("transport", json!("udp")),
        ("address", json!("nowhere")),
        ("extra", json!(1)),
    ] {
        let mut body = question(&w.ada_token, "ada-pc");
        body[field] = value;
        let (status, _) = send(&w.root, Method::POST, "/internal/v1/admission", SECRET, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}");
    }
}

#[sqlx::test]
async fn an_owner_connects_without_restrictions(pool: PgPool) {
    let w = world(&pool).await;
    let reply = w.allowed(question(&w.ada_token, "ada-pc")).await;
    assert_eq!(reply["control_permissions"], 0);
    let record = &w.log().await[0];
    assert_eq!(record["id"], reply["audit_ref"]);
    for (field, value) in [
        ("allowed", json!(true)),
        ("reason", json!("owner")),
        ("user", json!("ada")),
        ("device", json!("ada-pc")),
        ("address", json!("198.51.100.7")),
        ("connection_type", json!("desktop")),
        ("transport", json!("tcp")),
        ("state", json!("allowed")),
    ] {
        assert_eq!(record[field], value, "{field}");
    }
}

#[sqlx::test]
async fn a_session_that_is_not_valid_is_refused(pool: PgPool) {
    let w = world(&pool).await;
    let console_token = w.root.cookie.as_deref().unwrap().split_once('=').unwrap().1.to_owned();
    let mut messages = Vec::new();
    for token in ["", "invented", &console_token] {
        messages.push(w.refused(question(token, "ada-pc"), "signed_out").await);
    }
    sqlx::query("UPDATE sessions SET expires_at = now() - interval '1 minute' WHERE kind = 'client' AND user_id = $1::uuid")
        .bind(&w.cem)
        .execute(&pool)
        .await
        .unwrap();
    messages.push(w.refused(question(&w.cem_token, "cem-pc"), "signed_out").await);
    w.allowed(question(&w.ada_token, "ada-pc")).await;
    done(&w.root, Method::DELETE, &format!("/users/{}/sessions", w.ada), Value::Null).await;
    messages.push(w.refused(question(&w.ada_token, "ada-pc"), "signed_out").await);
    let ada_token = client(&w.root, "ada").await;
    w.allowed(question(&ada_token, "ada-pc")).await;
    done(&w.root, Method::PATCH, &format!("/users/{}", w.ada), json!({ "disabled": true })).await;
    messages.push(w.refused(question(&ada_token, "ada-pc"), "signed_out").await);
    messages.dedup();
    assert_eq!(messages.len(), 1);
}

#[sqlx::test]
async fn seeing_a_device_is_not_permission_to_connect(pool: PgPool) {
    let w = world(&pool).await;
    let (_, seen) = send(&w.root, Method::GET, "/api/peers?current=1&pageSize=100", &w.ada_token, Value::Null).await;
    assert_eq!(seen["total"], 2);
    let no_grant = w.refused(question(&w.ada_token, "cem-pc"), "no_grant").await;
    let unknown = w.refused(question(&w.ada_token, "missing-pc"), "unknown_device").await;
    assert_eq!(no_grant, unknown);
    // Administrators have no way around it, whatever they may change in the console.
    let rights = format!("/user-groups/{}/rights/{}", w.support, w.ada);
    done(
        &w.root,
        Method::PUT,
        &rights,
        json!({ "rights": ["view_members", "manage_members", "assign_devices"] }),
    )
    .await;
    w.refused(question(&w.ada_token, "cem-pc"), "no_grant").await;
    sqlx::query("UPDATE users SET is_admin = true WHERE username = 'ada'")
        .execute(&pool)
        .await
        .unwrap();
    w.refused(question(&w.ada_token, "cem-pc"), "no_grant").await;
}

#[sqlx::test]
async fn a_control_role_opens_one_direction(pool: PgPool) {
    let w = world(&pool).await;
    let role = w.role("Helpdesk", json!(["file", "privacy_mode"])).await;
    w.give(&w.lab, &w.support, json!(role)).await;
    let reply = w.allowed(question(&w.ada_token, "cem-pc")).await;
    assert_eq!(reply["control_permissions"], (1u64 << 6) | (1 << 24));
    let record = &w.log().await[0];
    assert_eq!((&record["reason"], &record["roles"]), (&json!("role"), &json!(["Helpdesk"])));
    assert_eq!(record["forbidden"], json!(["file", "privacy_mode"]));
    w.refused(question(&w.cem_token, "ada-pc"), "no_grant").await;

    // Every way to lose the grant counts at the next request.
    // Support keeps another member, whose membership must not count for ada.
    done(&w.root, Method::PUT, &format!("/user-groups/{}/members/{}", w.support, w.cem), Value::Null).await;
    let member = format!("/user-groups/{}/members/{}", w.support, w.ada);
    done(&w.root, Method::DELETE, &member, Value::Null).await;
    w.refused(question(&w.ada_token, "cem-pc"), "no_grant").await;
    done(&w.root, Method::PUT, &member, Value::Null).await;
    w.allowed(question(&w.ada_token, "cem-pc")).await;
    w.give(&w.lab, &w.support, Value::Null).await;
    w.refused(question(&w.ada_token, "cem-pc"), "no_grant").await;
    w.give(&w.lab, &w.support, json!(role)).await;
    w.allowed(question(&w.ada_token, "cem-pc")).await;
    let cem_pc = format!("/devices/{}", device(&pool, "cem-pc").await);
    done(&w.root, Method::PATCH, &cem_pc, json!({ "device_group_id": null })).await;
    w.refused(question(&w.ada_token, "cem-pc"), "no_grant").await;
    done(&w.root, Method::PATCH, &cem_pc, json!({ "device_group_id": w.lab })).await;
    done(
        &w.root,
        Method::DELETE,
        &format!("/device-groups/{}/user-groups/{}", w.lab, w.support),
        Value::Null,
    )
    .await;
    w.refused(question(&w.ada_token, "cem-pc"), "no_grant").await;
}

#[sqlx::test]
async fn each_action_has_the_bit_of_the_client(pool: PgPool) {
    let w = world(&pool).await;
    for (bit, action) in ACTIONS.iter().enumerate() {
        let role = w.role(action, json!([action])).await;
        w.give(&w.lab, &w.support, json!(role)).await;
        let reply = w.allowed(question(&w.ada_token, "cem-pc")).await;
        assert_eq!(reply["control_permissions"], 1u64 << (2 * bit), "{action}");
    }
}

#[sqlx::test]
async fn several_roles_forbid_only_what_all_forbid(pool: PgPool) {
    let w = world(&pool).await;
    done(&w.root, Method::PUT, &format!("/user-groups/{}/members/{}", w.sales, w.ada), Value::Null).await;
    done(&w.root, Method::PUT, &format!("/device-groups/{}/user-groups/{}", w.lab, w.sales), Value::Null).await;
    let first = w.role("First", json!(["keyboard", "file"])).await;
    let second = w.role("Second", json!(["file", "audio"])).await;
    w.give(&w.lab, &w.support, json!(first)).await;
    // Sales sees the group without a role. That must not lift the restrictions of Support.
    let reply = w.allowed(question(&w.ada_token, "cem-pc")).await;
    assert_eq!(reply["control_permissions"], 1u64 | (1 << 6));
    w.give(&w.lab, &w.sales, json!(second)).await;
    let reply = w.allowed(question(&w.ada_token, "cem-pc")).await;
    assert_eq!(reply["control_permissions"], 1u64 << 6);
    assert_eq!(w.log().await[0]["roles"], json!(["First", "Second"]));
}

#[sqlx::test]
async fn a_role_can_forbid_a_whole_connection_type(pool: PgPool) {
    let w = world(&pool).await;
    for (action, types) in [
        ("file", vec!["file_transfer"]),
        ("tunnel", vec!["port_forward", "rdp"]),
        ("camera", vec!["camera"]),
        ("terminal", vec!["terminal"]),
    ] {
        let role = w.role(action, json!([action])).await;
        w.give(&w.lab, &w.support, json!(role)).await;
        for connection_type in ["desktop", "file_transfer", "port_forward", "rdp", "camera", "terminal"] {
            let mut body = question(&w.ada_token, "cem-pc");
            body["connection_type"] = json!(connection_type);
            if types.contains(&connection_type) {
                w.refused(body, "role_forbids").await;
            } else {
                w.allowed(body).await;
            }
        }
        let mut relay = question(&w.ada_token, "cem-pc");
        relay["request"] = json!("relay");
        relay["connection_type"] = Value::Null;
        w.allowed(relay).await;
    }
}

#[sqlx::test]
async fn a_disabled_device_is_closed_to_everyone(pool: PgPool) {
    let w = world(&pool).await;
    let role = w.role("Full", json!([])).await;
    w.give(&w.lab, &w.support, json!(role)).await;
    let cem_pc = format!("/devices/{}", device(&pool, "cem-pc").await);
    let reply = w.root.call(Method::PATCH, &cem_pc, json!({ "disabled": true })).await;
    assert_eq!((reply.status, &reply.body["disabled"]), (StatusCode::OK, &json!(true)));
    w.refused(question(&w.ada_token, "cem-pc"), "device_disabled").await;
    w.refused(question(&w.cem_token, "cem-pc"), "device_disabled").await;
    done(&w.root, Method::PATCH, &cem_pc, json!({ "disabled": false })).await;
    w.allowed(question(&w.cem_token, "cem-pc")).await;
    // The owner is gone, support still has to reach the machine.
    done(&w.root, Method::PATCH, &format!("/users/{}", w.cem), json!({ "disabled": true })).await;
    w.refused(question(&w.cem_token, "cem-pc"), "signed_out").await;
    w.allowed(question(&w.ada_token, "cem-pc")).await;
    let audit = w.root.get("/audit").await.body;
    let changes: Vec<_> = audit["items"].as_array().unwrap().iter().filter(|e| e["action"] == "device.update").collect();
    assert_eq!(changes[1]["changes"], json!({ "disabled": { "from": false, "to": true } }));
}

#[sqlx::test]
async fn one_connection_is_one_record(pool: PgPool) {
    let w = world(&pool).await;
    let punch = question(&w.cem_token, "cem-pc");
    let mut relay = punch.clone();
    relay["request"] = json!("relay");
    relay["connection_type"] = Value::Null;
    let first = w.allowed(punch.clone()).await["audit_ref"].clone();
    for body in [&punch, &punch, &relay] {
        assert_eq!(w.allowed(body.clone()).await["audit_ref"], first);
    }
    assert_eq!(w.log().await.len(), 1);
    assert_eq!(w.log().await[0]["attempts"], 4);

    // Another kind of connection, another account or a later time is another record.
    let mut files = punch.clone();
    files["connection_type"] = json!("file_transfer");
    assert_ne!(w.allowed(files).await["audit_ref"], first);
    sqlx::query("UPDATE connections SET decided_at = decided_at - interval '61 seconds'")
        .execute(&pool)
        .await
        .unwrap();
    assert_ne!(w.allowed(punch.clone()).await["audit_ref"], first);
    assert_eq!(w.log().await.len(), 3);

    // Parallel requests do not race into two records.
    sqlx::query("DELETE FROM connections").execute(&pool).await.unwrap();
    let replies = tokio::join!(w.allowed(punch.clone()), w.allowed(punch.clone()), w.allowed(punch.clone()), w.allowed(punch));
    assert_eq!(w.log().await.len(), 1);
    assert_eq!(replies.0["audit_ref"], replies.3["audit_ref"]);
}

#[sqlx::test]
async fn a_request_finds_the_record_of_the_one_before_it(pool: PgPool) {
    let w = world(&pool).await;
    let punch = question(&w.cem_token, "cem-pc");
    w.allowed(punch.clone()).await;
    sqlx::query("UPDATE connections SET decided_at = decided_at - interval '61 seconds'")
        .execute(&pool)
        .await
        .unwrap();
    // The same request, which has written its record and is not finished.
    let mut other = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("admission {} cem-pc", w.cem))
        .execute(&mut *other)
        .await
        .unwrap();
    let record: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO connections (id, user_id, username, device_id, rustdesk_id, address, connection_type, transport, allowed, reason, roles, forbidden) \
         SELECT gen_random_uuid(), user_id, username, device_id, rustdesk_id, address, connection_type, transport, allowed, reason, roles, forbidden \
         FROM connections RETURNING id",
    )
    .fetch_one(&mut *other)
    .await
    .unwrap();
    let reply = overlap::after(&pool, other, w.allowed(punch)).await;
    assert_eq!(reply["audit_ref"], record.to_string());
    assert_eq!(w.log().await.len(), 2);
}

#[sqlx::test]
async fn invented_targets_do_not_fill_the_log(pool: PgPool) {
    let w = world(&pool).await;
    assert_eq!(w.ask(question("", "missing-pc")).await["decision"], "deny");
    assert_eq!(w.log().await.len(), 0);
    w.refused(question("", "ada-pc"), "signed_out").await;
    w.refused(question("", "ada-pc"), "signed_out").await;
    assert_eq!(w.log().await.len(), 1);
}

#[sqlx::test]
async fn a_refused_connection_never_counts_as_reached(pool: PgPool) {
    let w = world(&pool).await;
    w.refused(question("", "cem-pc"), "signed_out").await;
    let reference: uuid::Uuid = sqlx::query_scalar("SELECT id FROM connections").fetch_one(&pool).await.unwrap();
    w.event(json!({ "action": "new", "conn_audit_ref": reference })).await;
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM connection_sessions").fetch_one(&pool).await.unwrap();
    assert_eq!(sessions, 0);
}

#[sqlx::test]
async fn the_device_reports_start_and_end(pool: PgPool) {
    let w = world(&pool).await;
    let reference = w.allowed(question(&w.cem_token, "cem-pc")).await["audit_ref"].clone();
    let state = async || w.log().await[0]["state"].as_str().unwrap().to_owned();

    // A reference from another device, an invented one and none at all change nothing.
    let new = json!({ "action": "new", "ip": "198.51.100.7", "conn_audit_ref": reference });
    let mut other = new.clone();
    other["id"] = json!("ada-pc");
    w.event(other).await;
    w.event(json!({ "action": "new", "conn_audit_ref": uuid::Uuid::new_v4() })).await;
    w.event(json!({ "action": "new", "conn_audit_ref": "invalid" })).await;
    w.event(json!({ "action": "new" })).await;
    w.event(json!({ "peer": ["cem-pc", "cem"], "type": 0 })).await;
    assert_eq!(state().await, "allowed");

    w.event(new.clone()).await;
    assert_eq!(state().await, "reached");
    // The direct attempt and the relay reach the device with one reference. One of them wins.
    let mut second = new.clone();
    second["conn_id"] = json!(8);
    w.event(second).await;
    w.event(json!({ "conn_id": 7, "action": "close" })).await;
    assert_eq!(state().await, "reached");
    let login = json!({ "conn_id": 8, "peer": ["cem-pc", "cem"], "type": 0 });
    w.event(login.clone()).await;
    assert_eq!(state().await, "started");
    let started = w.log().await[0]["started_at"].clone();
    w.event(login).await;
    w.event(new).await;
    assert_eq!(w.log().await[0]["started_at"], started);
    w.event(json!({ "conn_id": 8, "uuid": "forged", "action": "close" })).await;
    assert_eq!(state().await, "started");

    // A new connection while this one runs is a new record.
    let next = w.allowed(question(&w.cem_token, "cem-pc")).await["audit_ref"].clone();
    assert_ne!(next, reference);
    w.event(json!({ "conn_id": 8, "action": "close" })).await;
    let log = w.log().await;
    assert_eq!((log.len(), &log[1]["state"]), (2, &json!("ended")));
    assert!(log[1]["ended_at"].is_string());
    assert_eq!(log[0]["state"], "allowed");

    // The device counts its connections again from a low number after a restart.
    w.event(json!({ "conn_id": 8, "action": "new", "conn_audit_ref": next })).await;
    w.event(json!({ "conn_id": 8, "action": "close" })).await;
    let log = w.log().await;
    assert_eq!((&log[0]["state"], &log[1]["state"]), (&json!("not_authorized"), &json!("ended")));
}

#[sqlx::test]
async fn control_roles_are_managed_by_global_administrators(pool: PgPool) {
    let w = world(&pool).await;
    let list = w.root.get("/control-roles").await.body;
    let names: Vec<_> = list["items"].as_array().unwrap().iter().map(|role| role["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Full control", "View only"]);
    assert_eq!(list["items"][0]["forbidden"], json!([]));
    assert_eq!(list["items"][1]["forbidden"].as_array().unwrap().len(), ACTIONS.len());

    let role = w.role("Helpdesk", json!(["file", "file"])).await;
    let path = format!("/control-roles/{role}");
    for (body, status) in [
        (json!({ "name": "helpdesk", "forbidden": [] }), StatusCode::CONFLICT),
        (json!({ "name": "", "forbidden": [] }), StatusCode::BAD_REQUEST),
        (json!({ "name": "Usb", "forbidden": ["usb"] }), StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(w.root.post("/control-roles", body).await.status, status);
    }
    w.give(&w.lab, &w.support, json!(role)).await;
    assert_eq!(w.root.call(Method::DELETE, &path, Value::Null).await.status, StatusCode::CONFLICT);
    done(&w.root, Method::PATCH, &path, json!({ "name": "Desk", "forbidden": ["audio"] })).await;
    assert_eq!(w.allowed(question(&w.ada_token, "cem-pc")).await["control_permissions"], 1u64 << 8);
    let groups = w.root.get("/device-groups").await.body;
    assert_eq!(groups["items"][0]["user_groups"][0]["control_role"], json!({ "id": role, "name": "Desk" }));
    w.give(&w.lab, &w.support, Value::Null).await;
    done(&w.root, Method::DELETE, &path, Value::Null).await;

    let missing = uuid::Uuid::new_v4();
    let grant = format!("/device-groups/{}/user-groups/{}/control-role", w.lab, w.support);
    let ungranted = format!("/device-groups/{}/user-groups/{}/control-role", w.lab, w.sales);
    for (path, role) in [(&grant, json!(missing)), (&ungranted, Value::Null)] {
        assert_eq!(
            w.root.call(Method::PUT, path, json!({ "control_role_id": role })).await.status,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(w.root.call(Method::PUT, &grant, json!({})).await.status, StatusCode::BAD_REQUEST);

    let rights = format!("/user-groups/{}/rights/{}", w.support, w.ada);
    done(
        &w.root,
        Method::PUT,
        &rights,
        json!({ "rights": ["view_members", "manage_members", "assign_devices"] }),
    )
    .await;
    let ada = w.root.signed_in("ada", PASSWORD).await;
    let cem_pc = format!("/devices/{}", device(&pool, "cem-pc").await);
    for (method, path, body) in [
        (Method::GET, "/control-roles", Value::Null),
        (Method::POST, "/control-roles", json!({ "name": "Mine", "forbidden": [] })),
        (Method::PUT, grant.as_str(), json!({ "control_role_id": null })),
        (Method::PATCH, cem_pc.as_str(), json!({ "disabled": true })),
    ] {
        assert_eq!(ada.call(method, path, body).await.status, StatusCode::FORBIDDEN, "{path}");
    }

    let audit = w.root.get("/audit").await.body;
    let actions: Vec<_> = audit["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["action"].as_str().unwrap())
        .collect();
    for action in ["control_role.create", "control_role.update", "control_role.delete", "device_group.control_role"] {
        assert!(actions.contains(&action), "{action}");
    }
}
