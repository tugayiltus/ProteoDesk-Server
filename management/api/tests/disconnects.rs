//! Orders to end a session and their confirmation by the proven device (ADR-0012).

mod common;
#[path = "common/device.rs"]
mod device;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{PASSWORD, add_user};
use device::{DEVICE, Lab, key};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

struct World {
    lab: Lab,
    pool: PgPool,
    connection: String,
}

/// A verified device with a running session of the number 7.
async fn world(pool: PgPool) -> World {
    let lab = Lab::enrolled(&pool).await;
    assert_eq!(lab.send("pending", &key(1), "{}").await.0, StatusCode::OK);
    let device: Uuid = lab.device().await["id"].as_str().unwrap().parse().unwrap();
    let connection = Uuid::new_v4();
    sqlx::query(
        "WITH c AS (INSERT INTO connections (id, device_id, rustdesk_id, username, address, transport, allowed, reason, roles, forbidden) \
         SELECT $1, id, rustdesk_id, 'root', '', 'tcp', true, 'owner', '{}', '{}' FROM devices WHERE id = $2 RETURNING id) \
         INSERT INTO connection_sessions (connection_id, conn_id, authorized_at) SELECT id, 7, now() FROM c",
    )
    .bind(connection)
    .bind(device)
    .execute(&pool)
    .await
    .unwrap();
    let connection = connection.to_string();
    World { lab, pool, connection }
}

impl World {
    async fn order(&self) -> common::Reply {
        self.lab.root.post(&format!("/connections/{}/disconnect", self.connection), Value::Null).await
    }

    async fn hint(&self) -> bool {
        let uuid: String = sqlx::query_scalar("SELECT uuid FROM devices").fetch_one(&self.pool).await.unwrap();
        let beat = json!({ "id": DEVICE, "uuid": uuid }).to_string();
        let request = Request::post("/api/heartbeat").body(Body::from(beat)).unwrap();
        let response = self.lab.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let answer: Value = serde_json::from_slice(&bytes).unwrap();
        answer["proteodesk_pending"] == true
    }

    async fn offered(&self) -> Vec<Value> {
        let answer = self.lab.send("pending", &key(1), "{}").await;
        assert_eq!(answer.0, StatusCode::OK);
        answer.1["disconnects"].as_array().unwrap().clone()
    }

    async fn report(&self, number: &Value) -> StatusCode {
        let body = json!({ "disconnect": { "number": number } }).to_string();
        self.lab.send("result", &key(1), &body).await.0
    }

    async fn row(&self) -> Value {
        self.lab.root.get("/connections").await.body["items"][0].clone()
    }

    async fn sql(&self, statement: &'static str) {
        sqlx::query(statement).execute(&self.pool).await.unwrap();
    }
}

#[sqlx::test]
async fn the_target_confirms_a_disconnect(pool: PgPool) {
    let w = world(pool).await;
    assert!(!w.hint().await);
    assert_eq!(w.row().await["disconnect"], Value::Null);
    assert_eq!(w.order().await.status, StatusCode::ACCEPTED);
    assert!(w.hint().await);
    assert_eq!((&w.row().await["disconnect"], &w.row().await["state"]), (&json!("waiting"), &json!("started")));
    // A second order while one waits changes nothing.
    assert_eq!(w.order().await.status, StatusCode::CONFLICT);
    let orders = w.offered().await;
    assert_eq!(orders.len(), 1);
    assert_eq!((&orders[0]["conn_audit_ref"], &orders[0]["conn_id"]), (&json!(w.connection), &json!(7)));
    // Repeated until the device confirms, then never again.
    assert_eq!(w.offered().await, orders);
    for _ in 0..2 {
        assert_eq!(w.report(&orders[0]["number"]).await, StatusCode::NO_CONTENT);
    }
    assert_eq!((&w.row().await["disconnect"], &w.row().await["state"]), (&json!("confirmed"), &json!("ended")));
    assert!(w.offered().await.is_empty());
    assert!(!w.hint().await);
    assert_eq!(w.order().await.status, StatusCode::CONFLICT);
    let events = w.lab.events("connection.disconnect").await;
    assert_eq!(events, [json!({ "connection": w.connection })]);
}

#[sqlx::test]
async fn an_old_order_is_not_carried_out(pool: PgPool) {
    let w = world(pool).await;
    w.order().await;
    let kept: bool = sqlx::query_scalar("SELECT expires_at BETWEEN now() + interval '50 seconds' AND now() + interval '60 seconds' FROM disconnect_orders")
        .fetch_one(&w.pool)
        .await
        .unwrap();
    assert!(kept);
    w.sql("UPDATE disconnect_orders SET expires_at = now() - interval '1 second'").await;
    assert!(!w.hint().await);
    assert!(w.offered().await.is_empty());
    assert_eq!((&w.row().await["disconnect"], &w.row().await["state"]), (&json!("expired"), &json!("started")));
    // It may be ordered again.
    assert_eq!(w.order().await.status, StatusCode::ACCEPTED);
    assert_eq!(w.offered().await.len(), 1);
}

#[sqlx::test]
async fn only_an_end_with_proof_stops_orders(pool: PgPool) {
    let w = world(pool).await;
    w.order().await;
    // This report has no proof.
    w.sql("UPDATE connection_sessions SET ended_at = now()").await;
    assert!(w.hint().await);
    assert_eq!(w.offered().await.len(), 1);
    assert_eq!(w.row().await["disconnect"], "waiting");
    w.sql("DELETE FROM disconnect_orders").await;
    assert_eq!(w.order().await.status, StatusCode::ACCEPTED);
    w.sql("UPDATE disconnect_orders SET confirmed_at = now()").await;
    let reply = w.order().await;
    assert_eq!(
        (reply.status, &reply.body["error"]),
        (StatusCode::CONFLICT, &json!("The session has already ended"))
    );
}

#[sqlx::test]
async fn a_new_session_after_a_confirmed_end_can_be_ended_too(pool: PgPool) {
    let w = world(pool).await;
    w.order().await;
    w.sql("UPDATE disconnect_orders SET confirmed_at = now()").await;
    assert_eq!(w.row().await["disconnect"], "confirmed");
    w.sql("INSERT INTO connection_sessions (connection_id, conn_id, authorized_at) SELECT id, 8, now() FROM connections")
        .await;
    assert_eq!((&w.row().await["disconnect"], &w.row().await["state"]), (&Value::Null, &json!("started")));
    assert_eq!(w.order().await.status, StatusCode::ACCEPTED);
    assert_eq!(w.row().await["disconnect"], "waiting");
    w.sql("UPDATE disconnect_orders SET confirmed_at = now()").await;
    assert_eq!(w.row().await["disconnect"], "confirmed");
}

#[sqlx::test]
async fn only_verified_devices_and_global_administrators_disconnect(pool: PgPool) {
    let w = world(pool).await;
    let path = format!("/connections/{}/disconnect", w.connection);
    let group = w.lab.root.post("/user-groups", json!({ "name": "Support" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let ada = add_user(&w.lab.root, "ada").await;
    let rights = json!({ "rights": ["view_members", "manage_members", "assign_devices"] });
    for (path, body) in [
        (format!("/user-groups/{group}/members/{ada}"), Value::Null),
        (format!("/user-groups/{group}/rights/{ada}"), rights),
    ] {
        assert!(w.lab.root.call(Method::PUT, &path, body).await.status.is_success());
    }
    let ada = w.lab.root.signed_in("ada", PASSWORD).await;
    assert_eq!(ada.post(&path, Value::Null).await.status, StatusCode::FORBIDDEN);
    let missing = format!("/connections/{}/disconnect", Uuid::new_v4());
    assert_eq!(w.lab.root.post(&missing, Value::Null).await.status, StatusCode::NOT_FOUND);
    for change in [
        "UPDATE devices SET disabled_at = now()",
        "UPDATE devices SET disabled_at = NULL, verified_at = NULL",
    ] {
        w.sql(change).await;
        let reply = w.order().await;
        assert_eq!(
            (reply.status, &reply.body["error"]),
            (StatusCode::CONFLICT, &json!("Not supported by this client"))
        );
    }
}

#[sqlx::test]
async fn a_device_confirms_only_its_own_orders(pool: PgPool) {
    let w = world(pool).await;
    assert_eq!(w.report(&json!(1)).await, StatusCode::CONFLICT);
    w.order().await;
    let number = w.offered().await[0]["number"].clone();
    // The order belongs to another device now.
    w.sql("INSERT INTO devices (id, rustdesk_id, uuid, owner_id, hostname, os) SELECT gen_random_uuid(), 'other', 'other', owner_id, '', '' FROM devices")
        .await;
    w.sql("UPDATE connections SET device_id = (SELECT id FROM devices WHERE rustdesk_id = 'other')")
        .await;
    assert!(!w.hint().await);
    assert!(w.offered().await.is_empty());
    assert_eq!(w.report(&number).await, StatusCode::CONFLICT);
    assert_eq!(w.row().await["disconnect"], "waiting");
}
