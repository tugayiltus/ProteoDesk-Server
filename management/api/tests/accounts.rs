mod common;

use axum::http::{Method, StatusCode};
use common::{Console, PASSWORD, add_user, admin};
use proteodesk_management::accounts;
use serde_json::{Value, json};
use sqlx::PgPool;

// Setup

#[sqlx::test]
async fn setup_code_works_once(pool: PgPool) {
    let console = Console::new(&pool);
    let code = accounts::issue_setup_code(&pool).await.unwrap();
    assert_eq!(console.get("/setup").await.body, json!({ "required": true }));
    let body = |name: &str| json!({ "code": code, "username": name, "password": PASSWORD });
    assert_eq!(console.post("/setup", body("root")).await.status, StatusCode::CREATED);
    assert_eq!(console.post("/setup", body("second")).await.status, StatusCode::FORBIDDEN);
    assert_eq!(console.get("/setup").await.body, json!({ "required": false }));
    assert!(accounts::issue_setup_code(&pool).await.is_err());
    let used: bool = sqlx::query_scalar("SELECT used_at IS NOT NULL FROM one_time_codes")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(used, "the code itself is used up, not only hidden by the existing administrator");
    console.signed_in("root", PASSWORD).await;
}

#[sqlx::test]
async fn parallel_setup_creates_one_admin(pool: PgPool) {
    let console = Console::new(&pool);
    let code = accounts::issue_setup_code(&pool).await.unwrap();
    let try_setup = |name: &'static str| console.post("/setup", json!({ "code": code, "username": name, "password": PASSWORD }));
    let (a, b) = tokio::join!(try_setup("one"), try_setup("two"));
    let mut statuses = [a.status.as_u16(), b.status.as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [201, 403]);
}

#[sqlx::test]
async fn setup_rejects_wrong_expired_and_replaced_codes(pool: PgPool) {
    let console = Console::new(&pool);
    let attempt = |code: String| console.post("/setup", json!({ "code": code, "username": "root", "password": PASSWORD }));
    let replaced = accounts::issue_setup_code(&pool).await.unwrap();
    let expired = accounts::issue_setup_code(&pool).await.unwrap();
    assert_eq!(attempt("wrong".into()).await.status, StatusCode::FORBIDDEN);
    assert_eq!(attempt(replaced).await.status, StatusCode::FORBIDDEN);
    sqlx::query("UPDATE one_time_codes SET expires_at = now() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(attempt(expired).await.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn weak_input_does_not_use_up_the_code(pool: PgPool) {
    let console = Console::new(&pool);
    let code = accounts::issue_setup_code(&pool).await.unwrap();
    for (name, password) in [("root", "short"), ("bad name", PASSWORD), ("", PASSWORD)] {
        let reply = console.post("/setup", json!({ "code": code, "username": name, "password": password })).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{name:?}");
        assert!(reply.body["error"].is_string());
    }
    let reply = console.post("/setup", json!({ "code": code, "username": "root", "password": PASSWORD })).await;
    assert_eq!(reply.status, StatusCode::CREATED);
}

// Sessions

#[sqlx::test]
async fn cookie_is_protected_and_secrets_are_hashed(pool: PgPool) {
    let root = admin(&pool).await;
    let reply = root.sign_in("ROOT", PASSWORD).await;
    let cookie = reply.cookie.unwrap();
    for part in ["__Host-", "HttpOnly", "Secure", "SameSite=Strict", "Path=/"] {
        assert!(cookie.contains(part), "{part} missing");
    }
    let token = cookie.split(['=', ';']).nth(1).unwrap().to_owned();
    assert!(!reply.body.to_string().contains(&token));
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE token_hash = convert_to($1, 'UTF8')")
        .bind(&token)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, 0);
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM users").fetch_one(&pool).await.unwrap();
    assert!(hash.starts_with("$argon2id$"));
}

#[sqlx::test]
async fn wrong_password_unknown_user_and_disabled_user_look_the_same(pool: PgPool) {
    let root = admin(&pool).await;
    let id = add_user(&root, "dora").await;
    root.call(Method::PATCH, &format!("/users/{id}"), json!({ "disabled": true })).await;
    let console = Console::new(&pool);
    let replies = [
        console.sign_in("root", "wrong password").await,
        console.sign_in("nobody", PASSWORD).await,
        console.sign_in("dora", PASSWORD).await,
    ];
    for reply in &replies {
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        assert_eq!(reply.body, replies[0].body);
        assert!(reply.cookie.is_none());
    }
}

#[sqlx::test]
async fn impossible_user_names_are_refused_like_unknown_ones(pool: PgPool) {
    let console = Console::new(&pool);
    for name in ["nul\0name", "", "two words"] {
        assert_eq!(console.sign_in(name, PASSWORD).await.status, StatusCode::UNAUTHORIZED, "{name:?}");
    }
}

#[sqlx::test]
async fn sign_in_removes_expired_sessions(pool: PgPool) {
    let root = admin(&pool).await;
    sqlx::query("UPDATE sessions SET expires_at = now() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    root.signed_in("root", PASSWORD).await;
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions").fetch_one(&pool).await.unwrap();
    assert_eq!(left, 1);
}

#[sqlx::test]
async fn protected_routes_need_a_live_session(pool: PgPool) {
    let root = admin(&pool).await;
    let anonymous = Console::new(&pool);
    for path in ["/session", "/users", "/audit"] {
        assert_eq!(anonymous.get(path).await.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(root.get(path).await.status, StatusCode::OK, "{path}");
    }
    sqlx::query("UPDATE sessions SET expires_at = now() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(root.get("/users").await.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn client_token_does_not_open_the_console(pool: PgPool) {
    let root = admin(&pool).await;
    sqlx::query("UPDATE sessions SET kind = 'client'").execute(&pool).await.unwrap();
    assert_eq!(root.get("/users").await.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn changes_need_the_csrf_token(pool: PgPool) {
    let root = admin(&pool).await;
    let other = root.signed_in("root", PASSWORD).await;
    for csrf in [None, Some("wrong".to_owned()), other.csrf] {
        let forged = Console { csrf, ..root.clone() };
        assert_eq!(
            forged.post("/users", json!({ "username": "eve", "password": PASSWORD })).await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(forged.call(Method::DELETE, "/session", Value::Null).await.status, StatusCode::FORBIDDEN);
    }
    let restored = root.get("/session").await;
    assert_eq!(restored.body["csrf_token"].as_str(), root.csrf.as_deref());
    assert_eq!(restored.body["user"]["username"], "root");
}

#[sqlx::test]
async fn sign_out_ends_only_this_session(pool: PgPool) {
    let first = admin(&pool).await;
    let second = first.signed_in("root", PASSWORD).await;
    assert_eq!(first.call(Method::DELETE, "/session", Value::Null).await.status, StatusCode::NO_CONTENT);
    assert_eq!(first.get("/session").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(second.get("/session").await.status, StatusCode::OK);
}

#[sqlx::test]
async fn repeated_failures_are_slowed_down_per_account_and_address(pool: PgPool) {
    let root = admin(&pool).await;
    add_user(&root, "bob").await;
    let console = Console::new(&pool);
    for _ in 0..10 {
        assert_eq!(console.sign_in("root", "wrong password").await.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(console.sign_in("root", PASSWORD).await.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(console.sign_in("bob", PASSWORD).await.status, StatusCode::OK, "other accounts still work");
    sqlx::query("UPDATE login_failures SET at = now() - interval '16 minutes'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(console.sign_in("root", PASSWORD).await.status, StatusCode::OK);
}

// Accounts

#[sqlx::test]
async fn only_admins_use_the_administration(pool: PgPool) {
    let root = admin(&pool).await;
    add_user(&root, "bob").await;
    let bob = root.signed_in("bob", PASSWORD).await;
    assert_eq!(bob.get("/users").await.status, StatusCode::FORBIDDEN);
    // An administrator who loses the role loses access at once.
    sqlx::query("UPDATE users SET is_admin = false").execute(&pool).await.unwrap();
    assert_eq!(root.get("/users").await.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn invitation_sets_the_password_once(pool: PgPool) {
    let root = admin(&pool).await;
    let invited = root
        .post("/users", json!({ "username": "Carol", "display_name": "Carol C", "is_admin": true }))
        .await;
    assert_eq!(invited.status, StatusCode::CREATED);
    assert_eq!(invited.body["username"], "carol");
    let code = invited.body["invite_code"].as_str().unwrap();
    let console = Console::new(&pool);
    assert_eq!(console.sign_in("carol", "").await.status, StatusCode::UNAUTHORIZED);
    let accept = || console.post("/invites/accept", json!({ "code": code, "password": PASSWORD }));
    assert_eq!(accept().await.status, StatusCode::NO_CONTENT);
    assert_eq!(accept().await.status, StatusCode::FORBIDDEN);
    console.signed_in("carol", PASSWORD).await;
}

#[sqlx::test]
async fn invitation_of_a_disabled_user_is_refused(pool: PgPool) {
    let root = admin(&pool).await;
    let invited = root.post("/users", json!({ "username": "carol" })).await.body;
    root.call(
        Method::PATCH,
        &format!("/users/{}", invited["id"].as_str().unwrap()),
        json!({ "disabled": true }),
    )
    .await;
    let reply = root
        .post("/invites/accept", json!({ "code": invited["invite_code"], "password": PASSWORD }))
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn setup_code_and_invite_code_are_not_interchangeable(pool: PgPool) {
    let console = Console::new(&pool);
    let code = accounts::issue_setup_code(&pool).await.unwrap();
    let reply = console.post("/invites/accept", json!({ "code": code, "password": PASSWORD })).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn disabling_ends_sessions_and_enabling_does_not_restore_them(pool: PgPool) {
    let root = admin(&pool).await;
    let created = root.post("/users", json!({ "username": "ann", "password": PASSWORD, "is_admin": true })).await;
    let path = format!("/users/{}", created.body["id"].as_str().unwrap());
    let ann = root.signed_in("ann", PASSWORD).await;
    assert_eq!(root.call(Method::PATCH, &path, json!({ "disabled": true })).await.body["disabled"], true);
    assert_eq!(ann.get("/session").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(root.call(Method::PATCH, &path, json!({ "disabled": false })).await.body["disabled"], false);
    assert_eq!(ann.get("/session").await.status, StatusCode::UNAUTHORIZED);
    ann.signed_in("ann", PASSWORD).await;
}

#[sqlx::test]
async fn forced_sign_out_ends_every_session_of_the_user(pool: PgPool) {
    let root = admin(&pool).await;
    let created = root.post("/users", json!({ "username": "ann", "password": PASSWORD, "is_admin": true })).await;
    let (one, two) = (root.signed_in("ann", PASSWORD).await, root.signed_in("ann", PASSWORD).await);
    let path = format!("/users/{}/sessions", created.body["id"].as_str().unwrap());
    assert_eq!(root.call(Method::DELETE, &path, Value::Null).await.status, StatusCode::NO_CONTENT);
    assert_eq!(one.get("/session").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(two.get("/session").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(root.get("/session").await.status, StatusCode::OK);
}

#[sqlx::test]
async fn the_only_admin_cannot_be_disabled(pool: PgPool) {
    let root = admin(&pool).await;
    let id = root.get("/session").await.body["user"]["id"].as_str().unwrap().to_owned();
    let reply = root.call(Method::PATCH, &format!("/users/{id}"), json!({ "disabled": true })).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(root.get("/session").await.status, StatusCode::OK);
}

#[sqlx::test]
async fn an_active_admin_always_remains(pool: PgPool) {
    let root = admin(&pool).await;
    let ann_id = root
        .post("/users", json!({ "username": "ann", "password": PASSWORD, "is_admin": true }))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let ann = root.signed_in("ann", PASSWORD).await;
    let root_id = root.get("/session").await.body["user"]["id"].as_str().unwrap().to_owned();
    let (root_path, ann_path) = (format!("/users/{root_id}"), format!("/users/{ann_id}"));
    let (a, b) = tokio::join!(
        root.call(Method::PATCH, &ann_path, json!({ "disabled": true })),
        ann.call(Method::PATCH, &root_path, json!({ "disabled": true }))
    );
    assert_eq!(
        [a.status, b.status].iter().filter(|s| **s == StatusCode::OK).count(),
        1,
        "{} {}",
        a.status,
        b.status
    );
    let active: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE is_admin AND disabled_at IS NULL")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(active, 1);
}

#[sqlx::test]
async fn duplicate_and_missing_users_are_reported(pool: PgPool) {
    let root = admin(&pool).await;
    add_user(&root, "bob").await;
    let again = root.post("/users", json!({ "username": "BOB", "password": PASSWORD })).await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    let missing = "/users/00000000-0000-4000-8000-000000000000";
    assert_eq!(
        root.call(Method::PATCH, missing, json!({ "disabled": true })).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(root.post("/users", json!({ "username": 5 })).await.status, StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn user_list_is_paged_and_has_no_secrets(pool: PgPool) {
    let root = admin(&pool).await;
    for name in ["ann", "bob"] {
        root.post("/users", json!({ "username": name })).await;
    }
    let reply = root.get("/users?page=2&page_size=2").await;
    assert_eq!(reply.body["total"], 3);
    assert_eq!(reply.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(reply.body["items"][0]["username"], "root");
    assert!(!root.get("/users").await.body.to_string().contains("argon2"));
    for bad in ["page=0", "page_size=0", "page_size=1001", "page=x"] {
        assert_eq!(root.get(&format!("/users?{bad}")).await.status, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[sqlx::test]
async fn a_new_invitation_replaces_the_old_one(pool: PgPool) {
    let root = admin(&pool).await;
    let first = root.post("/users", json!({ "username": "carol" })).await.body;
    let path = format!("/users/{}/invite", first["id"].as_str().unwrap());
    let second = root.post(&path, Value::Null).await;
    assert_eq!(second.status, StatusCode::OK);
    let accept = |code: Value| root.post("/invites/accept", json!({ "code": code, "password": PASSWORD }));
    assert_eq!(accept(first["invite_code"].clone()).await.status, StatusCode::FORBIDDEN);
    assert_eq!(accept(second.body["invite_code"].clone()).await.status, StatusCode::NO_CONTENT);
    // An active account cannot be taken over with an invitation.
    assert_eq!(root.post(&path, Value::Null).await.status, StatusCode::CONFLICT);
}

// Audit

#[sqlx::test]
async fn audit_shows_actor_scope_time_and_no_secrets(pool: PgPool) {
    let root = admin(&pool).await;
    let bob = add_user(&root, "bob").await;
    let invited = root.post("/users", json!({ "username": "carol" })).await.body;
    root.call(Method::PATCH, &format!("/users/{bob}"), json!({ "display_name": "Bob B", "disabled": true }))
        .await;
    root.sign_in("root", "synthetic guess 1").await;
    root.sign_in("typed-a-secret-here", "synthetic guess 1").await;

    let audit = root.get("/audit").await.body;
    let items = audit["items"].as_array().unwrap();
    let find = |action: &str| items.iter().find(|e| e["action"] == action).unwrap_or_else(|| panic!("{action} missing"));
    let update = find("user.update");
    assert_eq!(
        (&update["actor"], &update["scope"], &update["target"]),
        (&json!("root"), &json!("users"), &json!("bob"))
    );
    assert_eq!(
        update["changes"],
        json!({ "display_name": { "from": "bob", "to": "Bob B" }, "disabled": { "from": false, "to": true } })
    );
    assert!(update["at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(find("setup.complete")["actor"], "root");
    assert_eq!(find("session.refused")["target"], "root");
    // Where the sign-in came from, as in `Console::new`.
    assert_eq!(
        find("session.refused")["changes"],
        json!({ "reason": "wrong password", "address": "192.0.2.1" })
    );
    find("user.create");
    assert_eq!(find("session.create")["changes"], json!({ "kind": "console", "address": "192.0.2.1" }));

    let text = audit.to_string();
    for secret in [
        PASSWORD,
        "synthetic guess 1",
        "typed-a-secret-here",
        "argon2",
        invited["invite_code"].as_str().unwrap(),
    ] {
        assert!(!text.contains(secret), "audit leaks {secret}");
    }
}

#[sqlx::test]
async fn audit_rows_cannot_be_changed(pool: PgPool) {
    admin(&pool).await;
    for statement in ["UPDATE audit_events SET actor_name = 'x'", "DELETE FROM audit_events", "TRUNCATE audit_events"] {
        assert!(sqlx::query(statement).execute(&pool).await.is_err(), "{statement}");
    }
}

#[sqlx::test]
async fn health_needs_the_store(pool: PgPool) {
    let console = Console::new(&pool);
    assert_eq!(console.get("/health").await.status, StatusCode::OK);
    pool.close().await;
    let reply = console.get("/health").await;
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(reply.body, json!({ "error": "Internal error" }));
}

/// Sends one wrong sign-in as seen by the API: from `peer`, with this X-Forwarded-For header.
async fn wrong_sign_in(app: &axum::Router, peer: &str, forwarded: &str) -> StatusCode {
    let peer: std::net::SocketAddr = peer.parse().unwrap();
    let request = axum::http::Request::post("/admin/v1/session")
        .header("content-type", "application/json")
        .header("x-forwarded-for", forwarded)
        .extension(axum::extract::ConnectInfo(peer))
        .body(axum::body::Body::from(r#"{"username":"root","password":"wrong"}"#))
        .unwrap();
    tower::ServiceExt::oneshot(app.clone(), request).await.unwrap().status()
}

#[sqlx::test]
async fn the_attempt_limit_sees_through_the_trusted_proxy_only(pool: PgPool) {
    admin(&pool).await;
    let app = proteodesk_management::behind_proxy(proteodesk_management::router(pool), "192.0.2.1".parse().unwrap());
    // Addresses in front of the last one come from the client and are ignored.
    for n in 0..10 {
        assert_eq!(
            wrong_sign_in(&app, "192.0.2.1:1000", &format!("198.51.100.{n}, 203.0.113.5")).await,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(wrong_sign_in(&app, "192.0.2.1:1000", "203.0.113.5").await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(wrong_sign_in(&app, "192.0.2.1:1000", "203.0.113.6").await, StatusCode::UNAUTHORIZED);
    // Any other peer counts under its own address, whatever it claims.
    for n in 0..10 {
        assert_eq!(
            wrong_sign_in(&app, "198.51.100.9:1000", &format!("203.0.113.{}", n + 20)).await,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(wrong_sign_in(&app, "198.51.100.9:1000", "203.0.113.99").await, StatusCode::TOO_MANY_REQUESTS);
}

#[sqlx::test]
async fn the_audit_log_has_the_address_that_the_trusted_proxy_reports(pool: PgPool) {
    admin(&pool).await;
    let app = proteodesk_management::behind_proxy(proteodesk_management::router(pool.clone()), "192.0.2.1".parse().unwrap());
    wrong_sign_in(&app, "192.0.2.1:1000", "198.51.100.1, 203.0.113.5").await;
    wrong_sign_in(&app, "198.51.100.9:1000", "203.0.113.6").await;
    wrong_sign_in(&app, "[::ffff:192.0.2.1]:1000", "2001:db8::7").await;
    let addresses: Vec<String> = sqlx::query_scalar("SELECT changes->>'address' FROM audit_events WHERE action = 'session.refused' ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(addresses, ["203.0.113.5", "198.51.100.9", "2001:db8::7"]);
}

#[sqlx::test]
async fn the_attempt_limit_counts_an_ipv6_network_as_one_address(pool: PgPool) {
    admin(&pool).await;
    let app = proteodesk_management::router(pool);
    // One machine usually has a whole /64 to itself.
    let mut last = StatusCode::OK;
    for host in 1..=20 {
        last = wrong_sign_in(&app, &format!("[2001:db8:0:1::{host:x}]:1000"), "").await;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(wrong_sign_in(&app, "[2001:db8:0:2::1]:1000", "").await, StatusCode::UNAUTHORIZED);
}
