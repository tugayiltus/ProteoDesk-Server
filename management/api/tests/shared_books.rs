//! Shared address books: sharing with accounts, user groups and everyone, limits and simultaneous changes.

mod common;
#[path = "common/overlap.rs"]
mod overlap;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{Console, PASSWORD, add_user, admin};
use http_body_util::BodyExt;
use proteodesk_management::limit_books;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

/// A native client session.
struct Client {
    app: Router,
    token: String,
}

impl Client {
    async fn new(app: &Router, name: &str) -> Self {
        let mut client = Self {
            app: app.clone(),
            token: String::new(),
        };
        let login = json!({ "username": name, "password": PASSWORD });
        client.token = client.ok(Method::POST, "login", login).await["access_token"].as_str().unwrap().to_owned();
        client
    }

    async fn call(&self, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/{path}"))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.token))
            .body(if body.is_null() { Body::empty() } else { Body::from(body.to_string()) })
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: Method, path: &str, body: Value) -> Value {
        let (status, reply) = self.call(method, path, body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {reply}");
        reply
    }

    /// The shared books as `(name, owner, rule)`.
    async fn books(&self) -> Vec<(String, String, u64)> {
        let reply = self.ok(Method::POST, "ab/shared/profiles?current=1&pageSize=100", Value::Null).await;
        let books = reply["data"].as_array().unwrap();
        assert_eq!(reply["total"], books.len());
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        books
            .iter()
            .map(|book| (text(&book["name"]), text(&book["owner"]), book["rule"].as_u64().unwrap()))
            .collect()
    }

    async fn add(&self, book: &str, id: &str) -> StatusCode {
        self.call(Method::POST, &format!("ab/peer/add/{book}"), json!({ "id": id })).await.0
    }

    async fn entries(&self, book: &str) -> Value {
        self.ok(Method::POST, &format!("ab/peers?current=1&pageSize=100&ab={book}"), Value::Null).await
    }

    async fn personal(&self) -> String {
        self.ok(Method::POST, "ab/personal", Value::Null).await["guid"].as_str().unwrap().to_owned()
    }
}

/// `ada` and `ben` are in the user group Support, `cem` is in none. `root` owns the book Servers.
struct World {
    root: Console,
    support: String,
    book: String,
}

async fn world(pool: &PgPool) -> World {
    let root = admin(pool).await;
    let support = created(&root, "/user-groups", json!({ "name": "Support" })).await;
    for name in ["ada", "ben", "cem"] {
        let id = add_user(&root, name).await;
        if name != "cem" {
            let reply = root.call(Method::PUT, &format!("/user-groups/{support}/members/{id}"), Value::Null).await;
            assert!(reply.status.is_success());
        }
    }
    let book = created(&root, "/address-books", json!({ "name": "Servers" })).await;
    World { root, support, book }
}

async fn created(console: &Console, path: &str, body: Value) -> String {
    let reply = console.post(path, body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    reply.body["id"].as_str().unwrap().to_owned()
}

impl World {
    async fn client(&self, name: &str) -> Client {
        Client::new(&self.root.app, name).await
    }

    async fn console(&self, name: &str) -> Console {
        self.root.signed_in(name, PASSWORD).await
    }

    async fn share_as(&self, console: &Console, target: Value, rule: &str) -> StatusCode {
        let mut body = target;
        body["rule"] = rule.into();
        console.call(Method::PUT, &format!("/address-books/{}/shares", self.book), body).await.status
    }

    async fn share(&self, target: Value, rule: &str) {
        assert_eq!(self.share_as(&self.root, target, rule).await, StatusCode::NO_CONTENT);
    }

    async fn unshare(&self, name: &str) {
        let path = format!("/address-books/{}/shares", self.book);
        let shares = self.root.get(&path).await.body;
        let share = shares["items"].as_array().unwrap().iter().find(|share| share["name"] == name).unwrap();
        let reply = self
            .root
            .call(Method::DELETE, &format!("{path}/{}", share["id"].as_str().unwrap()), Value::Null)
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }

    fn servers(rule: u64) -> Vec<(String, String, u64)> {
        vec![("Servers".into(), "root".into(), rule)]
    }
}

#[sqlx::test]
async fn a_book_is_shared_with_accounts_groups_and_everyone(pool: PgPool) {
    let w = world(&pool).await;
    let (ada, ben, cem) = (w.client("ada").await, w.client("ben").await, w.client("cem").await);
    for client in [&ada, &ben, &cem] {
        assert_eq!(client.books().await, []);
        assert_eq!(
            client
                .call(Method::POST, &format!("ab/peers?current=1&pageSize=100&ab={}", w.book), Value::Null)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
    }
    let sales = created(&w.root, "/user-groups", json!({ "name": "Sales" })).await;
    let users = w.root.get("/users").await.body;
    let cem_id = users["items"].as_array().unwrap().iter().find(|user| user["username"] == "cem").unwrap()["id"].clone();
    let path = format!("/user-groups/{sales}/members/{}", cem_id.as_str().unwrap());
    assert!(w.root.call(Method::PUT, &path, Value::Null).await.status.is_success());
    w.share(json!({ "username": "cem" }), "read").await;
    assert_eq!(cem.books().await, World::servers(1));
    assert_eq!(ada.books().await, []);

    w.share(json!({ "user_group_id": w.support }), "write").await;
    assert_eq!(ada.books().await, World::servers(2));
    assert_eq!(ben.books().await, World::servers(2));
    assert_eq!(cem.books().await, World::servers(1), "a member of another group gets nothing from the share");

    w.share(json!({ "everyone": true }), "full").await;
    assert_eq!(cem.books().await, World::servers(3), "the strongest share counts");
    w.unshare("Everyone").await;
    w.unshare("Support").await;
    assert_eq!(ada.books().await, []);
    assert_eq!(cem.books().await, World::servers(1));
}

#[sqlx::test]
async fn the_owner_of_a_shared_book_has_full_control(pool: PgPool) {
    let w = world(&pool).await;
    let path = format!("/address-books/{}", w.book);
    assert_eq!(w.root.call(Method::PATCH, &path, json!({ "owner": "ben" })).await.status, StatusCode::OK);
    assert_eq!(w.client("ben").await.books().await, [("Servers".to_owned(), "ben".to_owned(), 3)]);
    assert_eq!(w.client("root").await.books().await, [], "an administrator sees no contents without a share");
    assert_eq!(
        w.root.call(Method::PATCH, &path, json!({ "owner": "nobody" })).await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test]
async fn a_read_only_member_changes_nothing(pool: PgPool) {
    let w = world(&pool).await;
    w.share(json!({ "username": "ada" }), "write").await;
    w.share(json!({ "username": "ben" }), "read").await;
    let (ada, ben) = (w.client("ada").await, w.client("ben").await);
    assert_eq!(ada.add(&w.book, "100").await, StatusCode::OK);
    ada.ok(Method::POST, &format!("ab/tag/add/{}", w.book), json!({ "name": "lab", "color": 1 }))
        .await;
    ada.ok(Method::PUT, &format!("ab/peer/update/{}", w.book), json!({ "id": "100", "tags": ["lab"] }))
        .await;
    let tags = format!("ab/tags/{}", w.book);
    let before = (ben.entries(&w.book).await, ben.ok(Method::POST, &tags, Value::Null).await);
    assert_eq!(before.0["data"][0]["tags"], json!(["lab"]));

    for (method, action, body) in [
        (Method::POST, "peer/add", json!({ "id": "200" })),
        (Method::PUT, "peer/update", json!({ "id": "100", "alias": "x" })),
        (Method::DELETE, "peer", json!(["100"])),
        (Method::POST, "tag/add", json!({ "name": "new", "color": 1 })),
        (Method::PUT, "tag/update", json!({ "name": "lab", "color": 2 })),
        (Method::PUT, "tag/rename", json!({ "old": "lab", "new": "x" })),
        (Method::DELETE, "tag", json!(["lab"])),
    ] {
        let (status, reply) = ben.call(method, &format!("ab/{action}/{}", w.book), body).await;
        assert_eq!(
            (status, reply["error"].as_str()),
            (StatusCode::FORBIDDEN, Some("You can only read this address book")),
            "{action}"
        );
    }
    assert_eq!((ben.entries(&w.book).await, ben.ok(Method::POST, &tags, Value::Null).await), before);
}

#[sqlx::test]
async fn leaving_the_group_ends_access_at_once(pool: PgPool) {
    let w = world(&pool).await;
    w.share(json!({ "user_group_id": w.support }), "write").await;
    let ada = w.client("ada").await;
    assert_eq!(ada.add(&w.book, "100").await, StatusCode::OK);
    let id = w.root.get("/users?username=ada").await.body["items"][0]["id"].as_str().unwrap().to_owned();
    w.root
        .call(Method::DELETE, &format!("/user-groups/{}/members/{id}", w.support), Value::Null)
        .await;
    assert_eq!(ada.books().await, []);
    assert_eq!(ada.add(&w.book, "200").await, StatusCode::FORBIDDEN);
    assert_eq!(w.client("ben").await.entries(&w.book).await["total"], 1);
}

#[sqlx::test]
async fn names_never_hide_another_book_in_the_client(pool: PgPool) {
    let w = world(&pool).await;
    for (name, status) in [
        ("servers", StatusCode::CONFLICT),
        (" Servers ", StatusCode::CONFLICT),
        ("My address book", StatusCode::BAD_REQUEST),
        ("legacy ADDRESS book", StatusCode::BAD_REQUEST),
        ("", StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(w.root.post("/address-books", json!({ "name": name })).await.status, status, "{name}");
    }
    let other = created(&w.root, "/address-books", json!({ "name": "Other" })).await;
    let path = format!("/address-books/{other}");
    assert_eq!(
        w.root.call(Method::PATCH, &path, json!({ "name": "SERVERS" })).await.status,
        StatusCode::CONFLICT
    );
    assert_eq!(
        w.root.call(Method::PATCH, &path, json!({ "name": "my address book" })).await.status,
        StatusCode::BAD_REQUEST
    );
    let renamed = w.root.call(Method::PATCH, &path, json!({ "name": "OTHER" })).await;
    assert_eq!((renamed.status, &renamed.body["name"]), (StatusCode::OK, &json!("OTHER")));
}

#[sqlx::test]
async fn full_control_opens_the_console_for_that_book_only(pool: PgPool) {
    let w = world(&pool).await;
    let secret = created(&w.root, "/address-books", json!({ "name": "Secret" })).await;
    w.share(json!({ "username": "ada" }), "write").await;
    let shares = format!("/address-books/{secret}/shares");
    let weaker = json!({ "username": "ada", "rule": "write" });
    assert_eq!(w.root.call(Method::PUT, &shares, weaker).await.status, StatusCode::NO_CONTENT);
    assert_eq!(w.root.sign_in("ada", PASSWORD).await.body["administrator"], false);
    w.share(json!({ "username": "ada" }), "full").await;
    let session = w.root.sign_in("ada", PASSWORD).await;
    assert_eq!((&session.body["rights"], &session.body["address_books"]), (&json!([]), &json!(true)));

    let ada = w.console("ada").await;
    let books = ada.get("/address-books").await.body;
    assert_eq!((&books["total"], &books["items"][0]["name"]), (&json!(1), &json!("Servers")));
    for path in ["/users", "/user-groups", "/devices", "/device-groups"] {
        assert_eq!(ada.get(path).await.body["total"], 0, "{path}");
    }
    let path = format!("/address-books/{}", w.book);
    assert_eq!(ada.call(Method::PATCH, &path, json!({ "name": "Racks" })).await.status, StatusCode::OK);
    assert_eq!(ada.call(Method::PATCH, &path, json!({ "owner": "ada" })).await.status, StatusCode::FORBIDDEN);
    assert_eq!(ada.call(Method::DELETE, &path, Value::Null).await.status, StatusCode::FORBIDDEN);
    assert_eq!(ada.post("/address-books", json!({ "name": "Mine" })).await.status, StatusCode::FORBIDDEN);
    for (method, path) in [
        (Method::PATCH, format!("/address-books/{secret}")),
        (Method::GET, format!("/address-books/{secret}/shares")),
    ] {
        assert_eq!(ada.call(method, &path, json!({})).await.status, StatusCode::NOT_FOUND);
    }

    w.share(json!({ "username": "ada" }), "read").await;
    assert_eq!(ada.get("/address-books").await.status, StatusCode::FORBIDDEN, "the next request is refused");
}

#[sqlx::test]
async fn a_book_manager_shares_only_with_people_they_can_see(pool: PgPool) {
    let w = world(&pool).await;
    w.share(json!({ "username": "ada" }), "full").await;
    let ada = w.console("ada").await;
    let share = |target: Value| w.share_as(&ada, target, "read");
    assert_eq!(share(json!({ "username": "ben" })).await, StatusCode::NOT_FOUND, "hidden colleague");
    assert_eq!(share(json!({ "everyone": true })).await, StatusCode::FORBIDDEN);
    assert_eq!(share(json!({ "user_group_id": w.support })).await, StatusCode::NOT_FOUND);

    let group = format!("/user-groups/{}", w.support);
    w.root.call(Method::PATCH, &group, json!({ "members_visible": true })).await;
    assert_eq!(share(json!({ "username": "ben" })).await, StatusCode::NO_CONTENT);
    assert_eq!(share(json!({ "username": "cem" })).await, StatusCode::NOT_FOUND);
    let id = w.root.get("/users?username=ada").await.body["items"][0]["id"].as_str().unwrap().to_owned();
    w.root
        .call(Method::PUT, &format!("{group}/rights/{id}"), json!({ "rights": ["view_members"] }))
        .await;
    assert_eq!(share(json!({ "user_group_id": w.support })).await, StatusCode::NO_CONTENT);

    w.share(json!({ "everyone": true }), "read").await;
    let path = format!("/address-books/{}/shares", w.book);
    let shares = ada.get(&path).await.body;
    let everyone = shares["items"].as_array().unwrap().iter().find(|share| share["kind"] == "everyone").unwrap();
    let everyone = format!("{path}/{}", everyone["id"].as_str().unwrap());
    assert_eq!(ada.call(Method::DELETE, &everyone, Value::Null).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        ada.call(Method::PATCH, &everyone, json!({ "rule": "write" })).await.status,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test]
async fn a_manager_can_change_a_share_with_someone_they_cannot_see(pool: PgPool) {
    let w = world(&pool).await;
    w.share(json!({ "username": "ada" }), "full").await;
    w.share(json!({ "username": "cem" }), "write").await;
    let ada = w.console("ada").await;
    let path = format!("/address-books/{}/shares", w.book);
    let shares = w.root.get(&path).await.body;
    let cem = shares["items"].as_array().unwrap().iter().find(|share| share["name"] == "cem").unwrap();
    let id = cem["id"].as_str().unwrap();
    let change = ada.call(Method::PATCH, &format!("{path}/{id}"), json!({ "rule": "read" })).await;
    assert_eq!(change.status, StatusCode::NO_CONTENT);
    assert_eq!(w.client("cem").await.books().await, World::servers(1));

    let other = created(&w.root, "/address-books", json!({ "name": "Other" })).await;
    for book in [other, uuid::Uuid::new_v4().to_string()] {
        let reply = w.root.call(Method::DELETE, &format!("/address-books/{book}/shares/{id}"), Value::Null).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "a share of another book");
    }
    assert_eq!(w.client("cem").await.books().await, World::servers(1));
}

/// The accounts, groups or everyone in a reply with shares, as `(kind, name)`.
fn targets(shares: &Value) -> Vec<(&str, &str)> {
    let items = shares["items"].as_array().unwrap();
    items
        .iter()
        .map(|share| (share["kind"].as_str().unwrap(), share["name"].as_str().unwrap()))
        .collect()
}

/// Gives `eve` full control of the book and rights in user groups.
async fn group_administrator(w: &World, rights: &[(&str, &str)]) -> Console {
    let id = add_user(&w.root, "eve").await;
    for (group, right) in rights {
        let path = format!("/user-groups/{group}/rights/{id}");
        assert!(w.root.call(Method::PUT, &path, json!({ "rights": [right] })).await.status.is_success());
    }
    w.share(json!({ "username": "eve" }), "full").await;
    w.console("eve").await
}

#[sqlx::test]
async fn a_group_administrator_sees_only_the_names_of_the_group(pool: PgPool) {
    let w = world(&pool).await;
    let sales = created(&w.root, "/user-groups", json!({ "name": "Sales" })).await;
    let eve = group_administrator(&w, &[(&w.support, "view_members"), (&sales, "assign_devices")]).await;
    for target in [
        json!({ "username": "ben" }),
        json!({ "username": "cem" }),
        json!({ "user_group_id": w.support }),
        json!({ "user_group_id": sales }),
        json!({ "everyone": true }),
    ] {
        w.share(target, "read").await;
    }
    let book = format!("/address-books/{}", w.book);
    let path = format!("{book}/shares");

    let shares = eve.get(&path).await.body;
    let seen = [("everyone", "Everyone"), ("user", "ben"), ("user", "eve"), ("user_group", "Support")];
    assert_eq!(targets(&shares), seen);
    assert_eq!((&shares["total"], &shares["others"]), (&json!(4), &json!(2)));
    let listed = eve.get("/address-books").await.body;
    assert_eq!((&listed["total"], &listed["items"][0]["owner"]), (&json!(1), &Value::Null));
    let renamed = eve.call(Method::PATCH, &book, json!({ "name": "Racks" })).await;
    assert_eq!((renamed.status, &renamed.body["owner"]), (StatusCode::OK, &Value::Null));

    let shares = w.root.get(&path).await.body;
    let all = [
        ("everyone", "Everyone"),
        ("user", "ben"),
        ("user", "cem"),
        ("user", "eve"),
        ("user_group", "Sales"),
        ("user_group", "Support"),
    ];
    assert_eq!(targets(&shares), all);
    assert_eq!((&shares["total"], &shares["others"]), (&json!(6), &json!(0)));
    assert_eq!(w.root.get("/address-books").await.body["items"][0]["owner"], "root");

    let given = w.root.call(Method::PATCH, &book, json!({ "owner": "ben" })).await;
    assert_eq!((given.status, &given.body["owner"]), (StatusCode::OK, &json!("ben")));
    assert_eq!(eve.get("/address-books").await.body["items"][0]["owner"], "ben", "a member of the group");
}

#[sqlx::test]
async fn hidden_shares_leave_no_gap_in_the_pages(pool: PgPool) {
    let w = world(&pool).await;
    let eve = group_administrator(&w, &[(&w.support, "manage_members")]).await;
    for name in ["ada", "ben", "cem"] {
        w.share(json!({ "username": name }), "read").await;
    }
    // Cem is hidden and comes before Eve.
    for (page, expected) in [(1, vec![("user", "ada")]), (2, vec![("user", "ben")]), (3, vec![("user", "eve")]), (4, vec![])] {
        let path = format!("/address-books/{}/shares?page={page}&page_size=1", w.book);
        let shares = eve.get(&path).await.body;
        assert_eq!(targets(&shares), expected, "page {page}");
        assert_eq!((&shares["total"], &shares["others"]), (&json!(3), &json!(1)), "page {page}");
    }
}

#[sqlx::test]
async fn a_share_names_exactly_one_target_and_a_known_rule(pool: PgPool) {
    let w = world(&pool).await;
    for target in [
        json!({}),
        json!({ "everyone": false }),
        json!({ "everyone": true, "username": "ada" }),
        json!({ "username": "ada", "user_group_id": w.support }),
    ] {
        assert_eq!(w.share_as(&w.root, target.clone(), "read").await, StatusCode::BAD_REQUEST, "{target}");
    }
    assert!(w.share_as(&w.root, json!({ "username": "ada" }), "owner").await.is_client_error());
    assert_eq!(w.share_as(&w.root, json!({ "username": "nobody" }), "read").await, StatusCode::NOT_FOUND);
    w.share(json!({ "username": "ada" }), "read").await;
    w.share(json!({ "username": "ada" }), "write").await;
    let shares = w.root.get(&format!("/address-books/{}/shares", w.book)).await.body;
    assert_eq!(
        (&shares["total"], &shares["items"][0]["name"], &shares["items"][0]["rule"]),
        (&json!(1), &json!("ada"), &json!("write"))
    );
}

#[sqlx::test]
async fn personal_books_stay_out_of_the_console(pool: PgPool) {
    let w = world(&pool).await;
    let ada = w.client("ada").await;
    let personal = ada.personal().await;
    assert_eq!(w.root.get("/address-books").await.body["total"], 1);
    let path = format!("/address-books/{personal}");
    assert_eq!(w.root.get(&format!("{path}/shares")).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        w.root.call(Method::PATCH, &path, json!({ "name": "Taken" })).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(w.root.call(Method::DELETE, &path, Value::Null).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        w.root.sign_in("ada", PASSWORD).await.body["administrator"],
        false,
        "a personal book gives no console access"
    );
    assert_eq!(ada.books().await, [], "it is not listed as shared");
}

#[sqlx::test]
async fn deleting_a_book_removes_it_for_everyone(pool: PgPool) {
    let w = world(&pool).await;
    w.share(json!({ "everyone": true }), "write").await;
    let ada = w.client("ada").await;
    assert_eq!(ada.add(&w.book, "100").await, StatusCode::OK);
    assert_eq!(
        w.root.call(Method::DELETE, &format!("/address-books/{}", w.book), Value::Null).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(ada.books().await, []);
    assert_eq!(ada.add(&w.book, "200").await, StatusCode::FORBIDDEN);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM address_book_peers").fetch_one(&pool).await.unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test]
async fn sharing_is_audited_without_the_entries(pool: PgPool) {
    let w = world(&pool).await;
    w.share(json!({ "username": "ada" }), "read").await;
    w.share(json!({ "username": "ada" }), "read").await;
    w.unshare("ada").await;
    assert_eq!(w.client("root").await.add(&w.book, "123123123").await, StatusCode::OK);
    let events: Vec<(String, String, String)> =
        sqlx::query_as("SELECT action, target, changes::text FROM audit_events WHERE scope = 'address_books' ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    let actions: Vec<_> = events.iter().map(|(action, target, _)| (action.as_str(), target.as_str())).collect();
    assert_eq!(
        actions,
        [
            ("address_book.create", "Servers"),
            ("address_book.share", "Servers"),
            ("address_book.unshare", "Servers")
        ]
    );
    assert!(events[1].2.contains("ada") && events[1].2.contains("read"), "{events:?}");
}

#[sqlx::test]
async fn a_full_book_takes_no_more_entries(pool: PgPool) {
    let w = world(&pool).await;
    w.share(json!({ "everyone": true }), "write").await;
    let app = limit_books(w.root.app.clone(), 5);
    let ada = Client::new(&app, "ada").await;
    assert_eq!(ada.ok(Method::POST, "ab/settings", Value::Null).await["max_peer_one_ab"], 5);
    let mut tasks = tokio::task::JoinSet::new();
    for n in 0..10 {
        let ada = Client {
            app: app.clone(),
            token: ada.token.clone(),
        };
        let book = w.book.clone();
        tasks.spawn(async move { ada.add(&book, &format!("{n}00")).await });
    }
    let adds = tasks.join_all().await;
    assert_eq!(adds.iter().filter(|status| **status == StatusCode::OK).count(), 5, "{adds:?}");
    assert!(adds.iter().all(|status| matches!(*status, StatusCode::OK | StatusCode::CONFLICT)), "{adds:?}");
    assert_eq!(ada.entries(&w.book).await["total"], 5);
    let personal = ada.personal().await;
    assert_eq!(ada.add(&personal, "100").await, StatusCode::OK, "each book is counted alone");
    let unlimited = w.client("ada").await;
    assert_eq!(unlimited.ok(Method::POST, "ab/settings", Value::Null).await["max_peer_one_ab"], 0);
    assert_eq!(unlimited.add(&w.book, "999").await, StatusCode::OK);
}

#[sqlx::test]
async fn a_change_waits_for_the_one_before_it(pool: PgPool) {
    let w = world(&pool).await;
    w.share(json!({ "username": "ada" }), "write").await;
    let ada = Client::new(&limit_books(w.root.app.clone(), 1), "ada").await;
    let mut other = pool.begin().await.unwrap();
    // Weaker than the lock of the service, so that the new entry alone, which refers to the book, would not wait for it.
    for query in [
        "SELECT FROM address_books WHERE name = 'Servers' FOR NO KEY UPDATE",
        "INSERT INTO address_book_peers (book_id, rustdesk_id) SELECT id, '100' FROM address_books WHERE name = 'Servers'",
    ] {
        sqlx::query(query).execute(&mut *other).await.unwrap();
    }
    let added = overlap::after(&pool, other, ada.add(&w.book, "200")).await;
    assert_eq!(added, StatusCode::CONFLICT, "the other change took the last place");
    assert_eq!(ada.entries(&w.book).await["total"], 1);
}

#[sqlx::test]
async fn simultaneous_changes_lose_nothing(pool: PgPool) {
    let w = world(&pool).await;
    w.share(json!({ "user_group_id": w.support }), "write").await;
    let (ada, ben) = (w.client("ada").await, w.client("ben").await);
    let book = &w.book;
    ada.ok(Method::POST, &format!("ab/tag/add/{book}"), json!({ "name": "old", "color": 1 })).await;
    let adds = |client, first: u32| async move {
        for id in first..first + 10 {
            let (status, reply) = Client::call(
                client,
                Method::POST,
                &format!("ab/peer/add/{book}"),
                json!({ "id": id.to_string(), "tags": ["old"] }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{reply}");
        }
    };
    tokio::join!(adds(&ada, 100), adds(&ben, 200));
    assert_eq!(ada.entries(book).await["total"], 20);

    let alias = format!("ab/peer/update/{book}");
    let rename = format!("ab/tag/rename/{book}");
    tokio::join!(
        ada.ok(Method::PUT, &alias, json!({ "id": "100", "alias": "by ada" })),
        ben.ok(Method::PUT, &alias, json!({ "id": "100", "note": "by ben" })),
        ben.ok(Method::PUT, &rename, json!({ "old": "old", "new": "new" })),
    );
    let entries = ada.entries(book).await["data"].as_array().unwrap().clone();
    assert!(entries.iter().all(|entry| entry["tags"] == json!(["new"])), "{entries:?}");
    assert_eq!((&entries[0]["alias"], &entries[0]["note"]), (&json!("by ada"), &json!("by ben")));
}

#[sqlx::test(migrations = false)]
async fn personal_books_of_the_first_version_survive_the_migration(pool: PgPool) {
    let all = sqlx::migrate!();
    let old: Vec<_> = all.iter().filter(|migration| migration.version < 5).cloned().collect();
    assert_eq!(old.len(), 4);
    for migration in &old {
        sqlx::raw_sql(migration.sql.clone()).execute(&pool).await.unwrap();
    }
    sqlx::raw_sql(
        "INSERT INTO users (id, username, display_name) VALUES ('00000000-0000-0000-0000-000000000001', 'ada', 'Ada'); \
         INSERT INTO address_books (id, owner_id) VALUES ('00000000-0000-0000-0000-0000000000aa', '00000000-0000-0000-0000-000000000001'); \
         INSERT INTO address_book_tags VALUES ('00000000-0000-0000-0000-0000000000aa', 'lab', 7); \
         INSERT INTO address_book_peers (book_id, rustdesk_id, alias, tags) VALUES ('00000000-0000-0000-0000-0000000000aa', '100', 'Lab', '{lab}')",
    )
    .execute(&pool)
    .await
    .unwrap();
    for migration in all.iter().filter(|migration| migration.version >= 5) {
        sqlx::raw_sql(migration.sql.clone()).execute(&pool).await.unwrap();
    }
    let kept: (i16, bool, String, Vec<String>, i64) = sqlx::query_as(
        "SELECT a.rule, a.shared, p.alias, p.tags, t.color FROM address_book_access a JOIN address_book_peers p USING (book_id) \
         JOIN address_book_tags t USING (book_id) WHERE a.user_id = '00000000-0000-0000-0000-000000000001'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, (3, false, "Lab".into(), vec!["lab".into()], 7));
}
