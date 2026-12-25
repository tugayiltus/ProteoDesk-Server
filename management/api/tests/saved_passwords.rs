//! Device passwords that the stock client saves in address books (ADR-0019).

mod common;
#[path = "common/keys.rs"]
mod keys;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, StatusCode};
use common::{Console, PASSWORD, Reply, add_user};
use http_body_util::BodyExt;
use proteodesk_management::vault::{Keyring, new_key};
use proteodesk_management::{keep_secrets, router};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const DEVICE: &str = "123456789";
const OTHER: &str = "987654321";
const FOR_DEVICE: &str = "synthetic device secret";
const FOR_BOOK: &str = "synthetic book secret";
const HASH: &str = "c3ludGhldGljIGhhc2g=";
const SETTINGS: &str = "/saved-passwords";

/// A session of the stock client.
struct Client {
    console: Console,
    token: String,
}

impl Client {
    async fn new(console: &Console, name: &str) -> Self {
        let mut client = Self {
            console: browser(console),
            token: String::new(),
        };
        let (status, reply) = client.call(Method::POST, "login", json!({ "username": name, "password": PASSWORD })).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        client.token = reply["access_token"].as_str().unwrap().to_owned();
        client
    }

    async fn call(&self, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/{path}"))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.token))
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.console.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn personal(&self) -> String {
        self.call(Method::POST, "ab/personal", json!({})).await.1["guid"].as_str().unwrap().to_owned()
    }

    async fn add(&self, book: &str, entry: Value) -> StatusCode {
        self.call(Method::POST, &format!("ab/peer/add/{book}"), entry).await.0
    }

    async fn update(&self, book: &str, entry: Value) -> StatusCode {
        self.call(Method::PUT, &format!("ab/peer/update/{book}"), entry).await.0
    }

    /// One field of an entry.
    async fn read(&self, book: &str, id: &str, field: &str) -> Value {
        let (status, reply) = self.call(Method::POST, &format!("ab/peers?current=1&pageSize=100&ab={book}"), json!({})).await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let entries = reply["data"].as_array().unwrap();
        entries.iter().find(|entry| entry["id"] == id).unwrap()[field].clone()
    }

    /// The password for all devices of the only shared book.
    async fn for_book(&self) -> Value {
        let reply = self.call(Method::POST, "ab/shared/profiles?current=1&pageSize=100", json!({})).await.1;
        assert_eq!(reply["data"].as_array().unwrap().len(), 1);
        reply["data"][0]["info"]["password"].clone()
    }
}

fn browser(console: &Console) -> Console {
    Console {
        app: console.app.clone(),
        cookie: None,
        csrf: None,
    }
}

async fn set(root: &Console, personal: bool, shared: bool) -> Reply {
    root.call(Method::PUT, SETTINGS, json!({ "personal": personal, "shared": shared })).await
}

async fn count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sealed_secrets").fetch_one(pool).await.unwrap()
}

/// A shared book of the administrator, which Ada may change and Bob may read. Both passwords can be saved.
struct Team {
    root: Console,
    book: String,
    ada: Client,
    bob: Client,
}

impl Team {
    async fn new(pool: &PgPool) -> Self {
        let root = keys::root(pool).await;
        assert_eq!(set(&root, true, true).await.status, StatusCode::NO_CONTENT);
        let book = root.post("/address-books", json!({ "name": "Support" })).await.body["id"]
            .as_str()
            .unwrap()
            .to_owned();
        for (name, rule) in [("ada", "write"), ("bob", "read")] {
            add_user(&root, name).await;
            let share = json!({ "username": name, "rule": rule });
            assert_eq!(
                root.call(Method::PUT, &format!("/address-books/{book}/shares"), share).await.status,
                StatusCode::NO_CONTENT
            );
        }
        let (ada, bob) = (Client::new(&root, "ada").await, Client::new(&root, "bob").await);
        Self { root, book, ada, bob }
    }

    async fn set_for_book(&self, password: &str) -> StatusCode {
        let path = format!("/address-books/{}/password", self.book);
        self.root.call(Method::PUT, &path, json!({ "password": password })).await.status
    }

    async fn saved(&self) -> Value {
        self.root
            .get(&format!("/address-books/{}/passwords?page=1&page_size=100", self.book))
            .await
            .body["items"]
            .clone()
    }

    /// The devices whose password someone without access knows, with these people.
    async fn known(&self) -> Vec<(Value, Value)> {
        let saved = self.saved().await;
        let known = saved.as_array().unwrap().iter().filter(|item| item["known_by"] != json!([]));
        let known: Vec<_> = known.map(|item| (item["device"].clone(), item["known_by"].clone())).collect();
        assert_eq!(self.view().await["known_passwords"], known.len());
        known
    }

    async fn view(&self) -> Value {
        self.root.get("/address-books?page=1&page_size=100").await.body["items"][0].clone()
    }

    async fn unshare(&self, name: &str) {
        let path = format!("/address-books/{}/shares", self.book);
        let shares = self.root.get(&format!("{path}?page=1&page_size=100")).await.body["items"].clone();
        let share = shares.as_array().unwrap().iter().find(|share| share["name"] == name).unwrap();
        let done = self
            .root
            .call(Method::DELETE, &format!("{path}/{}", share["id"].as_str().unwrap()), Value::Null)
            .await;
        assert_eq!(done.status, StatusCode::NO_CONTENT);
    }
}

#[sqlx::test]
async fn nothing_is_saved_until_an_administrator_allows_it(pool: PgPool) {
    let root = keys::root(&pool).await;
    let settings = root.get(SETTINGS).await;
    let off = json!({ "personal": false, "shared": false, "personal_saved": 0, "shared_saved": 0, "available": true });
    assert_eq!((settings.status, settings.body), (StatusCode::OK, off));
    let shared = root.post("/address-books", json!({ "name": "Support" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let client = Client::new(&root, "root").await;
    let personal = client.personal().await;
    assert_eq!(client.add(&personal, json!({ "id": DEVICE, "hash": HASH })).await, StatusCode::OK);
    assert_eq!(client.add(&shared, json!({ "id": DEVICE, "password": FOR_DEVICE })).await, StatusCode::OK);
    let for_book = format!("/address-books/{shared}/password");
    assert_eq!(
        root.call(Method::PUT, &for_book, json!({ "password": FOR_BOOK })).await.status,
        StatusCode::CONFLICT
    );
    assert_eq!(count(&pool).await, 0);

    // Each kind of book has its own switch.
    assert_eq!(set(&root, true, false).await.status, StatusCode::NO_CONTENT);
    assert_eq!(client.update(&personal, json!({ "id": DEVICE, "hash": HASH })).await, StatusCode::OK);
    assert_eq!(client.update(&shared, json!({ "id": DEVICE, "password": FOR_DEVICE })).await, StatusCode::OK);
    assert_eq!(client.read(&personal, DEVICE, "hash").await, HASH);
    assert_eq!(client.read(&shared, DEVICE, "password").await, Value::Null);
    assert_eq!(count(&pool).await, 1);

    add_user(&root, "ada").await;
    let ada = browser(&root).signed_in("ada", PASSWORD).await;
    assert_eq!(ada.get(SETTINGS).await.status, StatusCode::FORBIDDEN);
    assert_eq!(set(&ada, true, true).await.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn saving_needs_a_key(pool: PgPool) {
    let root = common::admin(&pool).await.signed_in("root", PASSWORD).await;
    assert_eq!(root.get(SETTINGS).await.body["available"], false);
    assert_eq!(set(&root, true, false).await.status, StatusCode::CONFLICT);
    assert_eq!(set(&root, false, true).await.status, StatusCode::CONFLICT);
    assert_eq!(set(&root, false, false).await.status, StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn a_personal_book_keeps_a_hash_and_a_shared_book_a_password(pool: PgPool) {
    let team = Team::new(&pool).await;
    let personal = team.ada.personal().await;
    let entry = json!({ "id": DEVICE, "password": FOR_DEVICE, "hash": HASH });
    assert_eq!(team.ada.add(&personal, entry.clone()).await, StatusCode::OK);
    assert_eq!(team.ada.add(&team.book, entry).await, StatusCode::OK);
    assert_eq!(team.ada.read(&personal, DEVICE, "hash").await, HASH);
    assert_eq!(team.ada.read(&personal, DEVICE, "password").await, Value::Null);
    assert_eq!(team.ada.read(&team.book, DEVICE, "password").await, FOR_DEVICE);
    assert_eq!(team.ada.read(&team.book, DEVICE, "hash").await, Value::Null);

    // A change of something else keeps it, and an empty one removes it.
    assert_eq!(team.ada.update(&personal, json!({ "id": DEVICE, "alias": "Desk" })).await, StatusCode::OK);
    assert_eq!(team.ada.read(&personal, DEVICE, "hash").await, HASH);
    assert_eq!(team.ada.update(&personal, json!({ "id": DEVICE, "hash": "" })).await, StatusCode::OK);
    assert_eq!(team.ada.read(&personal, DEVICE, "hash").await, Value::Null);
    let long = "x".repeat(1001);
    assert_eq!(
        team.ada.update(&team.book, json!({ "id": DEVICE, "password": long })).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(count(&pool).await, 1);
}

#[sqlx::test]
async fn readers_get_the_passwords_of_a_book_and_nobody_else(pool: PgPool) {
    let team = Team::new(&pool).await;
    assert_eq!(team.set_for_book(FOR_BOOK).await, StatusCode::NO_CONTENT);
    for (id, password) in [(DEVICE, FOR_DEVICE), (OTHER, "")] {
        assert_eq!(team.ada.add(&team.book, json!({ "id": id, "password": password })).await, StatusCode::OK);
    }
    // The client takes the one of the device first.
    assert_eq!(team.bob.for_book().await, FOR_BOOK);
    assert_eq!(team.bob.read(&team.book, DEVICE, "password").await, FOR_DEVICE);
    assert_eq!(team.bob.read(&team.book, OTHER, "password").await, Value::Null);
    // Bob may only read.
    assert_eq!(
        team.bob.update(&team.book, json!({ "id": DEVICE, "password": "other" })).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(team.bob.read(&team.book, DEVICE, "password").await, FOR_DEVICE);

    add_user(&team.root, "eve").await;
    let eve = Client::new(&team.root, "eve").await;
    let refused = eve
        .call(Method::POST, &format!("ab/peers?current=1&pageSize=100&ab={}", team.book), json!({}))
        .await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN);
    let profiles = eve.call(Method::POST, "ab/shared/profiles?current=1&pageSize=100", json!({})).await.1;
    assert_eq!(profiles["data"], json!([]));
    let eve = browser(&team.root).signed_in("eve", PASSWORD).await;
    for (method, path) in [(Method::GET, "passwords?page=1&page_size=100"), (Method::DELETE, "password")] {
        let refused = eve.call(method, &format!("/address-books/{}/{path}", team.book), Value::Null).await;
        assert!(
            [StatusCode::FORBIDDEN, StatusCode::NOT_FOUND].contains(&refused.status),
            "{path}: {}",
            refused.status
        );
    }
    assert_eq!(team.bob.for_book().await, FOR_BOOK);
}

#[sqlx::test]
async fn a_password_leaves_only_through_the_client(pool: PgPool) {
    let team = Team::new(&pool).await;
    let personal = team.ada.personal().await;
    assert_eq!(team.ada.add(&personal, json!({ "id": DEVICE, "hash": HASH })).await, StatusCode::OK);
    assert_eq!(team.ada.add(&team.book, json!({ "id": DEVICE, "password": FOR_DEVICE })).await, StatusCode::OK);
    assert_eq!(team.set_for_book(FOR_BOOK).await, StatusCode::NO_CONTENT);

    let book = &team.book;
    let paths = [
        SETTINGS.to_owned(),
        "/address-books?page=1&page_size=100".to_owned(),
        format!("/address-books/{book}/shares?page=1&page_size=100"),
        format!("/address-books/{book}/passwords?page=1&page_size=100"),
        "/audit?page=1&page_size=100".to_owned(),
    ];
    let mut texts = Vec::new();
    for path in paths {
        let reply = team.root.get(&path).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        texts.push(reply.body.to_string());
    }
    // Everything that the database holds, so also every CSV file and every backup.
    let tables: Vec<String> = sqlx::query_scalar("SELECT tablename::text FROM pg_tables WHERE schemaname = 'public'")
        .fetch_all(&pool)
        .await
        .unwrap();
    for table in tables {
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT to_jsonb(t)::text FROM {table} t")))
            .fetch_all(&pool)
            .await
            .unwrap();
        texts.extend(rows);
    }
    for secret in [HASH, FOR_DEVICE, FOR_BOOK] {
        assert!(texts.iter().all(|text| !text.contains(secret)), "{secret}");
    }

    let saved = team.saved().await;
    assert_eq!(saved.as_array().unwrap().len(), 2, "{saved}");
    let mut names: Vec<_> = saved[0].as_object().unwrap().keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(names, ["alias", "changed_at", "device", "known_by", "known_by_others"]);
    assert_eq!((&saved[0]["device"], &saved[1]["device"]), (&Value::Null, &json!(DEVICE)));
    assert_eq!(team.view().await["saved_passwords"], 2);
}

#[sqlx::test]
async fn every_change_is_recorded_without_the_value(pool: PgPool) {
    let team = Team::new(&pool).await;
    let personal = team.ada.personal().await;
    let entry = json!({ "id": DEVICE, "password": FOR_DEVICE });
    assert_eq!(team.ada.add(&team.book, entry.clone()).await, StatusCode::OK);
    // The same value again is no change.
    assert_eq!(team.ada.update(&team.book, entry).await, StatusCode::OK);
    assert_eq!(team.ada.update(&team.book, json!({ "id": DEVICE, "password": "" })).await, StatusCode::OK);
    assert_eq!(team.ada.update(&team.book, json!({ "id": DEVICE, "password": "" })).await, StatusCode::OK);
    assert_eq!(team.ada.update(&team.book, json!({ "id": DEVICE, "password": "new" })).await, StatusCode::OK);
    assert_eq!(team.ada.add(&team.book, json!({ "id": OTHER })).await, StatusCode::OK);
    let ids = json!([DEVICE, OTHER]);
    assert_eq!(team.ada.call(Method::DELETE, &format!("ab/peer/{}", team.book), ids).await.0, StatusCode::OK);
    assert_eq!(team.set_for_book(FOR_BOOK).await, StatusCode::NO_CONTENT);
    assert_eq!(team.set_for_book("").await, StatusCode::BAD_REQUEST);
    let path = format!("/address-books/{}/password", team.book);
    assert_eq!(team.root.call(Method::DELETE, &path, Value::Null).await.status, StatusCode::NO_CONTENT);
    assert_eq!(team.root.call(Method::DELETE, &path, Value::Null).await.status, StatusCode::NOT_FOUND);
    // What a person has in the personal book is not shown to administrators.
    assert_eq!(team.ada.add(&personal, json!({ "id": DEVICE, "hash": HASH })).await, StatusCode::OK);

    let events: Vec<(String, String, Value)> =
        sqlx::query_as("SELECT actor_name, target, changes FROM audit_events WHERE action = 'address_book.password' ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    let (saved, removed) = (json!("[redacted]"), Value::Null);
    let event = |actor: &str, target: &str, devices: Value, password: &Value| {
        (actor.to_owned(), target.to_owned(), json!({ "devices": devices, "password": password }))
    };
    let expected = [
        event("ada", "Support", json!([DEVICE]), &saved),
        event("ada", "Support", json!([DEVICE]), &removed),
        event("ada", "Support", json!([DEVICE]), &saved),
        event("ada", "Support", json!([DEVICE]), &removed),
        event("root", "Support", json!("all"), &saved),
        event("root", "Support", json!("all"), &removed),
        event("ada", "personal address book", Value::Null, &saved),
    ];
    assert_eq!(events, expected);
}

#[sqlx::test]
async fn a_password_ends_with_its_entry_or_book(pool: PgPool) {
    let team = Team::new(&pool).await;
    for id in [DEVICE, OTHER] {
        assert_eq!(team.ada.add(&team.book, json!({ "id": id, "password": FOR_DEVICE })).await, StatusCode::OK);
    }
    assert_eq!(team.set_for_book(FOR_BOOK).await, StatusCode::NO_CONTENT);
    assert_eq!(count(&pool).await, 3);
    let path = format!("ab/peer/{}", team.book);
    assert_eq!(team.ada.call(Method::DELETE, &path, json!([DEVICE])).await.0, StatusCode::OK);
    assert_eq!(count(&pool).await, 2);
    // A new entry for the same device starts without one.
    assert_eq!(team.ada.add(&team.book, json!({ "id": DEVICE })).await, StatusCode::OK);
    assert_eq!(team.ada.read(&team.book, DEVICE, "password").await, Value::Null);
    let removed = team.root.call(Method::DELETE, &format!("/address-books/{}", team.book), Value::Null).await;
    assert_eq!((removed.status, count(&pool).await), (StatusCode::NO_CONTENT, 0));
}

#[sqlx::test]
async fn switching_off_deletes_after_a_confirmation(pool: PgPool) {
    let team = Team::new(&pool).await;
    let personal = team.ada.personal().await;
    assert_eq!(team.ada.add(&personal, json!({ "id": DEVICE, "hash": HASH })).await, StatusCode::OK);
    assert_eq!(team.ada.add(&team.book, json!({ "id": DEVICE, "password": FOR_DEVICE })).await, StatusCode::OK);
    assert_eq!(team.set_for_book(FOR_BOOK).await, StatusCode::NO_CONTENT);
    let settings = team.root.get(SETTINGS).await.body;
    assert_eq!((&settings["personal_saved"], &settings["shared_saved"]), (&json!(1), &json!(2)));

    assert_eq!(set(&team.root, true, false).await.status, StatusCode::CONFLICT);
    assert_eq!((count(&pool).await, team.bob.for_book().await), (3, json!(FOR_BOOK)));
    let off = json!({ "personal": true, "shared": false, "delete_saved": true });
    assert_eq!(team.root.call(Method::PUT, SETTINGS, off).await.status, StatusCode::NO_CONTENT);
    assert_eq!(count(&pool).await, 1);
    assert_eq!(team.ada.read(&personal, DEVICE, "hash").await, HASH);
    assert_eq!(team.ada.read(&team.book, DEVICE, "password").await, Value::Null);
    let changes: Value = sqlx::query_scalar("SELECT changes FROM audit_events WHERE action = 'saved_passwords.settings' ORDER BY id DESC LIMIT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let expected = json!({ "before": { "personal": true, "shared": true }, "after": { "personal": true, "shared": false }, "deleted": 2 });
    assert_eq!(changes, expected);
}

#[sqlx::test]
async fn a_password_that_arrives_while_saving_is_switched_off_is_not_kept(pool: PgPool) {
    let team = Team::new(&pool).await;
    assert_eq!(team.ada.add(&team.book, json!({ "id": DEVICE })).await, StatusCode::OK);
    let mut change = pool.begin().await.unwrap();
    sqlx::query("UPDATE saved_password_settings SET shared = false")
        .execute(&mut *change)
        .await
        .unwrap();
    let update = team.ada.update(&team.book, json!({ "id": DEVICE, "password": FOR_DEVICE }));
    let commit = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        change.commit().await.unwrap();
    };
    let (status, ()) = tokio::join!(update, commit);
    assert_eq!((status, count(&pool).await), (StatusCode::OK, 0));
}

#[sqlx::test]
async fn passwords_that_a_former_reader_knows_are_listed_until_they_change(pool: PgPool) {
    let team = Team::new(&pool).await;
    for id in [DEVICE, OTHER] {
        assert_eq!(team.ada.add(&team.book, json!({ "id": id, "password": FOR_DEVICE })).await, StatusCode::OK);
    }
    // Bob has access, but never got a password.
    team.unshare("bob").await;
    assert_eq!(team.known().await, []);

    let share = json!({ "username": "bob", "rule": "read" });
    let path = format!("/address-books/{}/shares", team.book);
    team.root.call(Method::PUT, &path, share.clone()).await;
    team.bob.read(&team.book, DEVICE, "password").await;
    assert_eq!(team.known().await, []);
    team.unshare("bob").await;
    assert_eq!(team.known().await, [(json!(DEVICE), json!(["bob"])), (json!(OTHER), json!(["bob"]))]);
    // One that changed since then is not known to them.
    assert_eq!(team.ada.update(&team.book, json!({ "id": DEVICE, "password": "new" })).await, StatusCode::OK);
    assert_eq!(team.known().await, [(json!(OTHER), json!(["bob"]))]);
    team.root.call(Method::PUT, &path, share).await;
    assert_eq!(team.known().await, []);

    // The password of the book is handed out with the list of books. A disabled account has no access either.
    assert_eq!(team.set_for_book(FOR_BOOK).await, StatusCode::NO_CONTENT);
    assert_eq!(team.bob.for_book().await, FOR_BOOK);
    let users = team.root.get("/users?page=1&page_size=100").await.body["items"].clone();
    let bob = users.as_array().unwrap().iter().find(|user| user["username"] == "bob").unwrap()["id"].clone();
    let disable = json!({ "disabled": true });
    team.root.call(Method::PATCH, &format!("/users/{}", bob.as_str().unwrap()), disable).await;
    let known = team.known().await;
    assert!(known.contains(&(Value::Null, json!(["bob"]))), "{known:?}");
}

#[sqlx::test]
async fn who_sets_a_password_knows_that_one_only(pool: PgPool) {
    let team = Team::new(&pool).await;
    let root = Client::new(&team.root, "root").await;
    assert_eq!(root.add(&team.book, json!({ "id": OTHER, "password": FOR_DEVICE })).await, StatusCode::OK);
    assert_eq!(team.set_for_book(FOR_BOOK).await, StatusCode::NO_CONTENT);
    // Ada never reads the book.
    assert_eq!(team.ada.add(&team.book, json!({ "id": DEVICE, "password": FOR_DEVICE })).await, StatusCode::OK);
    team.unshare("ada").await;
    assert_eq!(team.known().await, [(json!(DEVICE), json!(["ada"]))]);

    // The administrator loses the access with the book.
    let path = format!("/address-books/{}", team.book);
    let given = team.root.call(Method::PATCH, &path, json!({ "owner": "bob" })).await;
    assert_eq!(given.status, StatusCode::OK);
    let all = [(Value::Null, json!(["root"])), (json!(DEVICE), json!(["ada"])), (json!(OTHER), json!(["root"]))];
    assert_eq!(team.known().await, all);
    // Who has no access when setting it has none to lose.
    assert_eq!(team.set_for_book("new").await, StatusCode::NO_CONTENT);
    assert_eq!(team.known().await, all[1..]);
}

#[sqlx::test]
async fn a_group_administrator_sees_only_the_names_of_the_group(pool: PgPool) {
    let team = Team::new(&pool).await;
    let group = team.root.post("/user-groups", json!({ "name": "Support" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let eve = add_user(&team.root, "eve").await;
    let users = team.root.get("/users?page=1&page_size=100").await.body["items"].clone();
    let bob = users.as_array().unwrap().iter().find(|user| user["username"] == "bob").unwrap()["id"].clone();
    for (path, body) in [
        (format!("/user-groups/{group}/members/{}", bob.as_str().unwrap()), Value::Null),
        (format!("/user-groups/{group}/rights/{eve}"), json!({ "rights": ["view_members"] })),
        (format!("/address-books/{}/shares", team.book), json!({ "username": "eve", "rule": "full" })),
    ] {
        assert!(team.root.call(Method::PUT, &path, body).await.status.is_success(), "{path}");
    }
    let eve = browser(&team.root).signed_in("eve", PASSWORD).await;

    // Both know the first one, only Ada the second one and nobody without access the one of the book.
    assert_eq!(team.ada.add(&team.book, json!({ "id": DEVICE, "password": FOR_DEVICE })).await, StatusCode::OK);
    assert_eq!(team.bob.read(&team.book, DEVICE, "password").await, FOR_DEVICE);
    assert_eq!(team.ada.add(&team.book, json!({ "id": OTHER, "password": FOR_DEVICE })).await, StatusCode::OK);
    assert_eq!(team.set_for_book(FOR_BOOK).await, StatusCode::NO_CONTENT);
    for name in ["ada", "bob"] {
        team.unshare(name).await;
    }
    let path = format!("/address-books/{}/passwords?page=1&page_size=100", team.book);
    for (viewer, first, second) in [
        (&team.root, (json!(["ada", "bob"]), 0), (json!(["ada"]), 0)),
        (&eve, (json!(["bob"]), 1), (json!([]), 1)),
    ] {
        let reply = viewer.get(&path).await;
        assert_eq!(reply.status, StatusCode::OK);
        let items = reply.body["items"].as_array().unwrap();
        let known: Vec<_> = items
            .iter()
            .map(|item| (item["device"].clone(), item["known_by"].clone(), item["known_by_others"].clone()))
            .collect();
        let expected = [
            (json!(DEVICE), first.0, json!(first.1)),
            (json!(OTHER), second.0, json!(second.1)),
            (Value::Null, json!([]), json!(0)),
        ];
        assert_eq!(known, expected);
    }
}

/// Eve, who administers a user group and has no access to the book.
async fn group_administrator(team: &Team) -> Console {
    let group = team.root.post("/user-groups", json!({ "name": "Support" })).await.body["id"].clone();
    let eve = add_user(&team.root, "eve").await;
    let path = format!("/user-groups/{}/rights/{eve}", group.as_str().unwrap());
    let given = team.root.call(Method::PUT, &path, json!({ "rights": ["view_members"] })).await;
    assert!(given.status.is_success());
    browser(&team.root).signed_in("eve", PASSWORD).await
}

#[sqlx::test]
async fn a_group_administrator_needs_full_control_to_see_where_a_book_has_passwords(pool: PgPool) {
    let team = Team::new(&pool).await;
    let eve = group_administrator(&team).await;
    assert_eq!(team.set_for_book(FOR_BOOK).await, StatusCode::NO_CONTENT);
    let path = format!("/address-books/{}/passwords?page=1&page_size=100", team.book);
    assert_eq!(eve.get(&path).await.status, StatusCode::NOT_FOUND);
    for (rule, status) in [("write", StatusCode::NOT_FOUND), ("full", StatusCode::OK)] {
        let share = json!({ "username": "eve", "rule": rule });
        let shared = team.root.call(Method::PUT, &format!("/address-books/{}/shares", team.book), share).await;
        assert_eq!(shared.status, StatusCode::NO_CONTENT);
        assert_eq!(eve.get(&path).await.status, status, "{rule}");
    }
    assert_eq!(eve.get(&path).await.body["total"], 1);
}

#[sqlx::test]
async fn a_group_administrator_does_not_switch_saving(pool: PgPool) {
    let team = Team::new(&pool).await;
    let eve = group_administrator(&team).await;
    assert_eq!(set(&eve, true, false).await.status, StatusCode::FORBIDDEN);
    let settings = team.root.get(SETTINGS).await.body;
    assert_eq!((&settings["personal"], &settings["shared"]), (&json!(true), &json!(true)));
}

#[sqlx::test]
async fn a_password_does_not_go_to_someone_who_loses_the_access_meanwhile(pool: PgPool) {
    let team = Team::new(&pool).await;
    assert_eq!(team.set_for_book(FOR_BOOK).await, StatusCode::NO_CONTENT);
    assert_eq!(team.bob.for_book().await, FOR_BOOK);
    // As the console does it: first the lock of the book, then the shares.
    let mut change = pool.begin().await.unwrap();
    for query in ["SELECT FROM address_books WHERE name IS NOT NULL FOR UPDATE", "DELETE FROM address_book_shares"] {
        sqlx::query(query).execute(&mut *change).await.unwrap();
    }
    let read = team.bob.call(Method::POST, "ab/shared/profiles?current=1&pageSize=100", json!({}));
    let commit = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        change.commit().await.unwrap();
    };
    let ((status, reply), ()) = tokio::join!(read, commit);
    assert_eq!((status, reply), (StatusCode::OK, json!({ "total": 0, "data": [] })));
}

#[sqlx::test]
async fn saved_passwords_survive_a_new_key(pool: PgPool) {
    let team = Team::new(&pool).await;
    // The key of the service is not known here, so the values are written again with known ones.
    let (first, second) = (new_key().unwrap(), new_key().unwrap());
    let with = |lines: String| {
        let keyring = Arc::new(Keyring::parse(&lines).unwrap());
        let app = keep_secrets(router(pool.clone()), keyring.clone());
        let app = app.layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 4000))));
        (Console { app, cookie: None, csrf: None }, keyring)
    };
    let before = Client::new(&with(first.clone()).0, "ada").await;
    assert_eq!(before.add(&team.book, json!({ "id": DEVICE, "password": FOR_DEVICE })).await, StatusCode::OK);
    let (_, both) = with(format!("{second}\n{first}"));
    assert_eq!(both.reseal(&pool).await.unwrap(), 1);
    let after = Client::new(&with(second).0, "bob").await;
    assert_eq!(after.read(&team.book, DEVICE, "password").await, FOR_DEVICE);

    // Without any key the book still opens, only without passwords.
    let without = Client::new(&common::Console::new(&pool), "bob").await;
    assert_eq!(without.read(&team.book, DEVICE, "password").await, Value::Null);
}
