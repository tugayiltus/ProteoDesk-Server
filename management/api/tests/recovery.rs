//! The way back in for a global administrator, and the commands of the service.

mod common;

use std::process::{Command, Output, Stdio};

use axum::http::{Method, StatusCode};
use common::{Console, PASSWORD, add_user, admin};
use proteodesk_management::accounts;
use serde_json::json;
use sqlx::PgPool;

const NEW_PASSWORD: &str = "another synthetic password";

async fn accept(console: &Console, code: &str) -> StatusCode {
    console.post("/invites/accept", json!({ "code": code, "password": NEW_PASSWORD })).await.status
}

#[sqlx::test]
async fn a_recovery_code_replaces_the_password_once(pool: PgPool) {
    let root = admin(&pool).await;
    let code = accounts::issue_recovery_code(&pool, "ROOT").await.unwrap();
    assert_eq!(root.get("/session").await.status, StatusCode::OK, "the code alone changes nothing");
    let console = Console::new(&pool);
    assert_eq!(accept(&console, &code).await, StatusCode::NO_CONTENT);
    assert_eq!(accept(&console, &code).await, StatusCode::FORBIDDEN);
    assert_eq!(root.get("/session").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(console.sign_in("root", PASSWORD).await.status, StatusCode::UNAUTHORIZED);
    console.signed_in("root", NEW_PASSWORD).await;
}

/// The password was right when it was checked, but it was replaced before the session began.
#[sqlx::test]
async fn a_sign_in_with_the_old_password_does_not_outlast_the_recovery(pool: PgPool) {
    admin(&pool).await;
    let mut recovery = pool.begin().await.unwrap();
    sqlx::query("UPDATE users SET password_hash = 'replaced'")
        .execute(&mut *recovery)
        .await
        .unwrap();
    let console = Console::new(&pool);
    let release = async {
        let waiting = "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock')";
        while !sqlx::query_scalar::<_, bool>(waiting).fetch_one(&pool).await.unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        recovery.commit().await.unwrap();
    };
    let (reply, ()) = tokio::join!(console.sign_in("root", PASSWORD), release);
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn a_recovery_code_enables_a_disabled_administrator(pool: PgPool) {
    admin(&pool).await;
    sqlx::query("UPDATE users SET disabled_at = now()").execute(&pool).await.unwrap();
    let code = accounts::issue_recovery_code(&pool, "root").await.unwrap();
    let console = Console::new(&pool);
    assert_eq!(accept(&console, &code).await, StatusCode::NO_CONTENT);
    console.signed_in("root", NEW_PASSWORD).await;
}

#[sqlx::test]
async fn only_global_administrators_are_recovered(pool: PgPool) {
    let root = admin(&pool).await;
    add_user(&root, "carol").await;
    for name in ["carol", "nobody", "not a name"] {
        assert!(accounts::issue_recovery_code(&pool, name).await.is_err(), "{name}");
    }
}

#[sqlx::test]
async fn an_old_recovery_code_is_refused(pool: PgPool) {
    admin(&pool).await;
    let replaced = accounts::issue_recovery_code(&pool, "root").await.unwrap();
    let expired = accounts::issue_recovery_code(&pool, "root").await.unwrap();
    let console = Console::new(&pool);
    assert_eq!(accept(&console, &replaced).await, StatusCode::FORBIDDEN);
    let hours: f64 =
        sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM expires_at - now()) / 3600)::float8 FROM one_time_codes WHERE user_id IS NOT NULL AND used_at IS NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!((0.9..=1.0).contains(&hours), "{hours}");
    sqlx::query("UPDATE one_time_codes SET expires_at = now() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(accept(&console, &expired).await, StatusCode::FORBIDDEN);
    console.signed_in("root", PASSWORD).await;
}

#[sqlx::test]
async fn a_recovery_code_is_no_setup_code(pool: PgPool) {
    let root = admin(&pool).await;
    let code = accounts::issue_recovery_code(&pool, "root").await.unwrap();
    let reply = root
        .post("/setup", json!({ "code": code, "username": "second", "password": NEW_PASSWORD }))
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
}

/// An invitation must not enable an account or replace a password, even one from before the account was disabled.
#[sqlx::test]
async fn an_invitation_does_not_recover(pool: PgPool) {
    let root = admin(&pool).await;
    let invited = root.post("/users", json!({ "username": "carol", "is_admin": true })).await.body;
    let code = invited["invite_code"].as_str().unwrap();
    let path = format!("/users/{}", invited["id"].as_str().unwrap());
    root.call(Method::PATCH, &path, json!({ "disabled": true })).await;
    assert_eq!(accept(&root, code).await, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn recovery_is_audited_without_the_code(pool: PgPool) {
    admin(&pool).await;
    let code = accounts::issue_recovery_code(&pool, "root").await.unwrap();
    let console = Console::new(&pool);
    accept(&console, &code).await;
    let rows: Vec<(String, String, String, String)> =
        sqlx::query_as("SELECT action, actor_name, target, changes::text FROM audit_events WHERE action LIKE 'user.recover%' ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    let short: Vec<_> = rows.iter().map(|row| (row.0.as_str(), row.1.as_str(), row.2.as_str())).collect();
    assert_eq!(short, [("user.recovery_code", "service", "root"), ("user.recover", "root", "root")]);
    assert!(rows.iter().all(|row| !row.3.contains(&code) && !row.3.contains(NEW_PASSWORD)));
}

// The program itself

fn program(pool: &PgPool, arguments: &[&str]) -> Output {
    let base = std::env::var("DATABASE_URL").unwrap();
    let (server, _) = base.rsplit_once('/').unwrap();
    let options = pool.connect_options();
    Command::new(env!("CARGO_BIN_EXE_proteodesk-management"))
        .args(arguments)
        .env("DATABASE_URL", format!("{server}/{}", options.get_database().unwrap()))
        .env_remove("PROTEODESK_SECRETS_KEY_FILE")
        // Never listens, so that a missing check cannot keep the test waiting.
        .env("PROTEODESK_LISTEN", "nowhere")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[sqlx::test]
async fn the_command_prints_a_working_recovery_code(pool: PgPool) {
    admin(&pool).await;
    let output = program(&pool, &["recover-admin", "root"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let code = String::from_utf8(output.stdout).unwrap();
    assert_eq!(accept(&Console::new(&pool), code.trim()).await, StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn commands_with_wrong_arguments_fail(pool: PgPool) {
    admin(&pool).await;
    for arguments in [
        &["recover-admin"][..],
        &["recover-admin", "nobody"],
        &["recover-admin", "root", "more"],
        &["setup-code", "more"],
    ] {
        let output = program(&pool, arguments);
        assert!(!output.status.success(), "{arguments:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        let reason = String::from_utf8(output.stderr).unwrap();
        assert!(reason.contains("usage:") || reason.contains("no global administrator"), "{reason}");
    }
}
