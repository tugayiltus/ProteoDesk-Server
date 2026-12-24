//! A device with a key of its own, for tests of the proof (ADR-0010) and what needs it.

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http_body_util::BodyExt;
use proteodesk_management::accept_devices;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::common::{Console, admin};

pub const ADDRESS: &str = "https://desk.example.test";
pub const DEVICE: &str = "100000001";
pub type Answer = (StatusCode, Value);

pub fn key(seed: u8) -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
}

/// What a device signs. Each test changes one field.
#[derive(Clone)]
pub struct Signed<'a> {
    pub context: &'a str,
    pub purpose: &'a str,
    pub address: &'a str,
    pub id: &'a str,
    pub challenge: &'a str,
    pub body: &'a str,
}

impl<'a> Signed<'a> {
    pub fn new(purpose: &'a str, challenge: &'a str, body: &'a str) -> Self {
        Self {
            context: "proteodesk-device-proof-v1",
            purpose,
            address: ADDRESS,
            id: DEVICE,
            challenge,
            body,
        }
    }

    pub fn by(&self, key: &Ed25519KeyPair) -> String {
        let body = Sha256::digest(self.body);
        let mut message = Vec::new();
        for field in [self.context, self.purpose, self.address, self.id, self.challenge]
            .map(str::as_bytes)
            .into_iter()
            .chain([&body[..]])
        {
            message.extend(u32::try_from(field.len()).unwrap().to_be_bytes());
            message.extend(field);
        }
        STANDARD.encode(key.sign(&message))
    }
}

pub struct Lab {
    pub root: Console,
    pub app: axum::Router,
    token: String,
}

impl Lab {
    pub async fn new(pool: &PgPool) -> Self {
        let root = admin(pool).await;
        let app = accept_devices(root.app.clone(), ADDRESS).unwrap();
        let token = root.post("/tokens", json!({ "name": "Test", "scopes": ["enroll"], "days": 30 })).await;
        let token = token.body["token"].as_str().unwrap().to_owned();
        Self { root, app, token }
    }

    pub async fn enrolled(pool: &PgPool) -> Self {
        let lab = Self::new(pool).await;
        lab.enroll(DEVICE, &key(1)).await;
        lab
    }

    pub async fn post(&self, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
        let mut request = Request::post(format!("/api/devices/{path}"));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = self.app.clone().oneshot(request.body(Body::from(body.to_owned())).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    pub async fn enroll(&self, id: &str, key: &Ed25519KeyPair) {
        assert_eq!(self.try_enroll(id, key).await, json!({ "result": "OK" }));
    }

    pub async fn try_enroll(&self, id: &str, key: &Ed25519KeyPair) -> Value {
        let pk = STANDARD.encode(key.public_key());
        let body = json!({ "id": id, "uuid": format!("{id}-uuid"), "pk": pk }).to_string();
        let answer = self.post("deploy", &[("authorization", &format!("Bearer {}", self.token))], &body).await;
        assert_eq!(answer.0, StatusCode::OK, "{}", answer.1);
        answer.1
    }

    pub async fn challenge(&self, id: &str) -> String {
        let (status, body) = self.post("challenge", &[], &json!({ "id": id }).to_string()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let challenge = body["challenge"].as_str().unwrap();
        assert!(challenge.len() == 64 && challenge.chars().all(|c| c.is_ascii_hexdigit()), "{challenge}");
        challenge.to_owned()
    }

    pub async fn device(&self) -> Value {
        let devices = self.root.get("/devices").await.body;
        devices["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|device| device["rustdesk_id"] == DEVICE)
            .unwrap()
            .clone()
    }

    /// The changes in the audit events of one action, newest first.
    pub async fn events(&self, action: &str) -> Vec<Value> {
        let audit = self.root.get("/audit").await.body;
        let events = audit["items"].as_array().unwrap().iter().filter(|event| event["action"] == action);
        events.map(|event| event["changes"].clone()).collect()
    }

    /// One complete and correct request of the device with this key.
    pub async fn send(&self, purpose: &str, key: &Ed25519KeyPair, body: &str) -> Answer {
        let challenge = self.challenge(DEVICE).await;
        let signature = Signed::new(purpose, &challenge, body).by(key);
        let headers = [
            ("x-proteodesk-device", DEVICE),
            ("x-proteodesk-challenge", &challenge),
            ("x-proteodesk-signature", &signature),
        ];
        self.post(purpose, &headers, body).await
    }
}
