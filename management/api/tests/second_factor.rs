//! The second step at sign-in, its set-up and who needs it (ADR-0017).

mod common;

use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, StatusCode};
use common::{Console, PASSWORD, Reply, add_user, admin};
use http_body_util::BodyExt;
use proteodesk_management::vault::{Keyring, new_key};
use proteodesk_management::{accounts, keep_secrets, router, totp};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const CODES: &str = "/session/code";

/// A browser of a service that has a key for secrets.
fn console(pool: &PgPool) -> Console {
    let app = keep_secrets(router(pool.clone()), Keyring::parse(&new_key().unwrap()).unwrap());
    let app = app.layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 4000))));
    Console { app, cookie: None, csrf: None }
}

async fn root(pool: &PgPool) -> Console {
    admin(pool).await;
    console(pool).signed_in("root", PASSWORD).await
}

/// Reads the text of the key as an authenticator app does (RFC 4648).
fn decode(text: &str) -> Vec<u8> {
    let mut bits = String::new();
    for letter in text.bytes() {
        let value = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".iter().position(|&other| other == letter).unwrap();
        bits += &format!("{value:05b}");
    }
    let (bytes, _) = bits.as_bytes().as_chunks::<8>();
    bytes
        .iter()
        .map(|byte| u8::from_str_radix(std::str::from_utf8(byte).unwrap(), 2).unwrap())
        .collect()
}

/// The code some time steps away from now. A code works once, so a test takes a new one for each use.
fn code(key: &str, steps: i64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    totp::code(&decode(key), i64::try_from(now).unwrap() / totp::STEP_SECONDS + steps)
}

/// Lets a test use the same time step again.
async fn forget_step(pool: &PgPool) {
    sqlx::query("UPDATE users SET totp_step = 0").execute(pool).await.unwrap();
}

/// Sets up a second factor and returns its key and the recovery codes.
async fn set_up(pool: &PgPool, browser: &Console) -> (String, Vec<String>) {
    let started = browser.post("/me/second-factor", json!({ "password": PASSWORD })).await;
    assert_eq!(started.status, StatusCode::OK, "{}", started.body);
    let key = started.body["key"].as_str().unwrap().to_owned();
    let done = browser.post("/me/second-factor/confirm", json!({ "code": code(&key, 0) })).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.body);
    forget_step(pool).await;
    let codes = done.body["recovery_codes"].as_array().unwrap();
    (key, codes.iter().map(|code| code.as_str().unwrap().to_owned()).collect())
}

/// Signs in with the password and returns the reference of the further step.
async fn begin(browser: &Console, username: &str) -> String {
    let reply = browser.sign_in(username, PASSWORD).await;
    assert_eq!((reply.status, &reply.body["step"]), (StatusCode::OK, &json!("code")), "{}", reply.body);
    assert!(reply.cookie.is_none(), "the password alone opens nothing");
    reply.body["reference"].as_str().unwrap().to_owned()
}

async fn finish(browser: &Console, reference: &str, code: &str) -> Reply {
    browser.post(CODES, json!({ "reference": reference, "code": code })).await
}

/// Sends a request of the stock client.
async fn client(browser: &Console, path: &str, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut request = Request::post(format!("/api/{path}"));
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = browser.app.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn first_step(username: &str) -> Value {
    json!({ "username": username, "password": PASSWORD, "id": "123456789", "uuid": "dXVpZA==", "autoLogin": true, "type": "account" })
}

fn second_step(username: &str, secret: &Value, code: &str) -> Value {
    json!({ "username": username, "id": "123456789", "uuid": "dXVpZA==", "autoLogin": true, "type": "email_code",
            "verificationCode": code, "tfaCode": code, "secret": secret })
}

async fn require(browser: &Console, who: &str) -> StatusCode {
    browser.call(Method::PUT, "/sign-in-settings", json!({ "second_factor": who })).await.status
}

// Set-up

#[sqlx::test]
async fn setting_up_ends_the_other_sessions_and_asks_for_a_code_from_then_on(pool: PgPool) {
    let root = root(&pool).await;
    let other = console(&pool).signed_in("root", PASSWORD).await;
    let before = root.get("/me").await.body;
    assert_eq!((&before["second_factor"], &before["recovery_codes"]), (&json!(false), &json!(0)));
    let (key, recovery) = set_up(&pool, &root).await;
    assert_eq!(recovery.len(), 10);
    let after = root.get("/me").await.body;
    assert_eq!((&after["second_factor"], &after["recovery_codes"]), (&json!(true), &json!(10)));
    assert_eq!(other.get("/me").await.status, StatusCode::UNAUTHORIZED);
    let reference = begin(&root, "root").await;
    let reply = finish(&root, &reference, &code(&key, 0)).await;
    assert_eq!((reply.status, reply.cookie.is_some()), (StatusCode::OK, true));
    assert!(reply.body["csrf_token"].is_string());
}

#[sqlx::test]
async fn setting_up_needs_the_password_and_a_right_code(pool: PgPool) {
    let root = root(&pool).await;
    let wrong = root.post("/me/second-factor", json!({ "password": "not the password" })).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    assert_eq!(
        root.post("/me/second-factor/confirm", json!({ "code": "000000" })).await.status,
        StatusCode::CONFLICT
    );
    let started = root.post("/me/second-factor", json!({ "password": PASSWORD })).await.body;
    let key = started["key"].as_str().unwrap();
    assert_eq!(started["uri"], format!("otpauth://totp/ProteoDesk:root?secret={key}&issuer=ProteoDesk"));
    assert_eq!(decode(key).len(), 20);
    let refused = root.post("/me/second-factor/confirm", json!({ "code": code(key, 5) })).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(root.get("/me").await.body["second_factor"], false);
    root.signed_in("root", PASSWORD).await;
}

/// An unfinished change must not touch the factor in use.
#[sqlx::test]
async fn a_new_key_counts_only_after_its_code(pool: PgPool) {
    let root = root(&pool).await;
    let (old, _) = set_up(&pool, &root).await;
    let started = root.post("/me/second-factor", json!({ "password": PASSWORD })).await.body;
    let new = started["key"].as_str().unwrap();
    let reference = begin(&root, "root").await;
    assert_eq!(finish(&root, &reference, &code(new, 0)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(finish(&root, &reference, &code(&old, 0)).await.status, StatusCode::OK);
    let done = root.post("/me/second-factor/confirm", json!({ "code": code(new, 1) })).await;
    assert_eq!(done.status, StatusCode::OK);
    forget_step(&pool).await;
    let reference = begin(&root, "root").await;
    assert_eq!(finish(&root, &reference, &code(&old, 0)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(finish(&root, &reference, &code(new, 0)).await.status, StatusCode::OK);
}

#[sqlx::test]
async fn without_a_key_for_secrets_nothing_can_be_set_up_and_nothing_is_skipped(pool: PgPool) {
    let without = admin(&pool).await;
    assert_eq!(without.get("/me").await.body["available"], false);
    assert_eq!(
        without.post("/me/second-factor", json!({ "password": PASSWORD })).await.status,
        StatusCode::CONFLICT
    );
    let root = root_again(&pool).await;
    assert_eq!(root.get("/me").await.body["available"], true);
    let (key, recovery) = set_up(&pool, &root).await;
    let reference = begin(&without, "root").await;
    let reply = finish(&without, &reference, &code(&key, 0)).await;
    assert_eq!((reply.status, reply.cookie), (StatusCode::CONFLICT, None));
    assert_eq!(
        finish(&without, &reference, &recovery[0]).await.status,
        StatusCode::OK,
        "recovery codes need no key"
    );
}

async fn root_again(pool: &PgPool) -> Console {
    console(pool).signed_in("root", PASSWORD).await
}

#[sqlx::test]
async fn secrets_are_not_readable_in_the_database_or_the_audit_log(pool: PgPool) {
    let root = root(&pool).await;
    let (key, recovery) = set_up(&pool, &root).await;
    let reference = begin(&root, "root").await;
    finish(&root, &reference, "000000").await;
    let used = code(&key, 0);
    finish(&root, &reference, &used).await;
    let audit: String = sqlx::query_scalar("SELECT string_agg(action || changes::text, ' ' ORDER BY id) FROM audit_events")
        .fetch_one(&pool)
        .await
        .unwrap();
    for action in ["user.second_factor_set", "session.refused"] {
        assert!(audit.contains(action), "{action} is missing in {audit}");
    }
    let raw: Vec<Vec<u8>> = sqlx::query_scalar("SELECT sealed FROM sealed_secrets").fetch_all(&pool).await.unwrap();
    assert_eq!(raw.len(), 1, "the unfinished key is gone");
    assert!(raw.iter().all(|value| !value.windows(20).any(|part| part == decode(&key))));
    let hashes: String = sqlx::query_scalar(
        "SELECT concat((SELECT string_agg(encode(code_hash, 'escape'), ' ') FROM recovery_codes), (SELECT string_agg(encode(reference_hash, 'escape'), ' ') FROM sign_in_steps))",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for secret in [&key, &recovery[0], &reference, &used] {
        assert!(!audit.contains(secret.as_str()) && !hashes.contains(secret.as_str()));
    }
}

// The further step

#[sqlx::test]
async fn a_code_works_once(pool: PgPool) {
    let root = root(&pool).await;
    let (key, _) = set_up(&pool, &root).await;
    let (first, second) = (begin(&root, "root").await, begin(&root, "root").await);
    let same = code(&key, 0);
    let (a, b) = tokio::join!(finish(&root, &first, &same), finish(&root, &second, &same));
    let mut statuses = [a.status.as_u16(), b.status.as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 401], "the same code twice at the same time");
    // An older code that was not used yet is refused too.
    let third = begin(&root, "root").await;
    assert_eq!(finish(&root, &third, &code(&key, -1)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(finish(&root, &third, &code(&key, 1)).await.status, StatusCode::OK);
    forget_step(&pool).await;
    assert_eq!(finish(&root, &third, &code(&key, 0)).await.status, StatusCode::UNAUTHORIZED, "a finished step");
}

#[sqlx::test]
async fn only_codes_close_to_now_are_accepted(pool: PgPool) {
    let root = root(&pool).await;
    let (key, _) = set_up(&pool, &root).await;
    let reference = begin(&root, "root").await;
    // Three steps away, so that a step that passes during the test changes nothing.
    for steps in [-3, 3] {
        assert_eq!(finish(&root, &reference, &code(&key, steps)).await.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(finish(&root, &reference, &code(&key, -1)).await.status, StatusCode::OK);
}

#[sqlx::test]
async fn a_step_takes_five_codes_and_five_minutes(pool: PgPool) {
    let root = root(&pool).await;
    let (key, _) = set_up(&pool, &root).await;
    let reference = begin(&root, "root").await;
    for _ in 0..5 {
        assert_eq!(finish(&root, &reference, "000000").await.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(finish(&root, &reference, &code(&key, 0)).await.status, StatusCode::UNAUTHORIZED);
    let reference = begin(&root, "root").await;
    let minutes: f64 = sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM max(expires_at) - now()) / 60)::float8 FROM sign_in_steps")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!((4.5..=5.0).contains(&minutes), "{minutes}");
    sqlx::query("UPDATE sign_in_steps SET expires_at = now()").execute(&pool).await.unwrap();
    assert_eq!(finish(&root, &reference, &code(&key, 0)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(finish(&root, "unknown", &code(&key, 0)).await.status, StatusCode::UNAUTHORIZED);
}

/// Someone who knows the password must not get endless codes by starting again, also not from other addresses.
#[sqlx::test]
async fn wrong_codes_are_limited_for_the_account(pool: PgPool) {
    let root = root(&pool).await;
    let (key, _) = set_up(&pool, &root).await;
    for _ in 0..2 {
        let reference = begin(&root, "root").await;
        for _ in 0..5 {
            assert_eq!(finish(&root, &reference, "000000").await.status, StatusCode::UNAUTHORIZED);
        }
    }
    let elsewhere = Console {
        app: root.app.clone().layer(MockConnectInfo(SocketAddr::from(([198, 51, 100, 7], 1)))),
        cookie: None,
        csrf: None,
    };
    let reference = begin(&elsewhere, "root").await;
    let reply = finish(&elsewhere, &reference, &code(&key, 0)).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
}

#[sqlx::test]
async fn a_step_belongs_to_one_account_and_one_kind_of_session(pool: PgPool) {
    let root = root(&pool).await;
    add_user(&root, "bob").await;
    let bob = console_of(&root, "bob").await;
    let (root_key, _) = set_up(&pool, &root).await;
    let (bob_key, _) = set_up(&pool, &bob).await;
    let reference = begin(&root, "root").await;
    assert_eq!(finish(&root, &reference, &code(&bob_key, 0)).await.status, StatusCode::UNAUTHORIZED);
    let (status, _) = client(&root, "login", None, second_step("root", &json!(reference), &code(&root_key, 0))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "a console step in the client");
    let (_, body) = client(&root, "login", None, first_step("root")).await;
    let reply = finish(&root, body["secret"].as_str().unwrap(), &code(&root_key, 0)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "a client step in the console");
}

/// Another account in the same service.
async fn console_of(browser: &Console, username: &str) -> Console {
    browser.signed_in(username, PASSWORD).await
}

#[sqlx::test]
async fn a_wrong_password_shows_nothing_about_the_second_factor(pool: PgPool) {
    let root = root(&pool).await;
    add_user(&root, "bob").await;
    set_up(&pool, &root).await;
    let with = root.sign_in("root", "wrong password").await;
    let without = root.sign_in("bob", "wrong password").await;
    assert_eq!((with.status, with.body), (without.status, without.body));
}

#[sqlx::test]
async fn an_open_step_ends_with_the_account_or_the_password(pool: PgPool) {
    let root = root(&pool).await;
    let id = add_user(&root, "bob").await;
    let bob = console_of(&root, "bob").await;
    let (key, _) = set_up(&pool, &bob).await;
    let reference = begin(&bob, "bob").await;
    let path = format!("/users/{id}");
    for disabled in [true, false] {
        root.call(Method::PATCH, &path, json!({ "disabled": disabled })).await;
    }
    assert_eq!(finish(&bob, &reference, &code(&key, 0)).await.status, StatusCode::UNAUTHORIZED);
}

/// The account changes between the check of the password and the next step of the sign-in.
async fn during<T>(pool: &PgPool, change: &'static str, request: impl Future<Output = T>) -> T {
    let mut parallel = pool.begin().await.unwrap();
    sqlx::query(change).execute(&mut *parallel).await.unwrap();
    let release = async {
        let waiting = "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock')";
        while !sqlx::query_scalar::<_, bool>(waiting).fetch_one(pool).await.unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        sqlx::query("DELETE FROM sign_in_steps").execute(&mut *parallel).await.unwrap();
        parallel.commit().await.unwrap();
    };
    tokio::join!(request, release).0
}

#[sqlx::test]
async fn a_change_during_the_sign_in_wins(pool: PgPool) {
    let root = root(&pool).await;
    let set_up_meanwhile = during(&pool, "UPDATE users SET totp_since = now()", root.sign_in("root", PASSWORD)).await;
    assert_eq!(set_up_meanwhile.status, StatusCode::UNAUTHORIZED, "a session without the new factor");
    let recovered_meanwhile = during(&pool, "UPDATE users SET password_hash = 'replaced'", root.sign_in("root", PASSWORD)).await;
    assert_eq!(recovered_meanwhile.status, StatusCode::UNAUTHORIZED, "a step with the old password");
}

#[sqlx::test]
async fn a_change_while_the_code_is_checked_wins(pool: PgPool) {
    let root = root(&pool).await;
    let (key, _) = set_up(&pool, &root).await;
    let reference = begin(&root, "root").await;
    let code = code(&key, 1);
    let reply = during(&pool, "UPDATE users SET password_hash = 'replaced'", finish(&root, &reference, &code)).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
}

// Recovery codes

#[sqlx::test]
async fn a_recovery_code_replaces_the_app_once_and_only_in_the_console(pool: PgPool) {
    let root = root(&pool).await;
    let (_, recovery) = set_up(&pool, &root).await;
    let (_, body) = client(&root, "login", None, first_step("root")).await;
    let (status, _) = client(&root, "login", None, second_step("root", &body["secret"], &recovery[0])).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let reference = begin(&root, "root").await;
    let typed = format!(" {} ", recovery[0].to_uppercase().replace('-', " "));
    assert_eq!(finish(&root, &reference, &typed).await.status, StatusCode::OK);
    let reference = begin(&root, "root").await;
    assert_eq!(finish(&root, &reference, &recovery[0]).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(finish(&root, &reference, &recovery[1]).await.status, StatusCode::OK);
    assert_eq!(root.get("/me").await.body["recovery_codes"], 8);
}

#[sqlx::test]
async fn a_recovery_code_of_another_account_is_refused_and_stays(pool: PgPool) {
    let root = root(&pool).await;
    add_user(&root, "bob").await;
    let bob = console_of(&root, "bob").await;
    set_up(&pool, &root).await;
    let (_, recovery) = set_up(&pool, &bob).await;
    let reference = begin(&root, "root").await;
    assert_eq!(finish(&root, &reference, &recovery[0]).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(bob.get("/me").await.body["recovery_codes"], 10);
}

#[sqlx::test]
async fn new_recovery_codes_replace_the_old_ones(pool: PgPool) {
    let root = root(&pool).await;
    let request = |password: &'static str| root.post("/me/recovery-codes", json!({ "password": password }));
    assert_eq!(request(PASSWORD).await.status, StatusCode::CONFLICT, "no second factor yet");
    let (_, old) = set_up(&pool, &root).await;
    assert_eq!(request("wrong password").await.status, StatusCode::FORBIDDEN);
    let new = request(PASSWORD).await.body["recovery_codes"][0].as_str().unwrap().to_owned();
    let reference = begin(&root, "root").await;
    assert_eq!(finish(&root, &reference, &old[0]).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(finish(&root, &reference, &new).await.status, StatusCode::OK);
}

// Removing

#[sqlx::test]
async fn removing_needs_the_password_and_ends_the_other_sessions(pool: PgPool) {
    let root = root(&pool).await;
    let (key, _) = set_up(&pool, &root).await;
    let reference = begin(&root, "root").await;
    let open = begin(&root, "root").await;
    let other = finish(&root, &reference, &code(&key, 0)).await;
    let other = Console {
        app: root.app.clone(),
        cookie: other.cookie.map(|cookie| cookie.split(';').next().unwrap().to_owned()),
        csrf: None,
    };
    assert_eq!(other.get("/me").await.status, StatusCode::OK);
    let remove = |password: &'static str| root.call(Method::DELETE, "/me/second-factor", json!({ "password": password }));
    assert_eq!(remove("wrong password").await.status, StatusCode::FORBIDDEN);
    assert_eq!(remove(PASSWORD).await.status, StatusCode::NO_CONTENT);
    assert_eq!(other.get("/me").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(finish(&root, &open, &code(&key, 1)).await.status, StatusCode::UNAUTHORIZED);
    root.signed_in("root", PASSWORD).await;
    let left: i64 = sqlx::query_scalar("SELECT (SELECT count(*) FROM sealed_secrets) + (SELECT count(*) FROM recovery_codes)")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test]
async fn a_global_administrator_resets_the_factor_of_someone_else(pool: PgPool) {
    let root = root(&pool).await;
    let id = add_user(&root, "bob").await;
    let bob = console_of(&root, "bob").await;
    set_up(&pool, &bob).await;
    let listed = root.get("/users").await.body;
    let factor = |name: &str| listed["items"].as_array().unwrap().iter().find(|user| user["username"] == name).unwrap()["second_factor"].clone();
    assert_eq!((factor("bob"), factor("root")), (json!(true), json!(false)));
    let path = format!("/users/{id}/second-factor");
    assert_eq!(bob.call(Method::DELETE, &path, Value::Null).await.status, StatusCode::FORBIDDEN);
    assert_eq!(root.call(Method::DELETE, &path, Value::Null).await.status, StatusCode::NO_CONTENT);
    assert_eq!(
        root.call(Method::DELETE, &path, Value::Null).await.status,
        StatusCode::CONFLICT,
        "nothing to reset"
    );
    assert_eq!(bob.get("/me").await.status, StatusCode::UNAUTHORIZED);
    console_of(&root, "bob").await;
    // The own factor needs the password, which only My account asks for.
    set_up(&pool, &root).await;
    let own = root.get("/me").await.body["id"].as_str().unwrap().to_owned();
    let reply = root.call(Method::DELETE, &format!("/users/{own}/second-factor"), Value::Null).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
}

#[sqlx::test]
async fn recovery_on_the_server_removes_the_factor(pool: PgPool) {
    let root = root(&pool).await;
    let (key, _) = set_up(&pool, &root).await;
    let open = begin(&root, "root").await;
    let recovery = accounts::issue_recovery_code(&pool, "root").await.unwrap();
    let accept = json!({ "code": recovery, "password": PASSWORD });
    assert_eq!(root.post("/invites/accept", accept).await.status, StatusCode::NO_CONTENT);
    assert_eq!(finish(&root, &open, &code(&key, 0)).await.status, StatusCode::UNAUTHORIZED);
    root.signed_in("root", PASSWORD).await;
}

// Ordinary accounts

#[sqlx::test]
async fn ordinary_accounts_reach_only_their_own_page(pool: PgPool) {
    let root = root(&pool).await;
    let id = add_user(&root, "bob").await;
    let bob = console_of(&root, "bob").await;
    let session = bob.get("/session").await.body;
    assert_eq!((&session["administrator"], &session["user"]["username"]), (&json!(false), &json!("bob")));
    assert_eq!(root.get("/session").await.body["administrator"], true);
    assert_eq!(bob.get("/me").await.body["username"], "bob");
    let paths = [
        "/users",
        "/user-groups",
        "/device-groups",
        "/devices",
        "/connections",
        "/audit",
        "/control-roles",
        "/strategies",
        "/address-books",
        "/tokens",
        "/sign-in-settings",
    ];
    for path in paths {
        assert_eq!(bob.get(path).await.status, StatusCode::FORBIDDEN, "{path}");
    }
    for path in [format!("/users/{id}/sessions"), format!("/users/{id}/second-factor")] {
        assert_eq!(bob.call(Method::DELETE, &path, Value::Null).await.status, StatusCode::FORBIDDEN, "{path}");
    }
    let without_csrf = Console { csrf: None, ..bob.clone() };
    assert_eq!(
        without_csrf.post("/me/second-factor", json!({ "password": PASSWORD })).await.status,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test]
async fn an_account_sees_and_ends_only_its_own_sessions(pool: PgPool) {
    let root = root(&pool).await;
    add_user(&root, "bob").await;
    let bob = console_of(&root, "bob").await;
    let (_, signed_in) = client(&bob, "login", None, first_step("bob")).await;
    let token = signed_in["access_token"].as_str().unwrap();
    let listed = bob.get("/me/sessions").await.body;
    let sessions = listed["items"].as_array().unwrap();
    let kinds: Vec<_> = sessions
        .iter()
        .map(|session| (session["kind"].as_str().unwrap(), session["current"].as_bool().unwrap()))
        .collect();
    assert_eq!(kinds, [("client", false), ("console", true)]);
    assert!(!listed.to_string().contains(token));
    let path = |session: &Value| format!("/me/sessions/{}", session["id"].as_str().unwrap());
    assert_eq!(root.call(Method::DELETE, &path(&sessions[0]), Value::Null).await.status, StatusCode::NOT_FOUND);
    assert_eq!(client(&bob, "currentUser", Some(token), json!({})).await.0, StatusCode::OK);
    assert_eq!(bob.call(Method::DELETE, &path(&sessions[0]), Value::Null).await.status, StatusCode::NO_CONTENT);
    assert_eq!(client(&bob, "currentUser", Some(token), json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(bob.get("/me").await.status, StatusCode::OK);
}

// Who needs it

#[sqlx::test]
async fn a_rule_for_everyone_leaves_only_the_own_page_until_the_factor_is_set_up(pool: PgPool) {
    let root = root(&pool).await;
    add_user(&root, "bob").await;
    let bob = console_of(&root, "bob").await;
    let (_, signed_in) = client(&bob, "login", None, first_step("bob")).await;
    let token = signed_in["access_token"].as_str().unwrap();
    assert_eq!(require(&root, "everyone").await, StatusCode::CONFLICT, "the administrator has none");
    set_up(&pool, &root).await;
    assert_eq!(require(&root, "sometimes").await, StatusCode::BAD_REQUEST);
    assert_eq!(require(&root, "everyone").await, StatusCode::NO_CONTENT);
    assert_eq!(root.get("/sign-in-settings").await.body, json!({ "second_factor": "everyone" }));
    assert_eq!(root.get("/users").await.status, StatusCode::OK);
    assert_eq!(bob.get("/me").await.status, StatusCode::UNAUTHORIZED, "sessions without it have ended");
    assert_eq!(client(&bob, "currentUser", Some(token), json!({})).await.0, StatusCode::UNAUTHORIZED);
    let (status, body) = client(&bob, "login", None, first_step("bob")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body["error"].as_str().unwrap().contains("second factor"));

    let bob = console_of(&root, "bob").await;
    assert_eq!(bob.get("/me").await.body["required"], true);
    let (key, _) = set_up(&pool, &bob).await;
    let remove = bob.call(Method::DELETE, "/me/second-factor", json!({ "password": PASSWORD })).await;
    assert_eq!(remove.status, StatusCode::CONFLICT, "it is required");
    let (status, body) = client(&bob, "login", None, first_step("bob")).await;
    assert_eq!(
        (status, &body["type"], &body["tfa_type"]),
        (StatusCode::OK, &json!("email_check"), &json!("tfa_check"))
    );
    assert_eq!(body["user"]["name"], "bob");
    assert!(body.get("access_token").is_none());
    let (status, body) = client(&bob, "login", None, second_step("bob", &body["secret"], &code(&key, 0))).await;
    assert_eq!((status, &body["type"]), (StatusCode::OK, &json!("access_token")));
    let token = body["access_token"].as_str().unwrap();
    assert_eq!(client(&bob, "currentUser", Some(token), json!({})).await.0, StatusCode::OK);
}

#[sqlx::test]
async fn a_rule_for_administrators_counts_from_the_moment_someone_becomes_one(pool: PgPool) {
    let root = root(&pool).await;
    let id = add_user(&root, "bob").await;
    set_up(&pool, &root).await;
    assert_eq!(require(&root, "administrators").await, StatusCode::NO_CONTENT);
    let (_, signed_in) = client(&root, "login", None, first_step("bob")).await;
    let token = signed_in["access_token"].as_str().unwrap().to_owned();
    let bob = console_of(&root, "bob").await;
    let group = root.post("/user-groups", json!({ "name": "Support" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rights = json!({ "rights": ["view_members"] });
    let granted = root.call(Method::PUT, &format!("/user-groups/{group}/rights/{id}"), rights).await;
    assert!(granted.status.is_success(), "{}", granted.body);
    let refused = bob.get("/users").await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(refused.body["error"].as_str().unwrap().contains("second factor"));
    assert_eq!(client(&bob, "currentUser", Some(&token), json!({})).await.0, StatusCode::UNAUTHORIZED);
    set_up(&pool, &bob).await;
    assert_eq!(bob.get("/users").await.status, StatusCode::OK);
}
