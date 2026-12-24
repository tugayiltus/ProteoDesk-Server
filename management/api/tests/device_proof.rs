//! Proof of the device key (ADR-0010): every refusal, single use, expiry and changed keys.

mod common;
#[path = "common/device.rs"]
mod device;

use aws_lc_rs::signature::Ed25519KeyPair;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{PASSWORD, add_user};
use device::{ADDRESS, Answer, DEVICE, Lab, Signed, key};
use http_body_util::BodyExt;
use proteodesk_management::accept_devices;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tower::ServiceExt;

const BODY: &str = r#"{"version":"1.5.5"}"#;
const MAX_REFUSALS: usize = 10;
const PURPOSE: &str = "update-check";

fn signed(challenge: &str) -> Signed<'_> {
    Signed::new(PURPOSE, challenge, BODY)
}

impl Lab {
    async fn check(&self, id: &str, challenge: &str, signature: &str) -> Answer {
        let headers = [
            ("x-proteodesk-device", id),
            ("x-proteodesk-challenge", challenge),
            ("x-proteodesk-signature", signature),
        ];
        self.post("update-check", &headers, BODY).await
    }

    async fn prove(&self, key: &Ed25519KeyPair) -> Answer {
        self.send(PURPOSE, key, BODY).await
    }
}

fn refused() -> Answer {
    (StatusCode::UNAUTHORIZED, json!({ "error": "The device proof is not valid" }))
}

fn accepted() -> Answer {
    (StatusCode::OK, json!({ "updates": "disabled", "mode": "disabled" }))
}

#[sqlx::test]
async fn a_valid_proof_verifies_the_device_once(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    assert_eq!(lab.device().await["verified"], json!(false));
    assert_eq!(lab.prove(&key(1)).await, accepted());
    assert_eq!(lab.device().await["verified"], json!(true));
    assert_eq!(lab.prove(&key(1)).await, accepted());
    assert_eq!(lab.events("device.verify").await, [json!({ "verified": { "from": false, "to": true } })]);
    assert!(lab.events("device.refused").await.is_empty());
}

#[sqlx::test]
async fn clients_see_whether_a_device_is_verified(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let login = json!({ "username": "root", "password": PASSWORD, "id": "", "uuid": "", "type": "account" }).to_string();
    let note = async || {
        let signed_in = Request::post("/api/login").body(Body::from(login.clone())).unwrap();
        let bytes = lab
            .app
            .clone()
            .oneshot(signed_in)
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let token = serde_json::from_slice::<Value>(&bytes).unwrap()["access_token"].as_str().unwrap().to_owned();
        let peers = Request::get("/api/peers?current=1&pageSize=100").header("authorization", format!("Bearer {token}"));
        let bytes = lab
            .app
            .clone()
            .oneshot(peers.body(Body::empty()).unwrap())
            .await
            .unwrap()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        serde_json::from_slice::<Value>(&bytes).unwrap()["data"][0]["note"].as_str().unwrap().to_owned()
    };
    assert_eq!(note().await, "Unverified device");
    assert_eq!(lab.prove(&key(1)).await, accepted());
    assert_eq!(note().await, "");
    sqlx::query("UPDATE devices SET last_seen_at = now() - interval '1 hour'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(note().await, "No recent contact");
}

#[sqlx::test]
async fn a_changed_field_or_key_is_refused(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let changes: [fn(&mut Signed); 6] = [
        |signed| signed.context = "proteodesk-device-proof-v2",
        |signed| signed.purpose = "policy",
        |signed| signed.address = "https://other.example.test",
        |signed| signed.id = "100000002",
        |signed| signed.challenge = "0000000000000000000000000000000000000000000000000000000000000000",
        |signed| signed.body = "{}",
    ];
    for (index, change) in changes.iter().enumerate() {
        let challenge = lab.challenge(DEVICE).await;
        let mut signed = signed(&challenge);
        change(&mut signed);
        assert_eq!(lab.check(DEVICE, &challenge, &signed.by(&key(1))).await, refused(), "field {index}");
    }
    assert_eq!(lab.prove(&key(2)).await, refused(), "another key");
    let challenge = lab.challenge(DEVICE).await;
    assert_eq!(lab.check(DEVICE, &challenge, "not base64").await, refused());
    assert_eq!(lab.device().await["verified"], json!(false));
    assert_eq!(lab.events("device.refused").await, vec![json!({ "reason": "wrong signature" }); 8]);
}

#[sqlx::test]
async fn fields_cannot_move_into_each_other(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let challenge = lab.challenge(DEVICE).await;
    let (first, rest) = DEVICE.split_at(1);
    let address = format!("{ADDRESS}{first}");
    let signed = Signed {
        address: &address,
        id: rest,
        ..signed(&challenge)
    };
    assert_eq!(lab.check(DEVICE, &challenge, &signed.by(&key(1))).await, refused());
}

#[sqlx::test]
async fn a_challenge_works_once(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let challenge = lab.challenge(DEVICE).await;
    let signature = signed(&challenge).by(&key(1));
    assert_eq!(lab.check(DEVICE, &challenge, &signature).await, accepted());
    assert_eq!(lab.check(DEVICE, &challenge, &signature).await, refused());

    // A failed proof uses it up too.
    let challenge = lab.challenge(DEVICE).await;
    assert_eq!(lab.check(DEVICE, &challenge, &signed(&challenge).by(&key(2))).await, refused());
    assert_eq!(lab.check(DEVICE, &challenge, &signed(&challenge).by(&key(1))).await, refused());
    let reasons = ["unknown challenge", "wrong signature", "unknown challenge"];
    assert_eq!(lab.events("device.refused").await, reasons.map(|reason| json!({ "reason": reason })));
}

#[sqlx::test]
async fn a_challenge_works_once_at_the_same_time(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    for _ in 0..5 {
        let challenge = lab.challenge(DEVICE).await;
        let signature = signed(&challenge).by(&key(1));
        let check = || lab.check(DEVICE, &challenge, &signature);
        let (a, b, c, d) = tokio::join!(check(), check(), check(), check());
        let answers = [a, b, c, d];
        assert_eq!(answers.iter().filter(|answer| **answer == accepted()).count(), 1, "{answers:?}");
        sqlx::query("DELETE FROM login_failures").execute(&pool).await.unwrap();
    }
}

#[sqlx::test]
async fn a_challenge_belongs_to_one_device_and_expires(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    lab.enroll("100000002", &key(2)).await;
    let foreign = lab.challenge("100000002").await;
    assert_eq!(lab.check(DEVICE, &foreign, &signed(&foreign).by(&key(1))).await, refused());

    let challenge = lab.challenge(DEVICE).await;
    let left: f64 = sqlx::query_scalar("SELECT extract(epoch FROM max(expires_at) - now())::float8 FROM device_challenges")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!((50.0..=60.0).contains(&left), "{left}");
    sqlx::query("UPDATE device_challenges SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(lab.check(DEVICE, &challenge, &signed(&challenge).by(&key(1))).await, refused());

    // The next request removes what has expired. Only the hash is stored.
    let challenge = lab.challenge(DEVICE).await;
    let stored: Vec<Vec<u8>> = sqlx::query_scalar("SELECT challenge_hash FROM device_challenges")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(stored, [Sha256::digest(&challenge).to_vec()]);
}

#[sqlx::test]
async fn an_unknown_unenrolled_or_disabled_device_gets_the_same_answer(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let unknown = "999999999";
    let challenge = lab.challenge(unknown).await;
    let signed = Signed {
        id: unknown,
        ..signed(&challenge)
    };
    assert_eq!(lab.check(unknown, &challenge, &signed.by(&key(1))).await, refused());
    assert!(lab.events("device.refused").await.is_empty(), "an unknown ID is not recorded");

    let path = format!("/devices/{}", lab.device().await["id"].as_str().unwrap());
    let reply = lab.root.call(axum::http::Method::PATCH, &path, json!({ "disabled": true })).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(lab.prove(&key(1)).await, refused());

    sqlx::query("UPDATE devices SET disabled_at = NULL, public_key = NULL")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(lab.prove(&key(1)).await, refused());
    assert_eq!(
        lab.events("device.refused").await,
        ["not enrolled", "disabled"].map(|reason| json!({ "reason": reason }))
    );
    assert_eq!(lab.device().await["verified"], json!(false));
}

#[sqlx::test]
async fn a_new_key_needs_a_new_proof(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    assert_eq!(lab.prove(&key(1)).await, accepted());
    lab.enroll(DEVICE, &key(1)).await;
    assert_eq!(lab.device().await["verified"], json!(true), "the same key changes nothing");
    lab.enroll(DEVICE, &key(2)).await;
    assert_eq!(lab.device().await["verified"], json!(false));
    assert_eq!(lab.prove(&key(1)).await, refused());
    assert_eq!(lab.device().await["verified"], json!(false));
    assert_eq!(lab.prove(&key(2)).await, accepted());
    assert_eq!(lab.device().await["verified"], json!(true));
}

#[sqlx::test]
async fn refusals_are_limited(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    for _ in 0..MAX_REFUSALS {
        assert_eq!(lab.check(DEVICE, "wrong", "wrong").await, refused());
    }
    assert_eq!(lab.prove(&key(1)).await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(lab.events("device.refused").await.len(), MAX_REFUSALS, "the log cannot be flooded");

    // Signing in has its own limit, even for an account with the same name.
    add_user(&lab.root, DEVICE).await;
    let sign_in = lab.root.sign_in(DEVICE, PASSWORD).await;
    assert_eq!(sign_in.status, StatusCode::FORBIDDEN, "no administrator, but not limited: {}", sign_in.body);
}

#[sqlx::test]
async fn accepted_proofs_do_not_count_as_refusals(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    for _ in 0..=MAX_REFUSALS {
        assert_eq!(lab.prove(&key(1)).await, accepted());
    }
}

#[sqlx::test]
async fn incomplete_requests_are_refused(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    assert_eq!(lab.post("update-check", &[], BODY).await, refused());
    for body in ["", "{}", r#"{"id":""}"#, r#"{"id":"a b"}"#] {
        assert_eq!(lab.post("challenge", &[], body).await.0, StatusCode::BAD_REQUEST, "{body}");
    }
}

#[sqlx::test]
async fn nothing_works_without_a_public_address(pool: PgPool) {
    let mut lab = Lab::enrolled(&pool).await;
    lab.app = lab.root.app.clone();
    assert_eq!(lab.post("challenge", &[], &json!({ "id": DEVICE }).to_string()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(lab.check(DEVICE, "wrong", "wrong").await.0, StatusCode::NOT_FOUND);
    for address in [
        "",
        "https://",
        "http://desk.example.test",
        "https://desk.example.test/",
        "https://Desk.example.test",
        "desk.example.test",
    ] {
        assert!(accept_devices(lab.root.app.clone(), address).is_err(), "{address}");
    }
    assert!(accept_devices(lab.root.app.clone(), "https://desk.example.test:8443").is_ok());
}
