//! Mail settings, verified addresses and codes by email (ADR-0017).

mod common;
#[path = "common/factor.rs"]
mod factor;
#[path = "common/keys.rs"]
mod keys;
#[path = "common/mailbox.rs"]
mod mailbox;
#[path = "common/password_steps.rs"]
mod password_steps;
#[path = "common/tls.rs"]
mod tls;

use axum::http::{Method, StatusCode};
use common::{Console, PASSWORD, add_user};
use factor::{client, code, require, set_up};
use keys::console;
use mailbox::{Mailbox, Manner};
use password_steps::{begin, finish, first_step, second_step};
use proteodesk_management::{accounts, trust_mail_server};
use serde_json::{Value, json};
use sqlx::PgPool;
use tls::authority;

const ADDRESS: &str = "Root@example.com";

/// The global administrator of a service that trusts the certificate of the mailbox.
async fn root(pool: &PgPool) -> Console {
    let mut root = keys::root(pool).await;
    root.app = trust_mail_server(root.app, authority()).unwrap();
    root
}

async fn save(root: &Console, settings: Value) -> StatusCode {
    root.call(Method::PUT, "/mail", settings).await.status
}

/// Sends a test message.
async fn test(root: &Console) -> (StatusCode, Value) {
    let reply = root.post("/mail/test", json!({ "to": "someone@example.com" })).await;
    (reply.status, reply.body["error"].clone())
}

/// A service with a working mailbox.
async fn ready(pool: &PgPool) -> (Console, Mailbox) {
    let root = root(pool).await;
    let mailbox = Mailbox::open(Manner::Tls).await;
    assert_eq!(save(&root, mailbox.settings("tls")).await, StatusCode::NO_CONTENT);
    (root, mailbox)
}

async fn ask(browser: &Console, address: &str) -> (StatusCode, Value) {
    let reply = browser.post("/me/email", json!({ "password": PASSWORD, "address": address })).await;
    (reply.status, reply.body)
}

async fn confirm(browser: &Console, reference: &Value, code: &str) -> StatusCode {
    browser.post("/me/email/confirm", json!({ "reference": reference, "code": code })).await.status
}

async fn verified(browser: &Console, mailbox: &Mailbox, address: &str) {
    let (status, body) = ask(browser, address).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(confirm(browser, &body["reference"], &mailbox.code()).await, StatusCode::NO_CONTENT);
}

/// A code that is certainly not this one.
fn other(code: &str) -> String {
    format!("{:06}", (code.parse::<u32>().unwrap() + 1) % 1_000_000)
}

async fn count(pool: &PgPool, query: &'static str) -> i64 {
    sqlx::query_scalar(query).fetch_one(pool).await.unwrap()
}

// Settings

#[sqlx::test]
async fn the_password_of_the_mail_server_is_never_shown(pool: PgPool) {
    let root = root(&pool).await;
    assert_eq!(root.get("/mail").await.body, Value::Null);
    let mailbox = Mailbox::open(Manner::Tls).await;
    assert_eq!(save(&root, mailbox.settings("tls")).await, StatusCode::NO_CONTENT);
    let shown = root.get("/mail").await.body;
    assert_eq!(
        shown,
        json!({ "host": "localhost", "port": mailbox.port, "security": "tls", "username": "mailer", "sender": "proteodesk@example.com" })
    );
    let audit = root.get("/audit").await.body.to_string();
    assert!(audit.contains("mail.settings"), "{audit}");
    assert!(!audit.contains(mailbox::PASSWORD), "{audit}");
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT sealed FROM sealed_secrets WHERE kind = 'smtp'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!sealed.windows(mailbox::PASSWORD.len()).any(|part| part == mailbox::PASSWORD.as_bytes()));
}

#[sqlx::test]
async fn only_global_administrators_see_or_use_the_mail_settings(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    add_user(&root, "bob").await;
    let bob = root.signed_in("bob", PASSWORD).await;
    assert_eq!(bob.get("/mail").await.status, StatusCode::FORBIDDEN);
    assert_eq!(save(&bob, mailbox.settings("tls")).await, StatusCode::FORBIDDEN);
    assert_eq!(test(&bob).await.0, StatusCode::FORBIDDEN);
    assert_eq!(mailbox.count(), 0);
}

#[sqlx::test]
async fn a_saved_password_never_goes_to_another_server_or_account(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    let changed = |key: &str, value: Value| {
        let mut settings = mailbox.settings("tls");
        settings.as_object_mut().unwrap().remove("password");
        settings[key] = value;
        settings
    };
    for (key, value) in [("host", json!("127.0.0.1")), ("port", json!(4465)), ("username", json!("other"))] {
        assert_eq!(save(&root, changed(key, value)).await, StatusCode::CONFLICT, "{key}");
    }
    assert_eq!(save(&root, changed("sender", json!("desk@example.com"))).await, StatusCode::NO_CONTENT);
    assert_eq!(test(&root).await.0, StatusCode::NO_CONTENT, "the saved password still works");

    assert_eq!(save(&root, changed("username", Value::Null)).await, StatusCode::NO_CONTENT);
    assert_eq!(count(&pool, "SELECT count(*) FROM sealed_secrets").await, 0, "nobody needs it any more");
}

#[sqlx::test]
async fn unusable_settings_and_addresses_are_refused(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    for (key, value) in [
        ("host", json!("")),
        ("host", json!("mail server")),
        ("host", json!("localhost/x")),
        ("port", json!(0)),
        ("security", json!("none")),
        ("sender", json!("nobody")),
        ("sender", json!("a@example.com\r\nBcc: b@example.com")),
    ] {
        let mut settings = mailbox.settings("tls");
        settings[key] = value.clone();
        assert_eq!(save(&root, settings).await, StatusCode::BAD_REQUEST, "{key} {value}");
    }
    // Every part is allowed, only the whole is too long.
    let long = format!("{}@{}com", "a".repeat(60), format!("{}.", "b".repeat(50)).repeat(4));
    for address in [
        "",
        "root",
        "a@example.com, b@example.com",
        "a@example.com\r\nBcc: b@example.com",
        "A <a@example.com>",
        &long,
    ] {
        assert_eq!(ask(&root, address).await.0, StatusCode::BAD_REQUEST, "{address}");
        let reply = root.post("/mail/test", json!({ "to": address })).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{address}");
    }
    assert_eq!(mailbox.seen.lock().unwrap().connections, 0);
}

// Sending

#[sqlx::test]
async fn a_test_message_arrives_with_both_kinds_of_encryption(pool: PgPool) {
    let root = root(&pool).await;
    assert_eq!(test(&root).await.0, StatusCode::CONFLICT, "nothing is configured");
    for (manner, security) in [(Manner::Tls, "tls"), (Manner::StartTls, "starttls")] {
        let mailbox = Mailbox::open(manner).await;
        assert_eq!(save(&root, mailbox.settings(security)).await, StatusCode::NO_CONTENT);
        assert_eq!(test(&root).await, (StatusCode::NO_CONTENT, Value::Null), "{security}");
        let seen = mailbox.seen.lock().unwrap();
        assert_eq!(seen.recipients, ["RCPT TO:<someone@example.com>"]);
        assert!(seen.messages[0].contains("From: proteodesk@example.com\r\n"), "{}", seen.messages[0]);
        assert!(
            seen.readable.iter().all(|line| line.starts_with("EHLO") || line.starts_with("STARTTLS")),
            "{:?}",
            seen.readable
        );
    }
}

#[sqlx::test]
async fn nothing_is_sent_without_encryption(pool: PgPool) {
    let root = root(&pool).await;
    let mailbox = Mailbox::open(Manner::Plain).await;
    for security in ["starttls", "tls"] {
        assert_eq!(save(&root, mailbox.settings(security)).await, StatusCode::NO_CONTENT);
        assert_eq!(test(&root).await.0, StatusCode::SERVICE_UNAVAILABLE, "{security}");
    }
    let seen = mailbox.seen.lock().unwrap();
    assert!(
        !seen.readable.iter().any(|line| line.contains("AUTH") || line.contains("MAIL")),
        "{:?}",
        seen.readable
    );
    assert!(seen.messages.is_empty());
}

#[sqlx::test]
async fn a_server_with_a_wrong_certificate_gets_no_password(pool: PgPool) {
    let mut root = keys::root(&pool).await;
    for (manner, security) in [(Manner::Tls, "tls"), (Manner::StartTls, "starttls")] {
        let mailbox = Mailbox::open(manner).await;
        root.app = console(&pool).app;
        root = root.signed_in("root", PASSWORD).await;
        assert_eq!(save(&root, mailbox.settings(security)).await, StatusCode::NO_CONTENT);
        let (status, reason) = test(&root).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "an unknown issuer");
        assert!(reason.as_str().unwrap().contains("certificate"), "{reason}");

        root.app = trust_mail_server(root.app, authority()).unwrap();
        let mut settings = mailbox.settings(security);
        settings["host"] = json!("127.0.0.1");
        assert_eq!(save(&root, settings).await, StatusCode::NO_CONTENT);
        assert_eq!(test(&root).await.0, StatusCode::SERVICE_UNAVAILABLE, "another name");
        assert!(mailbox.seen.lock().unwrap().recipients.is_empty());
    }
}

#[sqlx::test]
async fn a_message_is_tried_three_times_when_the_reason_may_pass(pool: PgPool) {
    let root = root(&pool).await;
    for (manner, arrives, tries) in [(Manner::Busy(2), true, 3), (Manner::Busy(9), false, 3), (Manner::Refuses, false, 1)] {
        let mailbox = Mailbox::open(manner).await;
        assert_eq!(save(&root, mailbox.settings("tls")).await, StatusCode::NO_CONTENT);
        let expected = if arrives { StatusCode::NO_CONTENT } else { StatusCode::SERVICE_UNAVAILABLE };
        assert_eq!(test(&root).await.0, expected);
        let seen = mailbox.seen.lock().unwrap();
        assert_eq!((seen.recipients.len(), seen.messages.len()), (tries, usize::from(arrives)));
    }
}

#[sqlx::test]
async fn a_refused_sign_in_at_the_mail_server_is_not_repeated(pool: PgPool) {
    let root = root(&pool).await;
    let mailbox = Mailbox::open(Manner::Tls).await;
    let mut settings = mailbox.settings("tls");
    settings["password"] = json!("a wrong password");
    assert_eq!(save(&root, settings).await, StatusCode::NO_CONTENT);
    let (status, reason) = test(&root).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(reason.as_str().unwrap().contains("refused"), "{reason}");
    assert_eq!(mailbox.seen.lock().unwrap().connections, 1);
}

// The own address

#[sqlx::test]
async fn an_address_counts_after_its_code_and_ends_the_other_sessions(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    let elsewhere = root.signed_in("root", PASSWORD).await;
    let (status, body) = ask(&root, ADDRESS).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(mailbox.seen.lock().unwrap().recipients, [format!("RCPT TO:<{ADDRESS}>")]);
    assert_eq!(root.get("/me").await.body["email"], Value::Null);
    assert_eq!(root.get("/me").await.body["second_factor"], false);
    root.signed_in("root", PASSWORD).await;

    let right = mailbox.code();
    assert_eq!(confirm(&root, &body["reference"], &other(&right)).await, StatusCode::FORBIDDEN);
    assert_eq!(elsewhere.get("/session").await.status, StatusCode::OK);
    assert_eq!(confirm(&root, &body["reference"], &right).await, StatusCode::NO_CONTENT);
    let me = root.get("/me").await.body;
    assert_eq!((&me["email"], &me["second_factor"], &me["app"]), (&json!(ADDRESS), &json!(true), &json!(false)));
    assert_eq!(elsewhere.get("/session").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(confirm(&root, &body["reference"], &right).await, StatusCode::FORBIDDEN, "used up");
    let audit = root.get("/audit").await.body.to_string();
    assert!(audit.contains("user.email_set") && !audit.contains(ADDRESS), "{audit}");
}

#[sqlx::test]
async fn an_address_needs_the_password_and_a_mail_server(pool: PgPool) {
    let root = root(&pool).await;
    assert_eq!(root.get("/me").await.body["mail"], false);
    assert_eq!(ask(&root, ADDRESS).await.0, StatusCode::CONFLICT);
    let mailbox = Mailbox::open(Manner::Tls).await;
    save(&root, mailbox.settings("tls")).await;
    assert_eq!(root.get("/me").await.body["mail"], true);
    let wrong = root.post("/me/email", json!({ "password": "not the password", "address": ADDRESS })).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    assert_eq!(mailbox.count(), 0);
}

#[sqlx::test]
async fn two_accounts_cannot_have_the_same_address(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    add_user(&root, "bob").await;
    let bob = root.signed_in("bob", PASSWORD).await;
    verified(&root, &mailbox, ADDRESS).await;
    let (_, body) = ask(&bob, "root@EXAMPLE.com").await;
    let right = mailbox.code();
    assert_eq!(confirm(&bob, &body["reference"], &right).await, StatusCode::CONFLICT);
    assert_eq!(bob.get("/me").await.body["email"], Value::Null);
}

#[sqlx::test]
async fn a_code_for_an_address_belongs_to_one_account_and_five_tries(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    add_user(&root, "bob").await;
    let bob = root.signed_in("bob", PASSWORD).await;
    let (_, body) = ask(&root, ADDRESS).await;
    let right = mailbox.code();
    assert_eq!(confirm(&bob, &body["reference"], &right).await, StatusCode::FORBIDDEN);
    assert_eq!(finish(&bob, body["reference"].as_str().unwrap(), &right).await.status, StatusCode::UNAUTHORIZED);
    for _ in 0..5 {
        assert_eq!(confirm(&root, &body["reference"], &other(&right)).await, StatusCode::FORBIDDEN);
    }
    assert_eq!(confirm(&root, &body["reference"], &right).await, StatusCode::FORBIDDEN, "too late");
}

#[sqlx::test]
async fn an_address_can_be_removed_unless_a_second_factor_is_required(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    let remove = |password: &'static str| root.call(Method::DELETE, "/me/email", json!({ "password": password }));
    assert_eq!(remove(PASSWORD).await.status, StatusCode::CONFLICT, "there is none");
    verified(&root, &mailbox, ADDRESS).await;
    assert_eq!(require(&root, "administrators").await, StatusCode::NO_CONTENT, "it counts as a second factor");
    assert_eq!(remove(PASSWORD).await.status, StatusCode::CONFLICT);
    assert_eq!(require(&root, "nobody").await, StatusCode::NO_CONTENT);
    assert_eq!(remove("not the password").await.status, StatusCode::FORBIDDEN);
    assert_eq!(remove(PASSWORD).await.status, StatusCode::NO_CONTENT);
    assert_eq!(root.get("/me").await.body["second_factor"], false);
    root.signed_in("root", PASSWORD).await;
}

// Sign-in

#[sqlx::test]
async fn a_code_by_email_opens_the_console_once(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    verified(&root, &mailbox, ADDRESS).await;
    let reply = root.sign_in("root", PASSWORD).await;
    assert_eq!((&reply.body["step"], &reply.body["by"]), (&json!("code"), &json!("email")));
    let reference = reply.body["reference"].as_str().unwrap();
    let right = mailbox.code();
    assert_eq!(finish(&root, reference, &other(&right)).await.status, StatusCode::UNAUTHORIZED);
    let spaced = format!("{} {}", &right[..3], &right[3..]);
    let done = finish(&root, reference, &spaced).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.body);
    assert!(done.cookie.is_some());
    assert_eq!(finish(&root, reference, &right).await.status, StatusCode::UNAUTHORIZED, "used up");
}

#[sqlx::test]
async fn the_stock_client_gets_a_code_by_email(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    verified(&root, &mailbox, ADDRESS).await;
    let (status, body) = client(&root, "login", None, first_step("root")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((&body["type"], &body["tfa_type"]), (&json!("email_check"), &json!("email_check")));
    assert_eq!(body["access_token"], Value::Null);
    let right = mailbox.code();
    // The client fills only the field that belongs to the kind of the code.
    let mut step = second_step("root", &body["secret"], &right);
    step.as_object_mut().unwrap().remove("tfaCode");
    let (status, body) = client(&root, "login", None, step).await;
    assert_eq!((status, &body["type"]), (StatusCode::OK, &json!("access_token")), "{body}");
}

#[sqlx::test]
async fn an_email_code_expires_and_has_five_tries(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    verified(&root, &mailbox, ADDRESS).await;
    let reference = begin(&root, "root").await;
    sqlx::query("UPDATE sign_in_steps SET expires_at = now() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(finish(&root, &reference, &mailbox.code()).await.status, StatusCode::UNAUTHORIZED);

    let reference = begin(&root, "root").await;
    let right = mailbox.code();
    for _ in 0..5 {
        assert_eq!(finish(&root, &reference, &other(&right)).await.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(finish(&root, &reference, &right).await.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn a_code_belongs_to_its_own_sign_in(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    verified(&root, &mailbox, ADDRESS).await;
    let first = begin(&root, "root").await;
    let of_first = mailbox.code();
    let mut second = begin(&root, "root").await;
    // Two random codes can be equal.
    while mailbox.code() == of_first {
        second = begin(&root, "root").await;
    }
    assert_eq!(finish(&root, &second, &of_first).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(finish(&root, &first, &of_first).await.status, StatusCode::OK);
}

#[sqlx::test]
async fn an_app_comes_before_the_email(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    verified(&root, &mailbox, ADDRESS).await;
    let (key, _) = set_up(&pool, &root).await;
    let sent = mailbox.count();
    let reply = root.sign_in("root", PASSWORD).await;
    assert_eq!(reply.body["by"], "app");
    assert_eq!(mailbox.count(), sent);
    let reference = reply.body["reference"].as_str().unwrap();
    assert_eq!(finish(&root, reference, &mailbox.code()).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(finish(&root, reference, &code(&key, 0)).await.status, StatusCode::OK);

    // Without the app the address asks again. The password alone never becomes enough.
    let removed = root.call(Method::DELETE, "/me/second-factor", json!({ "password": PASSWORD })).await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT);
    assert_eq!(root.sign_in("root", PASSWORD).await.body["by"], "email");
}

#[sqlx::test]
async fn an_outage_never_opens_a_session(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    verified(&root, &mailbox, ADDRESS).await;
    let gone = Mailbox::open(Manner::Refuses).await;
    assert_eq!(save(&root, gone.settings("tls")).await, StatusCode::NO_CONTENT);
    let reply = root.sign_in("root", PASSWORD).await;
    assert_eq!((reply.status, reply.cookie), (StatusCode::SERVICE_UNAVAILABLE, None));
    let (status, body) = client(&root, "login", None, first_step("root")).await;
    assert_eq!((status, &body["access_token"]), (StatusCode::SERVICE_UNAVAILABLE, &Value::Null));
    assert_eq!(count(&pool, "SELECT count(*) FROM sign_in_steps").await, 0, "nobody has the code");
    assert_eq!(ask(&root, "new@example.com").await.0, StatusCode::SERVICE_UNAVAILABLE);
}

#[sqlx::test]
async fn nobody_is_flooded_with_messages(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    verified(&root, &mailbox, ADDRESS).await;
    for _ in 1..10 {
        begin(&root, "root").await;
    }
    assert_eq!(root.sign_in("root", PASSWORD).await.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(mailbox.count(), 10);
}

#[sqlx::test]
async fn codes_are_not_readable_in_the_database(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    ask(&root, ADDRESS).await;
    let stored: Vec<u8> = sqlx::query_scalar("SELECT code_hash FROM sign_in_steps").fetch_one(&pool).await.unwrap();
    // A hash of six digits alone is guessed at once.
    let plain = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, mailbox.code().as_bytes());
    assert_ne!(stored, plain.as_ref());
}

// Help by others

#[sqlx::test]
async fn a_reset_and_a_recovery_remove_the_address(pool: PgPool) {
    let (root, mailbox) = ready(&pool).await;
    let id = add_user(&root, "bob").await;
    let bob = root.signed_in("bob", PASSWORD).await;
    verified(&bob, &mailbox, "bob@example.com").await;
    let reset = root.call(Method::DELETE, &format!("/users/{id}/second-factor"), json!({})).await;
    assert_eq!(reset.status, StatusCode::NO_CONTENT);
    assert_eq!(bob.get("/session").await.status, StatusCode::UNAUTHORIZED);
    root.signed_in("bob", PASSWORD).await;

    verified(&root, &mailbox, ADDRESS).await;
    let recovery = accounts::issue_recovery_code(&pool, "root").await.unwrap();
    let accepted = root
        .post("/invites/accept", json!({ "code": recovery, "password": "another synthetic password" }))
        .await;
    assert_eq!(accepted.status, StatusCode::NO_CONTENT);
    root.signed_in("root", "another synthetic password").await;
}
