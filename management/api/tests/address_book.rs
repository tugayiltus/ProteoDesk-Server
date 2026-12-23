//! Personal address books of the stock client.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::{PASSWORD, add_user, admin};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const ID: &str = "100000001";

/// One signed-in client with its personal address book.
struct Book {
    app: Router,
    token: String,
    guid: String,
}

impl Book {
    async fn call(&self, method: Method, path: &str, body: Value) -> (StatusCode, String) {
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        send(&self.app, method, path, &self.token, body).await
    }

    /// A change to this book. A write succeeds only with an empty body, or the client shows an error.
    async fn write(&self, method: Method, action: &str, body: Value) -> StatusCode {
        let (status, text) = self.call(method, &format!("/api/ab/{action}/{}", self.guid), body).await;
        assert_eq!(status == StatusCode::OK, text.is_empty(), "{status} {text}");
        status
    }

    async fn add(&self, body: Value) -> StatusCode {
        self.write(Method::POST, "peer/add", body).await
    }

    async fn update(&self, body: Value) -> StatusCode {
        self.write(Method::PUT, "peer/update", body).await
    }

    async fn page(&self, current: u32, size: u32) -> Value {
        let path = format!("/api/ab/peers?current={current}&pageSize={size}&ab={}", self.guid);
        let (status, text) = self.call(Method::POST, &path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        serde_json::from_str(&text).unwrap()
    }

    async fn only_entry(&self) -> Value {
        let page = self.page(1, 100).await;
        assert_eq!(page["total"], 1, "{page}");
        page["data"][0].clone()
    }

    async fn tags(&self) -> Value {
        let (status, text) = self.call(Method::POST, &format!("/api/ab/tags/{}", self.guid), Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        serde_json::from_str(&text).unwrap()
    }
}

async fn send(app: &Router, method: Method, path: &str, token: &str, body: Body) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(body)
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn open(app: &Router, name: &str) -> Book {
    let login = json!({ "username": name, "password": PASSWORD }).to_string();
    let (_, text) = send(app, Method::POST, "/api/login", "", login.into()).await;
    let token = serde_json::from_str::<Value>(&text).unwrap()["access_token"].as_str().unwrap().to_owned();
    let (status, text) = send(app, Method::POST, "/api/ab/personal", &token, Body::empty()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let guid = serde_json::from_str::<Value>(&text).unwrap()["guid"].as_str().unwrap().to_owned();
    Book { app: app.clone(), token, guid }
}

async fn two_books(pool: &PgPool) -> (Book, Book) {
    let console = admin(pool).await;
    add_user(&console, "alice").await;
    add_user(&console, "bob").await;
    (open(&console.app, "alice").await, open(&console.app, "bob").await)
}

#[sqlx::test]
async fn each_account_has_one_book_that_stays_the_same(pool: PgPool) {
    let (alice, bob) = two_books(&pool).await;
    assert_ne!(alice.guid, bob.guid);
    let again = tokio::join!(open(&alice.app, "alice"), open(&alice.app, "alice"));
    assert_eq!((&again.0.guid, &again.1.guid), (&alice.guid, &alice.guid));
}

#[sqlx::test]
async fn two_accounts_keep_different_aliases_for_one_device(pool: PgPool) {
    let (alice, bob) = two_books(&pool).await;
    assert_eq!(alice.add(json!({ "id": ID, "alias": "Reception", "tags": [] })).await, StatusCode::OK);
    assert_eq!(bob.add(json!({ "id": ID, "alias": "Front desk", "tags": [] })).await, StatusCode::OK);
    assert_eq!(bob.update(json!({ "id": ID, "alias": "Lobby" })).await, StatusCode::OK);
    assert_eq!(alice.only_entry().await["alias"], "Reception");
    assert_eq!(bob.only_entry().await["alias"], "Lobby");

    assert_eq!(bob.write(Method::DELETE, "peer", json!([ID])).await, StatusCode::OK);
    assert_eq!(bob.page(1, 100).await, json!({ "total": 0, "data": [] }));
    assert_eq!(alice.only_entry().await["alias"], "Reception");
}

#[sqlx::test]
async fn another_users_book_looks_like_an_unknown_one(pool: PgPool) {
    let (alice, bob) = two_books(&pool).await;
    alice.add(json!({ "id": ID, "alias": "Reception" })).await;
    alice.write(Method::POST, "tag/add", json!({ "name": "office", "color": 1 })).await;
    for guid in [alice.guid.as_str(), "00000000-0000-4000-8000-000000000000", "not-a-book"] {
        let requests = [
            (Method::POST, format!("/api/ab/peers?current=1&pageSize=100&ab={guid}"), Value::Null),
            (Method::POST, format!("/api/ab/tags/{guid}"), Value::Null),
            (Method::POST, format!("/api/ab/peer/add/{guid}"), json!({ "id": "100000002" })),
            (Method::PUT, format!("/api/ab/peer/update/{guid}"), json!({ "id": ID, "alias": "x" })),
            (Method::DELETE, format!("/api/ab/peer/{guid}"), json!([ID])),
            (Method::POST, format!("/api/ab/tag/add/{guid}"), json!({ "name": "x", "color": 1 })),
            (Method::PUT, format!("/api/ab/tag/rename/{guid}"), json!({ "old": "office", "new": "x" })),
            (Method::PUT, format!("/api/ab/tag/update/{guid}"), json!({ "name": "office", "color": 2 })),
            (Method::DELETE, format!("/api/ab/tag/{guid}"), json!(["office"])),
        ];
        for (method, path, body) in requests {
            let (status, text) = bob.call(method, &path, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path} {text}");
        }
    }
    assert_eq!(alice.only_entry().await["alias"], "Reception");
    assert_eq!(alice.tags().await, json!([{ "name": "office", "color": 1 }]));
}

#[sqlx::test]
async fn an_update_changes_only_the_sent_fields(pool: PgPool) {
    let (alice, _) = two_books(&pool).await;
    alice.write(Method::POST, "tag/add", json!({ "name": "office", "color": 1 })).await;
    let entry = json!({ "id": ID, "alias": "Reception", "tags": ["office"], "note": "Floor 1\nDoor 2",
                        "username": "u", "hostname": "h", "platform": "Linux" });
    assert_eq!(alice.add(entry.clone()).await, StatusCode::OK);
    assert_eq!(alice.only_entry().await, entry);
    assert_eq!(alice.update(json!({ "id": ID, "note": "" })).await, StatusCode::OK);
    let mut expected = entry;
    expected["note"] = "".into();
    assert_eq!(alice.only_entry().await, expected);
}

#[sqlx::test]
async fn a_second_add_never_overwrites_an_entry(pool: PgPool) {
    let (alice, _) = two_books(&pool).await;
    alice.add(json!({ "id": ID, "alias": "Reception" })).await;
    assert_eq!(alice.add(json!({ "id": ID, "alias": "Other" })).await, StatusCode::CONFLICT);
    assert_eq!(alice.only_entry().await["alias"], "Reception");
    assert_eq!(alice.update(json!({ "id": "100000002", "alias": "x" })).await, StatusCode::NOT_FOUND);
}

/// The hash of a device password opens the device, so it stays out of the database until
/// secrets have their own protected storage.
#[sqlx::test]
async fn device_passwords_are_never_stored(pool: PgPool) {
    let (alice, _) = two_books(&pool).await;
    assert_eq!(
        alice.add(json!({ "id": ID, "hash": "synthetic-hash", "password": "synthetic-pass" })).await,
        StatusCode::OK
    );
    assert_eq!(alice.update(json!({ "id": ID, "hash": "synthetic-hash" })).await, StatusCode::OK);
    let entry = alice.only_entry().await.to_string();
    assert!(!entry.contains("synthetic"), "{entry}");
    let row: String = sqlx::query_scalar("SELECT p::text FROM address_book_peers p").fetch_one(&pool).await.unwrap();
    assert!(!row.contains("synthetic"), "{row}");
}

#[sqlx::test]
async fn tags_follow_rename_and_delete(pool: PgPool) {
    let (alice, bob) = two_books(&pool).await;
    for book in [&alice, &bob] {
        for (name, color) in [("office", 4_294_967_295_u32), ("home", 7)] {
            assert_eq!(
                book.write(Method::POST, "tag/add", json!({ "name": name, "color": color })).await,
                StatusCode::OK
            );
        }
        // Tags that the book does not have are dropped, as the client does itself.
        book.add(json!({ "id": ID, "tags": ["office", "home", "unknown"] })).await;
    }
    let sorted = |entry: Value| {
        let mut tags: Vec<String> = serde_json::from_value(entry["tags"].clone()).unwrap();
        tags.sort();
        tags
    };
    assert_eq!(sorted(alice.only_entry().await), ["home", "office"]);

    assert_eq!(
        alice.write(Method::PUT, "tag/rename", json!({ "old": "office", "new": "work" })).await,
        StatusCode::OK
    );
    assert_eq!(sorted(alice.only_entry().await), ["home", "work"]);
    assert_eq!(
        alice.write(Method::PUT, "tag/rename", json!({ "old": "work", "new": "home" })).await,
        StatusCode::CONFLICT
    );
    assert_eq!(
        alice.write(Method::PUT, "tag/rename", json!({ "old": "gone", "new": "x" })).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        alice.write(Method::PUT, "tag/update", json!({ "name": "work", "color": 9 })).await,
        StatusCode::OK
    );
    assert_eq!(alice.write(Method::DELETE, "tag", json!(["home"])).await, StatusCode::OK);
    assert_eq!(alice.tags().await, json!([{ "name": "work", "color": 9 }]));
    assert_eq!(sorted(alice.only_entry().await), ["work"]);

    assert_eq!(sorted(bob.only_entry().await), ["home", "office"]);
    assert_eq!(
        bob.tags().await,
        json!([{ "name": "home", "color": 7 }, { "name": "office", "color": 4_294_967_295_u32 }])
    );
}

#[sqlx::test]
async fn unusable_values_are_refused(pool: PgPool) {
    let (alice, _) = two_books(&pool).await;
    let long = "x".repeat(2000);
    for body in [
        json!({ "alias": "no id" }),
        json!({ "id": "" }),
        json!({ "id": "1\u{0}2" }),
        json!({ "id": ID, "alias": "a\u{0}b" }),
        json!({ "id": ID, "note": long }),
        json!({ "id": 100_000_001 }),
        json!([]),
    ] {
        assert_eq!(alice.add(body.clone()).await, StatusCode::BAD_REQUEST, "{body}");
    }
    for body in [
        json!({ "name": "", "color": 1 }),
        json!({ "name": "a\u{0}", "color": 1 }),
        json!({ "name": "x" }),
    ] {
        assert_eq!(alice.write(Method::POST, "tag/add", body.clone()).await, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(alice.page(1, 100).await["total"], 0);
    // Direct addresses are valid entries too.
    assert_eq!(alice.add(json!({ "id": "192.0.2.7:21118" })).await, StatusCode::OK);
}

#[sqlx::test]
async fn all_101_entries_are_listed_in_pages(pool: PgPool) {
    let (alice, bob) = two_books(&pool).await;
    sqlx::query("INSERT INTO address_book_peers (book_id, rustdesk_id) SELECT $1::uuid, n::text FROM generate_series(1, 101) n")
        .bind(&alice.guid)
        .execute(&pool)
        .await
        .unwrap();
    let (first, second) = (alice.page(1, 100).await, alice.page(2, 100).await);
    assert_eq!((&first["total"], &second["total"]), (&json!(101), &json!(101)));
    let mut ids: Vec<&str> = [&first, &second]
        .iter()
        .flat_map(|page| page["data"].as_array().unwrap())
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 101);
    assert_eq!(bob.page(1, 100).await["total"], 0);
}

#[sqlx::test]
async fn every_route_needs_a_client_session(pool: PgPool) {
    let (alice, _) = two_books(&pool).await;
    let guid = &alice.guid;
    for (method, path) in [
        (Method::POST, "settings".to_owned()),
        (Method::POST, "personal".to_owned()),
        (Method::POST, "shared/profiles?current=1&pageSize=100".to_owned()),
        (Method::POST, format!("peers?current=1&pageSize=100&ab={guid}")),
        (Method::POST, format!("tags/{guid}")),
        (Method::POST, format!("peer/add/{guid}")),
        (Method::PUT, format!("peer/update/{guid}")),
        (Method::DELETE, format!("peer/{guid}")),
        (Method::POST, format!("tag/add/{guid}")),
        (Method::PUT, format!("tag/rename/{guid}")),
        (Method::PUT, format!("tag/update/{guid}")),
        (Method::DELETE, format!("tag/{guid}")),
    ] {
        let (status, _) = send(&alice.app, method, &format!("/api/ab/{path}"), "wrong", Body::from("{}")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    let (status, text) = alice.call(Method::POST, "/api/ab/shared/profiles?current=1&pageSize=100", Value::Null).await;
    assert_eq!((status, text.as_str()), (StatusCode::OK, r#"{"data":[],"total":0}"#));
}

#[sqlx::test]
async fn private_entries_stay_out_of_the_audit_log(pool: PgPool) {
    let console = admin(&pool).await;
    add_user(&console, "alice").await;
    let alice = open(&console.app, "alice").await;
    alice.add(json!({ "id": ID, "alias": "synthetic-alias" })).await;
    let audit = console.get("/audit").await.body.to_string();
    assert!(audit.contains("alice") && !audit.contains("synthetic-alias"), "{audit}");
}
