//! API tokens, enrollment and assignment: scope, expiry, revocation and repeated calls.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{Console, PASSWORD, add_user, admin};
use http_body_util::BodyExt;
use proteodesk_management::{limit_books, router};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const DEPLOY: &str = "/devices/deploy";
const ASSIGN: &str = "/devices/cli";
const ALL: [&str; 3] = ["enroll", "assign", "address_books"];

async fn post(app: &axum::Router, path: &str, token: &str, body: Value) -> (StatusCode, String) {
    let request = Request::post(format!("/api{path}"))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

/// Creates a token and returns its ID and its secret.
async fn token(root: &Console, scopes: &[&str]) -> (String, String) {
    let reply = root.post("/tokens", json!({ "name": "Test", "scopes": scopes, "days": 30 })).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    (reply.body["id"].as_str().unwrap().to_owned(), reply.body["token"].as_str().unwrap().to_owned())
}

fn machine(name: &str) -> Value {
    json!({ "id": name, "uuid": format!("{name}-uuid"), "pk": format!("{}=", "A".repeat(43)) })
}

async fn enroll(root: &Console, secret: &str, machine: Value) -> String {
    let (status, body) = post(&root.app, DEPLOY, secret, machine).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str::<Value>(&body).unwrap()["result"].as_str().unwrap().to_owned()
}

async fn assign(root: &Console, secret: &str, body: Value) -> StatusCode {
    let (status, text) = post(&root.app, ASSIGN, secret, body).await;
    assert_eq!(status == StatusCode::OK, text.is_empty(), "the client prints any text: {text}");
    status
}

async fn device(root: &Console, id: &str) -> Value {
    let devices = root.get("/devices").await.body;
    devices["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["rustdesk_id"] == id)
        .cloned()
        .unwrap_or(Value::Null)
}

/// The audit events of one action, newest first.
async fn events(root: &Console, action: &str) -> Vec<Value> {
    let audit = root.get("/audit").await.body;
    audit["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["action"] == action)
        .cloned()
        .collect()
}

#[sqlx::test]
async fn a_token_is_shown_once_and_stored_as_a_hash(pool: PgPool) {
    let root = admin(&pool).await;
    let (id, secret) = token(&root, &["enroll"]).await;
    assert!(secret.len() >= 64);
    let list = root.get("/tokens").await.body;
    assert_eq!((&list["total"], &list["items"][0]["id"]), (&json!(1), &json!(id)));
    assert_eq!(
        (
            &list["items"][0]["scopes"],
            &list["items"][0]["created_by"],
            &list["items"][0]["state"],
            &list["items"][0]["last_used_at"]
        ),
        (&json!(["enroll"]), &json!("root"), &json!("active"), &Value::Null)
    );
    let audit = root.get("/audit").await.body;
    let stored: String = sqlx::query_scalar("SELECT row_to_json(t)::text FROM api_tokens t")
        .fetch_one(&pool)
        .await
        .unwrap();
    for text in [list.to_string(), audit.to_string(), stored] {
        assert!(!text.contains(&secret), "{text}");
    }
    assert_eq!(events(&root, "token.create").await[0]["changes"]["scopes"], json!(["enroll"]));

    assert_eq!(enroll(&root, &secret, machine("pc-1")).await, "OK");
    assert!(root.get("/tokens").await.body["items"][0]["last_used_at"].is_string());
}

#[sqlx::test]
async fn only_global_administrators_manage_tokens(pool: PgPool) {
    let root = admin(&pool).await;
    let (id, _) = token(&root, &["enroll"]).await;
    let ada = add_user(&root, "ada").await;
    let group = root.post("/user-groups", json!({ "name": "Support" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rights = json!({ "rights": ["view_members", "manage_members", "assign_devices"] });
    assert!(
        root.call(Method::PUT, &format!("/user-groups/{group}/rights/{ada}"), rights)
            .await
            .status
            .is_success()
    );
    let manager = root.signed_in("ada", PASSWORD).await;
    let body = json!({ "name": "Test", "scopes": ["enroll"], "days": 1 });
    for (method, path) in [
        (Method::GET, "/tokens".to_owned()),
        (Method::POST, "/tokens".to_owned()),
        (Method::DELETE, format!("/tokens/{id}")),
    ] {
        assert_eq!(manager.call(method, &path, body.clone()).await.status, StatusCode::FORBIDDEN);
    }
    assert_eq!(
        root.call(Method::DELETE, "/tokens/00000000-0000-0000-0000-000000000000", Value::Null)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test]
async fn a_token_needs_a_name_a_known_scope_and_an_end(pool: PgPool) {
    let root = admin(&pool).await;
    for body in [
        json!({ "name": "", "scopes": ["enroll"], "days": 1 }),
        json!({ "name": "Test", "scopes": [], "days": 1 }),
        json!({ "name": "Test", "scopes": ["everything"], "days": 1 }),
        json!({ "name": "Test", "scopes": ["enroll"] }),
        json!({ "name": "Test", "scopes": ["enroll"], "days": 0 }),
        json!({ "name": "Test", "scopes": ["enroll"], "days": 366 }),
    ] {
        assert_eq!(root.post("/tokens", body.clone()).await.status, StatusCode::BAD_REQUEST, "{body}");
    }
    let twice = root
        .post("/tokens", json!({ "name": "Test", "scopes": ["enroll", "enroll"], "days": 365 }))
        .await;
    assert_eq!((twice.status, &twice.body["scopes"]), (StatusCode::CREATED, &json!(["enroll"])));
}

#[sqlx::test]
async fn a_token_does_nothing_outside_its_scope(pool: PgPool) {
    let root = admin(&pool).await;
    root.post("/address-books", json!({ "name": "Servers" })).await;
    let (_, all) = token(&root, &ALL).await;
    enroll(&root, &all, machine("pc-1")).await;
    let owner = json!({ "id": "pc-1", "user_name": "root" });
    let entry = json!({ "id": "pc-1", "address_book_name": "Servers" });
    let both = json!({ "id": "pc-1", "user_name": "root", "address_book_name": "Servers" });
    for (scope, allowed) in [
        ("enroll", [true, false, false, false]),
        ("assign", [false, true, false, false]),
        ("address_books", [false, false, true, false]),
    ] {
        let (_, secret) = token(&root, &[scope]).await;
        let calls = [
            (DEPLOY, machine("pc-1")),
            (ASSIGN, owner.clone()),
            (ASSIGN, entry.clone()),
            (ASSIGN, both.clone()),
        ];
        for ((path, body), allowed) in calls.into_iter().zip(allowed) {
            let expected = if allowed { StatusCode::OK } else { StatusCode::FORBIDDEN };
            assert_eq!(post(&root.app, path, &secret, body.clone()).await.0, expected, "{scope}: {body}");
        }
    }
    assert_eq!(assign(&root, &all, both).await, StatusCode::OK);

    // An API token is no sign-in, and a sign-in is no API token.
    let request = |uri: &str, header: &str, value: &str| Request::get(uri).header(header, value).body(Body::empty()).unwrap();
    for request in [
        request("/api/peers?current=1&pageSize=10", "authorization", &format!("Bearer {all}")),
        request("/admin/v1/devices", "authorization", &format!("Bearer {all}")),
        request("/admin/v1/devices", "cookie", &format!("__Host-proteodesk_session={all}")),
    ] {
        assert_eq!(root.app.clone().oneshot(request).await.unwrap().status(), StatusCode::UNAUTHORIZED);
    }
    let session = root.cookie.as_ref().unwrap().split(['=', ';']).nth(1).unwrap();
    for secret in ["", "wrong", session] {
        assert_eq!(post(&root.app, DEPLOY, secret, machine("pc-2")).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(assign(&root, secret, owner.clone()).await, StatusCode::UNAUTHORIZED);
    }
}

#[sqlx::test]
async fn a_token_ends_by_time_by_revocation_and_with_its_account(pool: PgPool) {
    let root = admin(&pool).await;
    let (expired, first) = token(&root, &ALL).await;
    sqlx::query("UPDATE api_tokens SET expires_at = now() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    let (revoked, second) = token(&root, &ALL).await;
    for name in ["pc-1", "pc-2"] {
        assert_eq!(enroll(&root, &second, machine(name)).await, "OK", "two machines share one token");
    }
    for _ in 0..2 {
        assert_eq!(
            root.call(Method::DELETE, &format!("/tokens/{revoked}"), Value::Null).await.status,
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(events(&root, "token.revoke").await.len(), 1);
    for secret in [&first, &second] {
        assert_eq!(post(&root.app, DEPLOY, secret, machine("pc-3")).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(
            assign(&root, secret, json!({ "id": "pc-1", "user_name": "root" })).await,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(device(&root, "pc-3").await, Value::Null);
    let list = root.get("/tokens").await.body;
    let states: Vec<_> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|token| (token["id"].as_str().unwrap(), token["state"].as_str().unwrap()))
        .collect();
    assert_eq!(states, [(revoked.as_str(), "revoked"), (expired.as_str(), "expired")]);

    // A second administrator creates a token and then loses the account or the role.
    let boss = add_user(&root, "boss").await;
    sqlx::query("UPDATE users SET is_admin = true WHERE username = 'boss'")
        .execute(&pool)
        .await
        .unwrap();
    let (_, third) = token(&root.signed_in("boss", PASSWORD).await, &ALL).await;
    assert_eq!(enroll(&root, &third, machine("pc-4")).await, "OK");
    assert_eq!(device(&root, "pc-4").await["owner"], "boss");
    sqlx::query("UPDATE users SET is_admin = false WHERE username = 'boss'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(post(&root.app, DEPLOY, &third, machine("pc-5")).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(root.get("/tokens").await.body["items"][0]["state"], "suspended");
    sqlx::query("UPDATE users SET is_admin = true WHERE username = 'boss'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(enroll(&root, &third, machine("pc-4")).await, "OK");
    let disable = root.call(Method::PATCH, &format!("/users/{boss}"), json!({ "disabled": true })).await;
    assert!(disable.status.is_success());
    assert_eq!(post(&root.app, DEPLOY, &third, machine("pc-5")).await.0, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn enrollment_keeps_the_machine_of_an_id_and_its_owner(pool: PgPool) {
    let root = admin(&pool).await;
    add_user(&root, "ada").await;
    let (_, secret) = token(&root, &ALL).await;
    assert_eq!(enroll(&root, &secret, machine("pc-1")).await, "OK");
    let new = device(&root, "pc-1").await;
    assert_eq!(
        (&new["owner"], &new["enrolled"], &new["verified"]),
        (&json!("root"), &json!(true), &json!(false))
    );
    assert_eq!(assign(&root, &secret, json!({ "id": "pc-1", "user_name": "ada" })).await, StatusCode::OK);

    assert_eq!(enroll(&root, &secret, machine("pc-1")).await, "OK");
    assert_eq!(events(&root, "device.enroll").await.len(), 1, "a repeated enrollment changes nothing");
    let mut other = machine("pc-1");
    other["uuid"] = json!("other-uuid");
    assert_eq!(enroll(&root, &secret, other).await, "ID_TAKEN");
    let mut reinstalled = machine("pc-1");
    reinstalled["pk"] = json!(format!("{}=", "B".repeat(43)));
    assert_eq!(enroll(&root, &secret, reinstalled).await, "OK");
    let events = events(&root, "device.enroll").await;
    assert_eq!(
        (&events[0]["changes"]["token"], events.len()),
        (&json!("Test"), 2),
        "the key history is in the audit log"
    );
    assert_eq!(device(&root, "pc-1").await["owner"], "ada");

    for (field, value) in [
        ("id", ""),
        ("id", "a b"),
        ("uuid", ""),
        ("pk", ""),
        ("pk", "short"),
        ("pk", &"\u{e9}".repeat(22)),
    ] {
        let mut wrong = machine("pc-9");
        wrong[field] = json!(value);
        assert_eq!(enroll(&root, &secret, wrong).await, "INVALID_INPUT", "{field}: {value}");
    }
    assert_eq!(post(&root.app, DEPLOY, &secret, json!([])).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(root.get("/devices").await.body["total"], 1);
}

#[sqlx::test]
async fn a_device_that_signed_in_first_can_be_enrolled(pool: PgPool) {
    let root = admin(&pool).await;
    add_user(&root, "ada").await;
    let login = json!({ "username": "ada", "password": PASSWORD, "id": "pc-1", "uuid": "pc-1-uuid" });
    assert_eq!(post(&root.app, "/login", "", login).await.0, StatusCode::OK);
    assert_eq!(device(&root, "pc-1").await["enrolled"], false);
    let (_, secret) = token(&root, &["enroll"]).await;
    assert_eq!(enroll(&root, &secret, machine("pc-1")).await, "OK");
    let after = device(&root, "pc-1").await;
    assert_eq!((&after["owner"], &after["enrolled"]), (&json!("ada"), &json!(true)));
}

#[sqlx::test]
async fn a_repeated_assignment_changes_nothing(pool: PgPool) {
    let root = admin(&pool).await;
    add_user(&root, "ada").await;
    root.post("/device-groups", json!({ "name": "Lab PCs" })).await;
    let book = root.post("/address-books", json!({ "name": "Servers" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (id, secret) = token(&root, &ALL).await;
    enroll(&root, &secret, machine("pc-1")).await;
    let everything = json!({
        "id": "pc-1", "uuid": "pc-1-uuid", "user_name": "ada", "device_group_name": "Lab PCs", "address_book_name": "Servers",
        "address_book_tag": "office", "address_book_alias": "Front desk", "address_book_note": "Ground floor",
    });
    for _ in 0..3 {
        assert_eq!(assign(&root, &secret, everything.clone()).await, StatusCode::OK);
        let device = device(&root, "pc-1").await;
        assert_eq!((&device["owner"], &device["device_group"]["name"]), (&json!("ada"), &json!("Lab PCs")));
        let entries: Vec<(String, String, String, Vec<String>)> =
            sqlx::query_as("SELECT rustdesk_id, alias, note, tags FROM address_book_peers WHERE book_id::text = $1")
                .bind(&book)
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            entries,
            [("pc-1".to_owned(), "Front desk".to_owned(), "Ground floor".to_owned(), vec!["office".to_owned()])]
        );
    }
    let changes = events(&root, "device.update").await;
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0]["changes"],
        json!({
            "token": "Test", "token_id": id, "owner": { "from": "root", "to": "ada" }, "device_group": { "from": null, "to": "Lab PCs" },
        })
    );

    // Later calls keep what they do not name and what people changed in the client.
    sqlx::query("UPDATE address_book_tags SET color = 7").execute(&pool).await.unwrap();
    let more = json!({ "id": "pc-1", "address_book_name": "servers", "address_book_tag": "floor 1" });
    assert_eq!(assign(&root, &secret, more).await, StatusCode::OK);
    assert_eq!(assign(&root, &secret, everything).await, StatusCode::OK);
    let entry: (String, Vec<String>) = sqlx::query_as("SELECT alias, tags FROM address_book_peers").fetch_one(&pool).await.unwrap();
    assert_eq!(entry, ("Front desk".to_owned(), vec!["floor 1".to_owned(), "office".to_owned()]));
    let color: i64 = sqlx::query_scalar("SELECT color FROM address_book_tags WHERE name = 'office'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(color, 7);
}

#[sqlx::test]
async fn an_assignment_is_applied_completely_or_not_at_all(pool: PgPool) {
    let root = admin(&pool).await;
    add_user(&root, "ada").await;
    root.post("/address-books", json!({ "name": "Servers" })).await;
    let (_, secret) = token(&root, &ALL).await;
    enroll(&root, &secret, machine("pc-1")).await;
    for (extra, expected) in [
        (json!({ "device_group_name": "None" }), StatusCode::NOT_FOUND),
        (json!({ "address_book_name": "None" }), StatusCode::NOT_FOUND),
        (json!({ "user_name": "nobody" }), StatusCode::NOT_FOUND),
        (json!({ "user_name": "\u{0}" }), StatusCode::NOT_FOUND),
        (json!({ "id": "pc-2" }), StatusCode::NOT_FOUND),
        (json!({ "id": "a b" }), StatusCode::BAD_REQUEST),
        (json!({ "uuid": "other-uuid" }), StatusCode::CONFLICT),
        (json!({ "address_book_tag": "office" }), StatusCode::BAD_REQUEST),
        (
            json!({ "address_book_name": "Servers", "address_book_alias": "\u{0}" }),
            StatusCode::BAD_REQUEST,
        ),
        (json!({ "address_book_name": "Servers", "address_book_tag": "" }), StatusCode::BAD_REQUEST),
        (
            json!({ "address_book_name": "Servers", "address_book_password": "synthetic" }),
            StatusCode::BAD_REQUEST,
        ),
        (json!({ "strategy_name": "Strict" }), StatusCode::BAD_REQUEST),
        (json!({ "note": "Text" }), StatusCode::BAD_REQUEST),
        (json!({ "device_username": "Text" }), StatusCode::BAD_REQUEST),
        (json!({ "device_name": "Text" }), StatusCode::BAD_REQUEST),
    ] {
        let mut body = json!({ "id": "pc-1", "user_name": "ada" });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        assert_eq!(assign(&root, &secret, body.clone()).await, expected, "{body}");
        assert_eq!(device(&root, "pc-1").await["owner"], "root", "{body}");
    }
    assert_eq!(assign(&root, &secret, json!({ "id": "pc-1" })).await, StatusCode::BAD_REQUEST);
    let entries: i64 = sqlx::query_scalar("SELECT count(*) FROM address_book_peers").fetch_one(&pool).await.unwrap();
    assert_eq!(entries, 0);
}

#[sqlx::test]
async fn an_assignment_respects_the_size_and_privacy_of_address_books(pool: PgPool) {
    let mut root = admin(&pool).await;
    root.app = limit_books(router(pool.clone()), 1);
    add_user(&root, "ada").await;
    root.post("/address-books", json!({ "name": "Servers" })).await;
    let (_, secret) = token(&root, &["address_books"]).await;
    let entry = |id: &str, book: &str| json!({ "id": id, "address_book_name": book });
    assert_eq!(assign(&root, &secret, entry("pc-1", "Servers")).await, StatusCode::OK);
    assert_eq!(
        assign(&root, &secret, entry("pc-1", "Servers")).await,
        StatusCode::OK,
        "it is already in the book"
    );
    assert_eq!(assign(&root, &secret, entry("pc-2", "Servers")).await, StatusCode::CONFLICT);
    assert_eq!(assign(&root, &secret, entry("a b", "Servers")).await, StatusCode::BAD_REQUEST);
    for personal in ["My address book", ""] {
        assert_eq!(assign(&root, &secret, entry("pc-1", personal)).await, StatusCode::NOT_FOUND);
    }
}

#[sqlx::test]
async fn simultaneous_calls_leave_one_device_and_one_entry(pool: PgPool) {
    let root = admin(&pool).await;
    root.post("/address-books", json!({ "name": "Servers" })).await;
    let (_, secret) = token(&root, &ALL).await;
    let calls: Vec<_> = (0..8)
        .map(|_| {
            let (app, secret) = (root.app.clone(), secret.clone());
            tokio::spawn(async move {
                let enrolled = post(&app, DEPLOY, &secret, machine("pc-1")).await;
                let body = json!({ "id": "pc-1", "user_name": "root", "address_book_name": "Servers", "address_book_tag": "office" });
                (enrolled.0, post(&app, ASSIGN, &secret, body).await.0)
            })
        })
        .collect();
    for call in calls {
        assert_eq!(call.await.unwrap(), (StatusCode::OK, StatusCode::OK));
    }
    assert_eq!(events(&root, "device.enroll").await.len(), 1);
    let entries: i64 = sqlx::query_scalar("SELECT count(*) FROM address_book_peers").fetch_one(&pool).await.unwrap();
    assert_eq!(entries, 1);
}
