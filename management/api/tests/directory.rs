//! Sign-in through a directory (ADR-0018).

mod common;
#[path = "common/directory.rs"]
mod directory;
#[path = "common/factor.rs"]
mod factor;
#[path = "common/tls.rs"]
mod tls;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, StatusCode};
use common::{Console, PASSWORD, Reply, add_user, admin};
use directory::{Directory, Gate};
use factor::{client, code, forget_step, require};
use proteodesk_management::directory::{Access, check};
use proteodesk_management::vault::{Keyring, new_key};
use proteodesk_management::{keep_secrets, router, trust_providers};
use serde_json::{Value, json};
use sqlx::PgPool;
use tls::authority;

const WRONG: &str = "The user name or password is wrong";
const DEVICE: &str = "123456789";

/// The global administrator of a service, and what its regular check of the directory uses.
async fn service(pool: &PgPool, trusted: Option<&str>) -> (Console, Arc<Access>) {
    admin(pool).await;
    let keys = Arc::new(Keyring::parse(&new_key().unwrap()).unwrap());
    let mut app = keep_secrets(router(pool.clone()), keys.clone());
    if let Some(certificate) = trusted {
        app = trust_providers(app, certificate).unwrap();
    }
    let app = app.layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 4000))));
    let root = Console { app, cookie: None, csrf: None }.signed_in("root", PASSWORD).await;
    (root, Arc::new(Access::new(Some(keys), trusted).unwrap()))
}

async fn save(root: &Console, settings: Value) -> Reply {
    root.call(Method::PUT, "/directory", settings).await
}

/// A directory that creates accounts at the first sign-in.
async fn ready(pool: &PgPool) -> (Console, Directory, Arc<Access>) {
    let (root, access) = service(pool, Some(authority())).await;
    let directory = Directory::open().await;
    let saved = save(&root, directory.settings()).await;
    assert_eq!(saved.status, StatusCode::NO_CONTENT, "{}", saved.body);
    (root, directory, access)
}

fn with(mut settings: Value, key: &str, value: impl Into<Value>) -> Value {
    settings[key] = value.into();
    settings
}

fn browser(root: &Console) -> Console {
    Console {
        app: root.app.clone(),
        cookie: None,
        csrf: None,
    }
}

async fn status(root: &Console, username: &str, password: &str) -> StatusCode {
    browser(root).sign_in(username, password).await.status
}

/// Whether the session still works.
async fn works(member: &Console) -> bool {
    member.get("/me").await.status == StatusCode::OK
}

async fn accounts(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM users").fetch_one(pool).await.unwrap()
}

/// The reasons of refused sign-ins, the latest first.
async fn reasons(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT changes->>'reason' FROM audit_events WHERE action = 'session.refused' ORDER BY id DESC")
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn forget_attempts(pool: &PgPool) {
    sqlx::query("DELETE FROM login_failures").execute(pool).await.unwrap();
}

/// Sets when the directory answered the regular check for the last time.
async fn set_answer(pool: &PgPool, hours: i32) {
    sqlx::query("UPDATE directories SET answered_at = now() - make_interval(hours => $1)")
        .bind(hours)
        .execute(pool)
        .await
        .unwrap();
}

async fn login(browser: &Console, username: &str, password: &str) -> (StatusCode, Value) {
    let body = json!({ "username": username, "password": password, "id": DEVICE, "uuid": "dXVpZA==", "type": "account" });
    client(browser, "login", None, body).await
}

#[sqlx::test]
async fn a_person_signs_in_to_the_console_and_the_client_with_the_password_of_the_directory(pool: PgPool) {
    let (root, mut directory, _) = ready(&pool).await;
    directory.person("Ada", "Ada").await;

    let ada = browser(&root).signed_in("ada", PASSWORD).await;
    let me = ada.get("/me").await.body;
    assert_eq!((&me["username"], &me["display_name"]), (&json!("ada"), &json!("Ada Example")));
    assert_eq!((&me["external"], &me["is_admin"], &me["invited"]), (&json!(true), &json!(false), &json!(false)));
    let stored: (Option<String>, Option<String>) = sqlx::query_as("SELECT password_hash, subject FROM users WHERE username = 'ada'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(stored.0.is_none() && stored.1.is_some_and(|subject| subject.len() == 36));

    let (answer, body) = login(&root, "ADA", PASSWORD).await;
    assert_eq!(answer, StatusCode::OK, "{body}");
    assert!(body["access_token"].is_string());
    assert_eq!(accounts(&pool).await, 2);
    // Checked every 15 minutes, so it can last as long as the session of a local account.
    let long: bool = sqlx::query_scalar("SELECT expires_at > now() + interval '1 day' FROM sessions WHERE kind = 'client'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(long);

    let refused = browser(&root).sign_in("ada", "synthetic password 2").await;
    assert_eq!((refused.status, &refused.body["error"]), (StatusCode::UNAUTHORIZED, &json!(WRONG)));
    let unknown = browser(&root).sign_in("nobody", PASSWORD).await;
    assert_eq!((unknown.status, &unknown.body["error"]), (StatusCode::UNAUTHORIZED, &json!(WRONG)));
    assert_eq!(login(&root, "ada", "synthetic password 2").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(reasons(&pool).await, ["wrong password", "wrong password"]);
}

#[sqlx::test]
async fn an_active_directory_names_people_by_their_binary_id(pool: PgPool) {
    let (root, mut directory, access) = ready(&pool).await;
    let settings = with(directory.settings(), "login_attribute", "sAMAccountName");
    assert_eq!(save(&root, with(settings, "id_attribute", "objectGUID")).await.status, StatusCode::NO_CONTENT);
    let ada = directory.person("Ada", "ada").await;
    let member = browser(&root).signed_in("ada", PASSWORD).await;
    let subject: String = sqlx::query_scalar("SELECT subject FROM users WHERE username = 'ada'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(subject.len() == 32 && subject.starts_with("ff"));
    check(&pool, &access).await;
    assert!(works(&member).await);

    // Both mean that the account has no end. The other values count from the year 1601.
    let ended = ((time::OffsetDateTime::now_utc().unix_timestamp() + 11_644_473_600 - 60) * 10_000_000).to_string();
    let later = ((time::OffsetDateTime::now_utc().unix_timestamp() + 11_644_473_600 + 3600) * 10_000_000).to_string();
    for open in ["0", "9223372036854775807", &later] {
        directory.replace(&ada, "accountExpires", &[open]).await;
        check(&pool, &access).await;
        assert!(works(&member).await, "{open}");
    }
    directory.replace(&ada, "accountExpires", &[&ended]).await;
    check(&pool, &access).await;
    assert!(!works(&member).await);
    directory.replace(&ada, "accountExpires", &["0"]).await;
    let member = browser(&root).signed_in("ada", PASSWORD).await;

    // Without a right to read this, nobody could be found disabled.
    directory.replace(&ada, "userAccountControl", &[]).await;
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::SERVICE_UNAVAILABLE);
    set_answer(&pool, 23).await;
    check(&pool, &access).await;
    assert!(works(&member).await);
    set_answer(&pool, 25).await;
    check(&pool, &access).await;
    assert!(!works(&member).await);

    // Bit 2 marks a disabled account.
    directory.replace(&ada, "userAccountControl", &["512"]).await;
    let member = browser(&root).signed_in("ada", PASSWORD).await;
    directory.replace(&ada, "userAccountControl", &["514"]).await;
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::UNAUTHORIZED);
    check(&pool, &access).await;
    assert!(!works(&member).await);
}

#[sqlx::test]
async fn one_person_who_cannot_be_read_does_not_keep_others_signed_in(pool: PgPool) {
    let (root, mut directory, access) = ready(&pool).await;
    let settings = with(directory.settings(), "login_attribute", "sAMAccountName");
    assert_eq!(save(&root, with(settings, "id_attribute", "objectGUID")).await.status, StatusCode::NO_CONTENT);
    let mut people = std::collections::HashMap::new();
    for (name, login) in [("Ada", "ada"), ("Ben", "ben"), ("Cleo", "cleo")] {
        let person = directory.person(name, login).await;
        people.insert(login.to_owned(), (person, browser(&root).signed_in(login, PASSWORD).await));
    }
    // The check asks in this order, so the first one is the one who cannot be read.
    let order: Vec<String> = sqlx::query_scalar("SELECT username FROM users WHERE provider_id IS NOT NULL ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    for (login, control) in order.iter().zip([&[][..], &["514"], &["514"]]) {
        directory.replace(&people[login].0, "userAccountControl", control).await;
    }
    set_answer(&pool, 23).await;
    check(&pool, &access).await;
    let mut open = Vec::new();
    for login in &order {
        open.push(works(&people[login].1).await);
    }
    assert_eq!(open, [true, false, false]);
    // It was no complete answer, so the day goes on.
    set_answer(&pool, 25).await;
    check(&pool, &access).await;
    assert!(!works(&people[&order[0]].1).await);
}

#[sqlx::test]
async fn the_settings_are_checked_and_the_password_never_comes_back(pool: PgPool) {
    let (root, directory, _) = ready(&pool).await;
    let shown = root.get("/directory").await;
    assert_eq!(shown.status, StatusCode::OK);
    assert_eq!(shown.body["ready"], true);
    let saved = &shown.body["directory"];
    assert_eq!(
        (&saved["url"], &saved["base"], &saved["accounts"]),
        (&json!(directory.url("ldaps")), &json!(directory.base), &json!(0))
    );
    assert!(saved["answered_at"].is_string());
    let logged: String = sqlx::query_scalar("SELECT string_agg(changes::text, '') FROM audit_events")
        .fetch_one(&pool)
        .await
        .unwrap();
    let secret = directory.settings()["password"].as_str().unwrap().to_owned();
    assert!(!shown.body.to_string().contains(&secret) && !logged.contains(&secret));

    let good = directory.settings();
    for (key, value) in [
        ("name", json!("")),
        ("name", json!("a/b")),
        ("url", json!("http://localhost")),
        ("url", json!("ldaps://")),
        ("url", json!("ldaps://localhost/dc=example")),
        ("url", json!("ldaps://user@localhost")),
        ("base", json!("")),
        ("search_account", json!("")),
        ("password", json!("")),
        ("people", json!("(objectClass=person")),
        ("people", json!("(objectClass=person)(uid=*)")),
        ("login_attribute", json!("uid)(cn")),
        ("login_attribute", json!("")),
        ("groups", json!([{ "name": "cn=x", "user_group_id": uuid::Uuid::nil() }])),
        // These are only seen by asking the directory.
        ("password", json!("wrong password")),
        ("base", json!("ou=missing,dc=example,dc=test")),
    ] {
        let refused = save(&root, with(good.clone(), key, value.clone())).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{key} {value}: {}", refused.body);
    }
    let refused = save(&root, with(good.clone(), "password", "wrong password")).await;
    assert!(refused.body.to_string().contains("refused the search account"), "{}", refused.body);
    assert_eq!(save(&root, with(good.clone(), "id_attribute", "cn")).await.status, StatusCode::BAD_REQUEST);

    // The saved password goes only to the server and the account that it was entered for.
    let mut kept = good.clone();
    kept.as_object_mut().unwrap().remove("password");
    assert_eq!(save(&root, with(kept.clone(), "sign_up", false)).await.status, StatusCode::NO_CONTENT);
    assert_eq!(root.get("/directory").await.body["directory"]["sign_up"], false);
    let seen = directory.connections();
    assert_eq!(
        save(&root, with(kept.clone(), "url", directory.url("ldap"))).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(save(&root, with(kept, "search_account", "cn=other")).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(directory.connections(), seen);

    add_user(&root, "member").await;
    let member = browser(&root).signed_in("member", PASSWORD).await;
    assert_eq!(member.get("/directory").await.status, StatusCode::FORBIDDEN);
    assert_eq!(save(&member, good).await.status, StatusCode::FORBIDDEN);
    assert_eq!(member.call(Method::DELETE, "/directory", Value::Null).await.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn the_connection_is_always_encrypted_and_the_certificate_checked(pool: PgPool) {
    let (root, mut directory, _) = ready(&pool).await;
    directory.person("Ada", "ada").await;
    let start_tls = with(directory.settings(), "url", directory.url("ldap"));
    directory.set_gate(Gate::StartTls);
    assert_eq!(save(&root, start_tls.clone()).await.status, StatusCode::NO_CONTENT);
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::OK);

    directory.set_gate(Gate::Plain);
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(save(&root, start_tls).await.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(directory.received_plain.load(Ordering::SeqCst), 0);
}

#[sqlx::test]
async fn a_certificate_that_is_not_trusted_is_refused(pool: PgPool) {
    let (root, _) = service(&pool, None).await;
    let directory = Directory::open().await;
    assert_eq!(save(&root, directory.settings()).await.status, StatusCode::SERVICE_UNAVAILABLE);
    let by_address = with(directory.settings(), "url", directory.url("ldaps").replace("localhost", "127.0.0.1"));
    assert_eq!(save(&root, by_address).await.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(root.get("/directory").await.body["directory"], Value::Null);
}

#[sqlx::test]
async fn the_password_needs_a_key_for_secrets(pool: PgPool) {
    let root = admin(&pool).await;
    let directory = Directory::open().await;
    assert_eq!(root.get("/directory").await.body, json!({ "ready": false, "directory": null }));
    assert_eq!(save(&root, directory.settings()).await.status, StatusCode::CONFLICT);
}

#[sqlx::test]
async fn an_empty_password_never_reaches_the_directory(pool: PgPool) {
    let (root, mut directory, _) = ready(&pool).await;
    directory.person("Ada", "ada").await;
    let seen = directory.connections();
    assert_eq!(status(&root, "ada", "").await, StatusCode::UNAUTHORIZED);
    assert_eq!(login(&root, "ada", "").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(directory.connections(), seen);
    assert_eq!(accounts(&pool).await, 1);
}

#[sqlx::test]
async fn input_is_never_a_part_of_the_search(pool: PgPool) {
    let (root, mut directory, _) = ready(&pool).await;
    // The full name of this person has every letter that means something in a search.
    let odd = directory.person("Ada (IT) *, \\ x", "ada").await;
    let other = directory.person("Bob", "bob").await;
    for name in ["*", "a*", "ada)(uid=*", "*)(uid=*))(|(uid=*", "ada\0", "\\61da"] {
        assert_eq!(status(&root, name, PASSWORD).await, StatusCode::UNAUTHORIZED, "{name:?}");
    }
    assert_eq!(accounts(&pool).await, 1);

    let mine = directory.group("mine", "groupOfNames", "member", &[&odd]).await;
    let theirs = directory.group("theirs", "groupOfNames", "member", &[&other]).await;
    let mut ids = Vec::new();
    for name in ["Mine", "Theirs"] {
        ids.push(root.post("/user-groups", json!({ "name": name })).await.body["id"].clone());
    }
    let groups = json!([{ "name": mine, "user_group_id": ids[0] }, { "name": theirs, "user_group_id": ids[1] }]);
    assert_eq!(save(&root, with(directory.settings(), "groups", groups)).await.status, StatusCode::NO_CONTENT);
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::OK);
    assert_eq!(memberships(&pool, "ada").await, ["Mine"]);
}

#[sqlx::test]
async fn two_people_with_one_name_are_both_refused(pool: PgPool) {
    let (root, mut directory, _) = ready(&pool).await;
    directory.person("Ada", "ada").await;
    let second = directory.person("Ada Two", "ada").await;
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::UNAUTHORIZED);
    directory.person("Ada Three", "ada").await;
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::UNAUTHORIZED);
    assert_eq!(accounts(&pool).await, 1);
    directory.replace(&second, "uid", &["other"]).await;
    let third = format!("cn=Ada Three,{}", directory.base);
    directory.delete(&third).await;
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::OK);
}

#[sqlx::test]
async fn who_left_the_directory_loses_every_way_in(pool: PgPool) {
    let (root, mut directory, access) = ready(&pool).await;
    let filter = with(directory.settings(), "people", "(&(objectClass=inetOrgPerson)(!(employeeType=left)))");
    assert_eq!(save(&root, filter).await.status, StatusCode::NO_CONTENT);
    let ada = directory.person("Ada", "ada").await;
    let bob = directory.person("Bob", "bob").await;
    directory.person("Eve", "eve").await;
    let mut members = Vec::new();
    for name in ["ada", "bob", "eve"] {
        members.push(browser(&root).signed_in(name, PASSWORD).await);
    }
    let (_, session) = login(&root, "ada", PASSWORD).await;
    let token = session["access_token"].as_str().unwrap();
    sqlx::query("UPDATE users SET is_admin = true WHERE username = 'ada'")
        .execute(&pool)
        .await
        .unwrap();
    let wanted = json!({ "name": "script", "scopes": ["assign"], "days": 1 });
    let made = members[0].post("/tokens", wanted).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let secret = made.body["token"].as_str().unwrap().to_owned();
    check(&pool, &access).await;
    assert!(works(&members[0]).await && works(&members[1]).await && works(&members[2]).await);
    assert_eq!(client(&root, "currentUser", Some(token), json!({})).await.0, StatusCode::OK);
    assert!(token_works(&root, &secret).await);

    directory.replace(&ada, "employeeType", &["left"]).await;
    directory.delete(&bob).await;
    check(&pool, &access).await;
    assert!(!works(&members[0]).await && !works(&members[1]).await && works(&members[2]).await);
    assert_eq!(client(&root, "currentUser", Some(token), json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert!(!token_works(&root, &secret).await);
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::UNAUTHORIZED);
    // The account and all its data stay for the case that the person comes back. It is logged once.
    check(&pool, &access).await;
    let logged: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE action = 'user.absent'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!((accounts(&pool).await, logged), (4, 2));

    directory.replace(&ada, "employeeType", &["back"]).await;
    check(&pool, &access).await;
    assert!(token_works(&root, &secret).await);
    assert!(!works(&members[0]).await);
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::OK);

    // A sign-in is enough to come back. It does not wait for the next check.
    directory.replace(&ada, "employeeType", &["left"]).await;
    check(&pool, &access).await;
    assert!(!token_works(&root, &secret).await);
    directory.replace(&ada, "employeeType", &["back"]).await;
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::OK);
    assert!(token_works(&root, &secret).await);
}

async fn token_works(root: &Console, token: &str) -> bool {
    client(root, "devices/cli", Some(token), json!({})).await.0 != StatusCode::UNAUTHORIZED
}

async fn memberships(pool: &PgPool, username: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT g.name FROM user_group_members m JOIN user_groups g ON g.id = m.user_group_id \
         JOIN users u ON u.id = m.user_id WHERE u.username = $1 ORDER BY g.name",
    )
    .bind(username)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test]
async fn mapped_groups_follow_the_directory_at_sign_in_and_at_each_check(pool: PgPool) {
    let (root, mut directory, access) = ready(&pool).await;
    let ada = directory.person("Ada", "ada").await;
    let bob = directory.person("Bob", "bob").await;
    let support = directory.group("support", "groupOfNames", "member", &[&ada, &bob]).await;
    let sales = directory.group("sales", "groupOfUniqueNames", "uniqueMember", &[&ada]).await;
    let mut ids = Vec::new();
    for name in ["Support", "Sales", "Own"] {
        ids.push(root.post("/user-groups", json!({ "name": name })).await.body["id"].clone());
    }
    let groups = json!([{ "name": support, "user_group_id": ids[0] }, { "name": sales, "user_group_id": ids[1] }]);
    let mapped = with(directory.settings(), "groups", groups);
    assert_eq!(save(&root, mapped.clone()).await.status, StatusCode::NO_CONTENT);
    assert_eq!(root.get("/directory").await.body["directory"]["groups"].as_array().unwrap().len(), 2);
    let missing = json!([{ "name": format!("cn=missing,{}", directory.base), "user_group_id": ids[0] }]);
    assert_eq!(save(&root, with(mapped, "groups", missing)).await.status, StatusCode::BAD_REQUEST);

    let member = browser(&root).signed_in("ada", PASSWORD).await;
    assert_eq!(memberships(&pool, "ada").await, ["Sales", "Support"]);
    let user = member.get("/me").await.body["id"].as_str().unwrap().to_owned();
    let path = format!("/user-groups/{}/members/{user}", ids[2].as_str().unwrap());
    assert!(root.call(Method::PUT, &path, Value::Null).await.status.is_success());

    // Leaves one group, and the other group is deleted.
    directory.replace(&support, "member", &[&bob]).await;
    check(&pool, &access).await;
    assert_eq!(memberships(&pool, "ada").await, ["Own", "Sales"]);
    directory.delete(&sales).await;
    check(&pool, &access).await;
    assert_eq!(memberships(&pool, "ada").await, ["Own"]);
    assert!(works(&member).await);
    directory.replace(&support, "member", &[&ada]).await;
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::OK);
    assert_eq!(memberships(&pool, "ada").await, ["Own", "Support"]);
    // A refused sign-in of an account that is disabled here changes nothing.
    root.call(Method::PATCH, &format!("/users/{user}"), json!({ "disabled": true })).await;
    directory.replace(&support, "member", &[&bob]).await;
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::UNAUTHORIZED);
    assert_eq!(memberships(&pool, "ada").await, ["Own", "Support"]);
    let admin: bool = sqlx::query_scalar("SELECT is_admin FROM users WHERE username = 'ada'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!admin);
}

#[sqlx::test]
async fn a_directory_that_is_down_stops_only_its_own_accounts(pool: PgPool) {
    let (root, mut directory, access) = ready(&pool).await;
    directory.person("Ada", "ada").await;
    add_user(&root, "local").await;
    let ada = browser(&root).signed_in("ada", PASSWORD).await;
    directory.set_gate(Gate::Down);
    let refused = browser(&root).sign_in("ada", PASSWORD).await;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!refused.body.to_string().contains("localhost"));
    assert_eq!(login(&root, "ada", PASSWORD).await.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(status(&root, "local", PASSWORD).await, StatusCode::OK);
    check(&pool, &access).await;
    assert!(works(&ada).await);
    directory.set_gate(Gate::Tls);
    forget_attempts(&pool).await;
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::OK);
}

#[sqlx::test]
async fn sessions_end_when_the_directory_is_silent_for_a_day(pool: PgPool) {
    let (root, mut directory, access) = ready(&pool).await;
    directory.person("Ada", "ada").await;
    let ada = browser(&root).signed_in("ada", PASSWORD).await;
    directory.set_gate(Gate::Down);
    set_answer(&pool, 23).await;
    check(&pool, &access).await;
    assert!(works(&ada).await);
    // A directory that answers starts the time again.
    directory.set_gate(Gate::Tls);
    check(&pool, &access).await;
    let recent: bool = sqlx::query_scalar("SELECT answered_at > now() - interval '1 hour' FROM directories")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(recent);
    directory.set_gate(Gate::Down);
    set_answer(&pool, 25).await;
    check(&pool, &access).await;
    assert!(!works(&ada).await);
    assert!(works(&root).await);
}

#[sqlx::test]
async fn sessions_end_when_the_check_fails_for_a_day_for_any_reason(pool: PgPool) {
    let (root, mut directory, access) = ready(&pool).await;
    directory.person("Ada", "ada").await;
    let ada = browser(&root).signed_in("ada", PASSWORD).await;
    // As if the key file had gone.
    let without_key = Arc::new(Access::new(None, Some(authority())).unwrap());
    set_answer(&pool, 23).await;
    check(&pool, &without_key).await;
    assert!(works(&ada).await);
    set_answer(&pool, 25).await;
    check(&pool, &without_key).await;
    assert!(!works(&ada).await);

    // A group that nobody can read could hide that someone has left it.
    let support = directory.group("support", "groupOfNames", "member", &["cn=nobody"]).await;
    let group = root.post("/user-groups", json!({ "name": "Support" })).await.body["id"].clone();
    let mapped = with(directory.settings(), "groups", json!([{ "name": support, "user_group_id": group }]));
    assert_eq!(save(&root, mapped).await.status, StatusCode::NO_CONTENT);
    let ada = browser(&root).signed_in("ada", PASSWORD).await;
    sqlx::query("UPDATE provider_groups SET name = 'not a full name'").execute(&pool).await.unwrap();
    set_answer(&pool, 23).await;
    check(&pool, &access).await;
    assert!(works(&ada).await);
    let recent: bool = sqlx::query_scalar("SELECT answered_at > now() - interval '1 hour' FROM directories")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!recent);
    set_answer(&pool, 25).await;
    check(&pool, &access).await;
    assert!(!works(&ada).await);
    // The next checks do not log it again.
    check(&pool, &access).await;
    let logged: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE action = 'user.absent'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(logged, 2);
}

#[sqlx::test]
async fn an_unreadable_directory_does_not_make_everyone_absent(pool: PgPool) {
    let (root, mut directory, access) = ready(&pool).await;
    directory.person("Ada", "ada").await;
    let ada = browser(&root).signed_in("ada", PASSWORD).await;
    // As if the search account had lost its rights, or the base had moved.
    sqlx::query("UPDATE directories SET base = 'ou=missing,dc=example,dc=test'")
        .execute(&pool)
        .await
        .unwrap();
    check(&pool, &access).await;
    assert!(works(&ada).await);
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::SERVICE_UNAVAILABLE);
}

#[sqlx::test]
async fn a_directory_that_says_nothing_does_not_hold_the_sign_in(pool: PgPool) {
    let (root, directory, _) = ready(&pool).await;
    directory.set_gate(Gate::Silent);
    let waited = tokio::time::timeout(std::time::Duration::from_secs(20), status(&root, "ada", PASSWORD)).await;
    assert_eq!(waited.unwrap(), StatusCode::SERVICE_UNAVAILABLE);
}

#[sqlx::test]
async fn a_local_account_never_asks_the_directory(pool: PgPool) {
    let (root, mut directory, _) = ready(&pool).await;
    // The same name with another password.
    let ada = directory.person("Ada", "ada").await;
    directory.replace(&ada, "userPassword", &["another password"]).await;
    let id = add_user(&root, "ada").await;
    let seen = directory.connections();
    assert_eq!(status(&root, "ada", "another password").await, StatusCode::UNAUTHORIZED);
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::OK);
    root.call(Method::PATCH, &format!("/users/{id}"), json!({ "disabled": true })).await;
    assert_eq!(status(&root, "ada", "another password").await, StatusCode::UNAUTHORIZED);
    assert_eq!(directory.connections(), seen);
}

#[sqlx::test]
async fn the_person_counts_and_not_the_name(pool: PgPool) {
    let (root, mut directory, _) = ready(&pool).await;
    let first = directory.person("Ada", "ada").await;
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::OK);
    directory.replace(&first, "uid", &["ada.new"]).await;
    let renamed = browser(&root).signed_in("ada.new", PASSWORD).await;
    assert_eq!(renamed.get("/me").await.body["username"], "ada");
    // Someone else gets the old name.
    directory.person("Another Ada", "ada").await;
    let refused = browser(&root).sign_in("ada", PASSWORD).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!((accounts(&pool).await, reasons(&pool).await), (2, vec!["name taken".to_owned()]));
    // A local account keeps its name too.
    directory.person("Root", "root").await;
    assert_eq!(status(&root, "root", PASSWORD).await, StatusCode::OK);
    let external: bool = sqlx::query_scalar("SELECT provider_id IS NOT NULL FROM users WHERE username = 'root'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!external);
}

#[sqlx::test]
async fn without_sign_up_a_person_needs_an_invitation(pool: PgPool) {
    let (root, mut directory, _) = ready(&pool).await;
    assert_eq!(save(&root, with(directory.settings(), "sign_up", false)).await.status, StatusCode::NO_CONTENT);
    directory.person("Ada", "ada").await;
    directory.person("Bob", "bob").await;
    let refused = browser(&root).sign_in("ada", PASSWORD).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
    // Only who knows the password learns that.
    assert_eq!(status(&root, "ada", "wrong password").await, StatusCode::UNAUTHORIZED);
    assert_eq!((accounts(&pool).await, reasons(&pool).await), (1, vec!["not invited".to_owned()]));

    let provider = root.get("/directory").await.body["directory"]["id"].clone();
    let id = add_user(&root, "lovelace").await;
    let old = browser(&root).signed_in("lovelace", PASSWORD).await;
    let invite = async |id: &str| {
        let made = root.post(&format!("/users/{id}/provider"), json!({ "provider_id": provider })).await;
        assert_eq!(made.status, StatusCode::OK, "{}", made.body);
        made.body["invite_code"].as_str().unwrap().to_owned()
    };
    let code = invite(&id).await;
    let look = browser(&root).post("/invites/look", json!({ "code": code })).await;
    assert_eq!(look.body, json!({ "provider": "Example directory", "directory": true }));
    // Such an invitation cannot set a password here.
    let refused = browser(&root).post("/invites/accept", json!({ "code": code, "password": PASSWORD })).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let accept = async |code: &str, username: &str, password: &str| {
        let body = json!({ "code": code, "username": username, "password": password });
        browser(&root).post("/invites/directory", body).await.status
    };
    let seen = directory.connections();
    assert_eq!(accept("wrong code", "ada", PASSWORD).await, StatusCode::FORBIDDEN);
    assert_eq!(accept(&code, "ada", "").await, StatusCode::UNAUTHORIZED);
    assert_eq!(directory.connections(), seen);
    assert_eq!(accept(&code, "ada", "wrong password").await, StatusCode::UNAUTHORIZED);
    assert_eq!(accept(&code, "ada", PASSWORD).await, StatusCode::NO_CONTENT);
    assert_eq!(accept(&code, "bob", PASSWORD).await, StatusCode::FORBIDDEN);
    assert!(!works(&old).await);
    let ada = browser(&root).signed_in("ada", PASSWORD).await;
    assert_eq!(ada.get("/me").await.body["username"], "lovelace");

    // One person, one account.
    let second = add_user(&root, "second").await;
    let code = invite(&second).await;
    assert_eq!(accept(&code, "ada", PASSWORD).await, StatusCode::CONFLICT);
    assert_eq!(status(&root, "second", PASSWORD).await, StatusCode::OK);
    // Neither does an invitation help a disabled account.
    root.call(Method::PATCH, &format!("/users/{second}"), json!({ "disabled": true })).await;
    assert_eq!(accept(&code, "bob", PASSWORD).await, StatusCode::FORBIDDEN);
    let root_id = root.get("/me").await.body["id"].as_str().unwrap().to_owned();
    let last = root.post(&format!("/users/{root_id}/provider"), json!({ "provider_id": provider })).await;
    assert_eq!(last.status, StatusCode::CONFLICT);
}

#[sqlx::test]
async fn guesses_are_limited(pool: PgPool) {
    let (root, mut directory, _) = ready(&pool).await;
    directory.person("Ada", "ada").await;
    let mut last = StatusCode::OK;
    for _ in 0..30 {
        last = status(&root, "ada", "wrong password").await;
        if last == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    let seen = directory.connections();
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(directory.connections(), seen);

    // Guesses with an invitation count too.
    forget_attempts(&pool).await;
    let provider = root.get("/directory").await.body["directory"]["id"].clone();
    let id = add_user(&root, "lovelace").await;
    let made = root.post(&format!("/users/{id}/provider"), json!({ "provider_id": provider })).await;
    let guess = json!({ "code": made.body["invite_code"], "username": "ada", "password": "wrong password" });
    for _ in 0..30 {
        last = browser(&root).post("/invites/directory", guess.clone()).await.status;
        if last == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[sqlx::test]
async fn a_second_factor_here_counts_for_people_of_the_directory(pool: PgPool) {
    let (root, mut directory, _) = ready(&pool).await;
    directory.person("Ada", "ada").await;
    let ada = browser(&root).signed_in("ada", PASSWORD).await;
    let me = ada.get("/me").await.body;
    assert_eq!((&me["external"], &me["provider"]), (&json!(true), &Value::Null));
    // The directory is asked for the password again.
    assert_eq!(
        ada.post("/me/second-factor", json!({ "password": "wrong password" })).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(ada.post("/me/second-factor", json!({ "password": "" })).await.status, StatusCode::FORBIDDEN);
    let (key, _) = factor::set_up(&pool, &ada).await;
    let step = browser(&root).sign_in("ada", PASSWORD).await;
    assert_eq!((step.status, &step.body["step"]), (StatusCode::OK, &json!("code")));
    let done = json!({ "reference": step.body["reference"], "code": code(&key, 0) });
    assert_eq!(browser(&root).post("/session/code", done).await.status, StatusCode::OK);
    forget_step(&pool).await;

    // An invitation moves an account to the directory, and its second factor stays.
    let id = add_user(&root, "lovelace").await;
    let lovelace = browser(&root).signed_in("lovelace", PASSWORD).await;
    factor::set_up(&pool, &lovelace).await;
    directory.person("Eve", "eve").await;
    let provider = root.get("/directory").await.body["directory"]["id"].clone();
    let invited = root.post(&format!("/users/{id}/provider"), json!({ "provider_id": provider })).await;
    let accept = json!({ "code": invited.body["invite_code"], "username": "eve", "password": PASSWORD });
    assert_eq!(browser(&root).post("/invites/directory", accept).await.status, StatusCode::NO_CONTENT);
    let step = browser(&root).sign_in("eve", PASSWORD).await;
    assert_eq!((step.status, &step.body["step"]), (StatusCode::OK, &json!("code")));

    factor::set_up(&pool, &root).await;
    assert_eq!(require(&root, "everyone").await, StatusCode::NO_CONTENT);
    directory.person("Bob", "bob").await;
    assert_eq!(login(&root, "bob", PASSWORD).await.0, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn a_password_of_someone_else_does_not_confirm_a_change(pool: PgPool) {
    let (root, mut directory, _) = ready(&pool).await;
    let ada = directory.person("Ada", "ada").await;
    let member = browser(&root).signed_in("ada", PASSWORD).await;
    // The old name now belongs to someone else, whose password is not the one to ask for.
    directory.replace(&ada, "uid", &["ada.new"]).await;
    let other = directory.person("Another Ada", "ada").await;
    directory.replace(&other, "userPassword", &["another password"]).await;
    assert_eq!(
        member.post("/me/second-factor", json!({ "password": "another password" })).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(member.post("/me/second-factor", json!({ "password": PASSWORD })).await.status, StatusCode::OK);
}

#[sqlx::test]
async fn removing_the_directory_ends_its_accounts_and_forgets_its_password(pool: PgPool) {
    let (root, mut directory, access) = ready(&pool).await;
    directory.person("Ada", "ada").await;
    let ada = browser(&root).signed_in("ada", PASSWORD).await;
    // Another way to name people would no longer find the accounts.
    assert_eq!(
        save(&root, with(directory.settings(), "id_attribute", "objectGUID")).await.status,
        StatusCode::CONFLICT
    );
    assert_eq!(root.call(Method::DELETE, "/directory", Value::Null).await.status, StatusCode::NO_CONTENT);
    assert_eq!(root.call(Method::DELETE, "/directory", Value::Null).await.status, StatusCode::NOT_FOUND);
    assert!(!works(&ada).await);
    assert_eq!(status(&root, "ada", PASSWORD).await, StatusCode::UNAUTHORIZED);
    let secrets: i64 = sqlx::query_scalar("SELECT count(*) FROM sealed_secrets").fetch_one(&pool).await.unwrap();
    assert_eq!(secrets, 0);
    check(&pool, &access).await;
    assert_eq!(root.get("/directory").await.body["directory"], Value::Null);
}

#[sqlx::test]
async fn the_directory_is_not_an_openid_connect_provider(pool: PgPool) {
    let (root, _directory, _) = ready(&pool).await;
    let id = root.get("/directory").await.body["directory"]["id"].as_str().unwrap().to_owned();
    assert_eq!(root.get("/providers").await.body["items"], json!([]));
    assert_eq!(browser(&root).get("/oidc").await.body, json!([]));
    assert_eq!(
        browser(&root).post("/oidc/start", json!({ "provider": "Example directory" })).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        root.call(Method::DELETE, &format!("/providers/{id}"), Value::Null).await.status,
        StatusCode::NOT_FOUND
    );
    let settings = json!({ "name": "x", "issuer": "https://id.example.test", "client_id": "x", "sign_up": true, "checks_factor": true, "groups": [] });
    assert_eq!(
        root.call(Method::PUT, &format!("/providers/{id}"), settings).await.status,
        StatusCode::NOT_FOUND
    );
}
