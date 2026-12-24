//! What tests of the second step at sign-in share.

use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use proteodesk_management::vault::{Keyring, new_key};
use proteodesk_management::{keep_secrets, router, totp};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::common::{Console, PASSWORD, Reply, admin};

const CODES: &str = "/session/code";

/// A browser of a service that has a key for secrets.
pub fn console(pool: &PgPool) -> Console {
    let app = keep_secrets(router(pool.clone()), Keyring::parse(&new_key().unwrap()).unwrap());
    let app = app.layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 4000))));
    Console { app, cookie: None, csrf: None }
}

pub async fn root(pool: &PgPool) -> Console {
    admin(pool).await;
    console(pool).signed_in("root", PASSWORD).await
}

/// Reads the text of the key as an authenticator app does (RFC 4648).
pub fn decode(text: &str) -> Vec<u8> {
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
pub fn code(key: &str, steps: i64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    totp::code(&decode(key), i64::try_from(now).unwrap() / totp::STEP_SECONDS + steps)
}

/// Lets a test use the same time step again.
pub async fn forget_step(pool: &PgPool) {
    sqlx::query("UPDATE users SET totp_step = 0").execute(pool).await.unwrap();
}

/// Sets up a second factor and returns its key and the recovery codes.
pub async fn set_up(pool: &PgPool, browser: &Console) -> (String, Vec<String>) {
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
pub async fn begin(browser: &Console, username: &str) -> String {
    let reply = browser.sign_in(username, PASSWORD).await;
    assert_eq!((reply.status, &reply.body["step"]), (StatusCode::OK, &json!("code")), "{}", reply.body);
    assert!(reply.cookie.is_none(), "the password alone opens nothing");
    reply.body["reference"].as_str().unwrap().to_owned()
}

pub async fn finish(browser: &Console, reference: &str, code: &str) -> Reply {
    browser.post(CODES, json!({ "reference": reference, "code": code })).await
}

/// Sends a request of the stock client.
pub async fn client(browser: &Console, path: &str, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut request = Request::post(format!("/api/{path}"));
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = browser.app.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

pub fn first_step(username: &str) -> Value {
    json!({ "username": username, "password": PASSWORD, "id": "123456789", "uuid": "dXVpZA==", "autoLogin": true, "type": "account" })
}

pub fn second_step(username: &str, secret: &Value, code: &str) -> Value {
    json!({ "username": username, "id": "123456789", "uuid": "dXVpZA==", "autoLogin": true, "type": "email_code",
            "verificationCode": code, "tfaCode": code, "secret": secret })
}

pub async fn require(browser: &Console, who: &str) -> StatusCode {
    browser.call(Method::PUT, "/sign-in-settings", json!({ "second_factor": who })).await.status
}
