//! The two steps of a sign-in with a password, in the console and in the stock client.

use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::common::{Console, PASSWORD, Reply};

const CODES: &str = "/session/code";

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

pub fn first_step(username: &str) -> Value {
    json!({ "username": username, "password": PASSWORD, "id": "123456789", "uuid": "dXVpZA==", "autoLogin": true, "type": "account" })
}

pub fn second_step(username: &str, secret: &Value, code: &str) -> Value {
    json!({ "username": username, "id": "123456789", "uuid": "dXVpZA==", "autoLogin": true, "type": "email_code",
            "verificationCode": code, "tfaCode": code, "secret": secret })
}
