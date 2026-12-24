//! Changes of a RustDesk ID (ADR-0014).

mod common;
#[path = "common/device.rs"]
mod device;

use axum::http::{Method, StatusCode};
use common::{PASSWORD, add_user};
use device::{Answer, DEVICE, Lab, Signed, key};
use serde_json::{Value, json};
use sqlx::PgPool;

const NEW: &str = "front-desk";
const OTHER: &str = "100000002";

struct World {
    lab: Lab,
    device: String,
}

async fn world(pool: &PgPool) -> World {
    let lab = Lab::enrolled(pool).await;
    // The proof makes the device a verified one.
    assert_eq!(lab.send("pending", &key(1), "{}").await.0, StatusCode::OK);
    let device = lab.device().await["id"].as_str().unwrap().to_owned();
    World { lab, device }
}

fn report(number: &Value, applied: bool) -> String {
    json!({ "id_change": { "number": number, "applied": applied } }).to_string()
}

impl World {
    async fn ask(&self, id: &str) -> StatusCode {
        self.lab.root.post(&format!("/devices/{}/ids", self.device), json!({ "id": id })).await.status
    }

    async fn ids(&self) -> Value {
        self.lab.root.get(&format!("/devices/{}/ids", self.device)).await.body
    }

    async fn offered(&self) -> Value {
        let (status, body) = self.lab.send("pending", &key(1), "{}").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["id_change"].clone()
    }

    async fn number(&self) -> Value {
        self.offered().await["number"].clone()
    }

    async fn answer(&self, number: &Value, applied: bool) -> StatusCode {
        self.lab.send("result", &key(1), &report(number, applied)).await.0
    }

    async fn changed(&self) -> Value {
        assert_eq!(self.ask(NEW).await, StatusCode::CREATED);
        let number = self.number().await;
        assert_eq!(self.answer(&number, true).await, StatusCode::NO_CONTENT);
        number
    }

    async fn free(&self, id: &str) -> StatusCode {
        self.lab
            .root
            .call(Method::DELETE, &format!("/devices/{}/ids/{id}", self.device), Value::Null)
            .await
            .status
    }

    async fn rustdesk_ids(&self) -> Vec<String> {
        let devices = self.lab.root.get("/devices").await.body;
        let ids = devices["items"].as_array().unwrap().iter();
        ids.map(|device| device["rustdesk_id"].as_str().unwrap().to_owned()).collect()
    }
}

async fn send_as(lab: &Lab, id: &str, purpose: &str, body: &str) -> Answer {
    let challenge = lab.challenge(id).await;
    let signed = Signed {
        id,
        ..Signed::new(purpose, &challenge, body)
    };
    let signature = signed.by(&key(1));
    let headers = [
        ("x-proteodesk-device", id),
        ("x-proteodesk-challenge", &challenge),
        ("x-proteodesk-signature", &signature),
    ];
    lab.post(purpose, &headers, body).await
}

async fn age(pool: &PgPool) {
    sqlx::query("UPDATE device_id_changes SET expires_at = now() - interval '1 second'")
        .execute(pool)
        .await
        .unwrap();
}

async fn hint(lab: &Lab, id: &str) -> Value {
    let body = json!({ "id": id, "uuid": format!("{DEVICE}-uuid") }).to_string();
    let request = axum::http::Request::post("/api/heartbeat").body(axum::body::Body::from(body)).unwrap();
    let response = tower::ServiceExt::oneshot(lab.app.clone(), request).await.unwrap();
    let bytes = http_body_util::BodyExt::collect(response.into_body()).await.unwrap().to_bytes();
    serde_json::from_slice::<Value>(&bytes).unwrap()["proteodesk_pending"].clone()
}

#[sqlx::test]
async fn only_a_reported_success_moves_the_id(pool: PgPool) {
    let w = world(&pool).await;
    assert_eq!(w.offered().await, Value::Null);
    assert_eq!(hint(&w.lab, DEVICE).await, Value::Null);
    assert_eq!(w.ask(NEW).await, StatusCode::CREATED);
    assert_eq!(hint(&w.lab, DEVICE).await, true);
    let offer = w.offered().await;
    assert_eq!(offer, json!({ "number": offer["number"], "id": NEW }));
    // The same offer again after a restart of the client.
    assert_eq!(w.offered().await, offer);
    assert_eq!(w.rustdesk_ids().await, [DEVICE]);
    assert_eq!(w.ids().await["waiting"]["new_id"], NEW);

    assert_eq!(w.answer(&offer["number"], true).await, StatusCode::NO_CONTENT);
    assert_eq!(w.rustdesk_ids().await, [NEW]);
    let ids = w.ids().await;
    assert_eq!(ids["waiting"], Value::Null);
    assert_eq!(ids["former"], json!([DEVICE]));
    let last = &ids["changes"][0];
    assert_eq!(
        (&last["old_id"], &last["new_id"], &last["state"]),
        (&json!(DEVICE), &json!(NEW), &json!("done"))
    );
    assert_eq!(last["requested_by"], "root");
    assert_eq!(hint(&w.lab, NEW).await, Value::Null);
    assert_eq!(w.lab.events("device.change_id").await, [json!({ "id": { "from": DEVICE, "to": NEW } })]);
}

#[sqlx::test]
async fn a_lost_answer_to_the_report_is_repeated_under_the_old_id(pool: PgPool) {
    let w = world(&pool).await;
    let number = w.changed().await;
    // The device still uses the old ID, so it gets the hint and the same change again.
    assert_eq!(hint(&w.lab, DEVICE).await, true);
    assert_eq!(w.offered().await, json!({ "number": number, "id": NEW }));
    assert_eq!(w.answer(&number, true).await, StatusCode::NO_CONTENT);
    assert_eq!(w.answer(&number, false).await, StatusCode::CONFLICT);
    assert_eq!(w.rustdesk_ids().await, [NEW]);
    assert_eq!(w.lab.events("device.change_id").await.len(), 1);
    assert_eq!(
        send_as(&w.lab, NEW, "pending", "{}").await,
        (StatusCode::OK, json!({ "strategy": null, "id_change": null, "disconnects": [] }))
    );
}

#[sqlx::test]
async fn a_refusal_keeps_the_old_id_and_ends_the_reservation(pool: PgPool) {
    let w = world(&pool).await;
    assert_eq!(w.ask(NEW).await, StatusCode::CREATED);
    let number = w.number().await;
    for _ in 0..2 {
        assert_eq!(w.answer(&number, false).await, StatusCode::NO_CONTENT);
    }
    assert_eq!(w.answer(&number, true).await, StatusCode::CONFLICT);
    assert_eq!(w.rustdesk_ids().await, [DEVICE]);
    assert_eq!(w.ids().await["changes"][0]["state"], "refused");
    assert_eq!(w.ids().await["former"], json!([]));
    assert_eq!(w.offered().await, Value::Null);
    assert_eq!(w.lab.events("device.change_id_refused").await.len(), 1);
    w.lab.enroll(NEW, &key(2)).await;
}

#[sqlx::test]
async fn a_reservation_ends_without_an_answer(pool: PgPool) {
    let w = world(&pool).await;
    assert_eq!(w.ask(NEW).await, StatusCode::CREATED);
    let number = w.number().await;
    age(&pool).await;
    assert_eq!(hint(&w.lab, DEVICE).await, Value::Null);
    assert_eq!(w.offered().await, Value::Null);
    assert_eq!(w.answer(&number, true).await, StatusCode::CONFLICT);
    assert_eq!(w.rustdesk_ids().await, [DEVICE]);
    let ids = w.ids().await;
    assert_eq!((&ids["waiting"], &ids["changes"][0]["state"]), (&Value::Null, &json!("expired")));
    // Both the device and the ID can be used again.
    assert_eq!(w.ask(NEW).await, StatusCode::CREATED);
    age(&pool).await;
    w.lab.enroll(NEW, &key(2)).await;
}

#[sqlx::test]
async fn an_id_in_use_reserved_or_given_up_is_not_available(pool: PgPool) {
    let w = world(&pool).await;
    w.lab.enroll(OTHER, &key(2)).await;
    w.lab.enroll("workshop", &key(3)).await;
    assert_eq!(w.ask("workshop").await, StatusCode::CONFLICT);
    assert_eq!(w.ask(NEW).await, StatusCode::CREATED);
    assert_eq!(w.ask("elsewhere").await, StatusCode::CONFLICT);
    assert_eq!(w.lab.try_enroll(NEW, &key(4)).await, json!({ "result": "ID_TAKEN" }));

    let number = w.number().await;
    assert_eq!(w.answer(&number, true).await, StatusCode::NO_CONTENT);
    assert_eq!(w.lab.try_enroll(DEVICE, &key(4)).await, json!({ "result": "ID_TAKEN" }));
    assert_eq!(w.free("workshop").await, StatusCode::NOT_FOUND);
    // The device may have missed the answer. Without its old ID it could not ask again.
    assert_eq!(w.free(DEVICE).await, StatusCode::CONFLICT);
    assert_eq!(hint(&w.lab, NEW).await, Value::Null);
    // Anyone who knows the ID and the uuid can send a heartbeat.
    assert_eq!(w.free(DEVICE).await, StatusCode::CONFLICT);
    // A proof under the old ID shows that the device did not switch yet.
    assert_eq!(send_as(&w.lab, DEVICE, "pending", "{}").await.0, StatusCode::OK);
    assert_eq!(w.free(DEVICE).await, StatusCode::CONFLICT);
    assert_eq!(send_as(&w.lab, NEW, "pending", "{}").await.0, StatusCode::OK);
    let other: uuid::Uuid = sqlx::query_scalar("SELECT id FROM devices WHERE rustdesk_id = $1")
        .bind(OTHER)
        .fetch_one(&pool)
        .await
        .unwrap();
    let foreign = format!("/devices/{other}/ids/{DEVICE}");
    assert_eq!(w.lab.root.call(Method::DELETE, &foreign, Value::Null).await.status, StatusCode::NOT_FOUND);
    assert_eq!(w.free(DEVICE).await, StatusCode::NO_CONTENT);
    assert_eq!(w.lab.events("device.free_id").await, [json!({ "id": DEVICE })]);
    w.lab.enroll(DEVICE, &key(4)).await;
    // The new device does not get the past of the old one.
    assert_eq!(w.ids().await["changes"][0]["old_id"], DEVICE);
}

#[sqlx::test]
async fn only_the_device_itself_can_return_to_an_id_it_gave_up(pool: PgPool) {
    let w = world(&pool).await;
    for id in ["reception", NEW, "reception"] {
        assert_eq!(w.ask(id).await, StatusCode::CREATED);
        let current = w.rustdesk_ids().await.remove(0);
        let offer = send_as(&w.lab, &current, "pending", "{}").await.1;
        let body = report(&offer["id_change"]["number"], true);
        assert_eq!(send_as(&w.lab, &current, "result", &body).await.0, StatusCode::NO_CONTENT);
    }
    assert_eq!(w.rustdesk_ids().await, ["reception"]);
    assert_eq!(w.ids().await["former"], json!([DEVICE, NEW]));
    // Another device cannot take one of them.
    w.lab.enroll(OTHER, &key(2)).await;
    let other: uuid::Uuid = sqlx::query_scalar("UPDATE devices SET verified_at = now() WHERE rustdesk_id = $1 RETURNING id")
        .bind(OTHER)
        .fetch_one(&pool)
        .await
        .unwrap();
    let path = format!("/devices/{other}/ids");
    assert_eq!(w.lab.root.post(&path, json!({ "id": NEW })).await.status, StatusCode::CONFLICT);
}

#[sqlx::test]
async fn two_devices_cannot_win_the_same_id(pool: PgPool) {
    let w = world(&pool).await;
    w.lab.enroll(OTHER, &key(1)).await;
    assert_eq!(send_as(&w.lab, OTHER, "pending", "{}").await.0, StatusCode::OK);
    let other: uuid::Uuid = sqlx::query_scalar("SELECT id FROM devices WHERE rustdesk_id = $1")
        .bind(OTHER)
        .fetch_one(&pool)
        .await
        .unwrap();
    let paths = [w.device.clone(), other.to_string()].map(|device| format!("/devices/{device}/ids"));
    let third = key(3);
    for round in 0..10 {
        let id = format!("contested-{round}");
        let ask = |path: &str| {
            let (path, body) = (path.to_owned(), json!({ "id": id }));
            let root = &w.lab.root;
            async move { root.post(&path, body).await.status }
        };
        let (first, second, enrolled) = tokio::join!(ask(&paths[0]), ask(&paths[1]), w.lab.try_enroll(&id, &third));
        let winners = [first == StatusCode::CREATED, second == StatusCode::CREATED, enrolled["result"] == "OK"];
        assert_eq!(winners.into_iter().filter(|won| *won).count(), 1, "{first} {second} {enrolled}");
        age(&pool).await;
    }
}

/// Waits until this many statements wait for a lock.
async fn blocked(pool: &PgPool, wanted: i64) {
    for _ in 0..200 {
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'")
            .fetch_one(pool)
            .await
            .unwrap();
        if count >= wanted {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("{wanted} statements never waited for a lock");
}

#[sqlx::test]
async fn an_id_is_not_taken_while_its_device_gives_it_up(pool: PgPool) {
    let w = world(&pool).await;
    assert_eq!(w.ask(NEW).await, StatusCode::CREATED);
    let number = w.number().await;
    // Stops the report after the device got its new ID and before the old one is seen as given up.
    let mut stop = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE address_book_peers IN SHARE MODE").execute(&mut *stop).await.unwrap();
    let stranger = key(4);
    let enroll = async {
        blocked(&pool, 1).await;
        w.lab.try_enroll(DEVICE, &stranger).await
    };
    let go_on = async {
        blocked(&pool, 2).await;
        stop.commit().await.unwrap();
    };
    let (reported, enrolled, ()) = tokio::join!(w.answer(&number, true), enroll, go_on);
    assert_eq!(reported, StatusCode::NO_CONTENT);
    assert_eq!(enrolled, json!({ "result": "ID_TAKEN" }));
    assert_eq!(w.rustdesk_ids().await, [NEW]);
}

#[sqlx::test]
async fn owner_group_and_books_stay(pool: PgPool) {
    let w = world(&pool).await;
    let root = &w.lab.root;
    let group = root.post("/device-groups", json!({ "name": "Lab" })).await.body["id"].clone();
    let path = format!("/devices/{}", w.device);
    assert_eq!(
        root.call(Method::PATCH, &path, json!({ "device_group_id": group })).await.status,
        StatusCode::OK
    );
    let before = w.lab.device().await;
    let mut books = Vec::new();
    for name in ["One", "Two"] {
        let id = root.post("/address-books", json!({ "name": name })).await.body["id"]
            .as_str()
            .unwrap()
            .to_owned();
        books.push(id.parse::<uuid::Uuid>().unwrap());
        sqlx::query("INSERT INTO address_book_peers (book_id, rustdesk_id, alias) VALUES ($1, $2, 'Desk')")
            .bind(books.last())
            .bind(DEVICE)
            .execute(&pool)
            .await
            .unwrap();
    }
    // Somebody already wrote the new ID into the second book.
    sqlx::query("INSERT INTO address_book_peers (book_id, rustdesk_id) VALUES ($1, $2)")
        .bind(books[1])
        .bind(NEW)
        .execute(&pool)
        .await
        .unwrap();
    w.changed().await;

    let after = root.get("/devices").await.body["items"][0].clone();
    for field in ["id", "owner", "device_group", "verified"] {
        assert_eq!(after[field], before[field], "{field}");
    }
    let entries: Vec<(String, String)> =
        sqlx::query_as("SELECT p.rustdesk_id, p.alias FROM address_book_peers p JOIN address_books b ON b.id = p.book_id ORDER BY b.name, p.rustdesk_id")
            .fetch_all(&pool)
            .await
            .unwrap();
    let entry = |id: &str, alias: &str| (id.to_owned(), alias.to_owned());
    assert_eq!(entries, [entry(NEW, "Desk"), entry(DEVICE, "Desk"), entry(NEW, "")]);
}

#[sqlx::test]
async fn only_a_verified_active_device_and_a_usable_id_are_taken(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let device = lab.device().await["id"].as_str().unwrap().to_owned();
    let w = World { lab, device };
    assert_eq!(w.ask(NEW).await, StatusCode::CONFLICT);
    assert_eq!(w.lab.send("pending", &key(1), "{}").await.0, StatusCode::OK);
    for id in ["", "short", "9starts-with-digit", "has space", "seventeen-letters", "ünlü-ad", "a/b/c/d"] {
        assert_eq!(w.ask(id).await, StatusCode::BAD_REQUEST, "{id}");
    }
    let path = format!("/devices/{}", w.device);
    w.lab.root.call(Method::PATCH, &path, json!({ "disabled": true })).await;
    assert_eq!(w.ask(NEW).await, StatusCode::CONFLICT);
}

#[sqlx::test]
async fn a_report_counts_only_for_the_own_change(pool: PgPool) {
    let w = world(&pool).await;
    w.lab.enroll(OTHER, &key(1)).await;
    assert_eq!(w.ask(NEW).await, StatusCode::CREATED);
    let number = w.number().await;
    assert_eq!(send_as(&w.lab, OTHER, "result", &report(&number, true)).await.0, StatusCode::CONFLICT);
    for body in ["{}", r#"{"id_change":{"number":1}}"#, r#"{"id_change":null}"#] {
        assert_eq!(w.lab.send("result", &key(1), body).await.0, StatusCode::BAD_REQUEST, "{body}");
    }
    let both = json!({ "strategy": { "revision": 1, "rejected": [] }, "id_change": { "number": number, "applied": true } });
    assert_eq!(w.lab.send("result", &key(1), &both.to_string()).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(w.lab.send("result", &key(2), &report(&number, true)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(w.rustdesk_ids().await, [DEVICE, OTHER]);
}

#[sqlx::test]
async fn only_a_global_administrator_changes_ids(pool: PgPool) {
    let w = world(&pool).await;
    // A group administrator with every right.
    let user = add_user(&w.lab.root, "ada").await;
    let team = w.lab.root.post("/user-groups", json!({ "name": "Team" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rights = json!({ "rights": ["view_members", "manage_members", "assign_devices"] });
    let given = w.lab.root.call(Method::PUT, &format!("/user-groups/{team}/rights/{user}"), rights).await;
    assert_eq!(given.status, StatusCode::NO_CONTENT, "{}", given.body);
    let member = w.lab.root.signed_in("ada", PASSWORD).await;
    let path = format!("/devices/{}/ids", w.device);
    assert_eq!(member.get(&path).await.status, StatusCode::FORBIDDEN);
    assert_eq!(member.post(&path, json!({ "id": NEW })).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        member.call(Method::DELETE, &format!("{path}/{DEVICE}"), Value::Null).await.status,
        StatusCode::FORBIDDEN
    );
    let missing = "/devices/00000000-0000-4000-8000-000000000000/ids";
    assert_eq!(w.lab.root.get(missing).await.status, StatusCode::NOT_FOUND);
    assert_eq!(w.lab.root.post(missing, json!({ "id": NEW })).await.status, StatusCode::NOT_FOUND);
}
