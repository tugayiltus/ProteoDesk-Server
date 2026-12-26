//! Devices of an earlier server: what they get, what they do not get, and what a second import does.

mod common;
#[path = "common/device.rs"]
mod device;

use aws_lc_rs::signature::KeyPair;
use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::{add_user, admin};
use device::{DEVICE, Lab, key};
use proteodesk_management::import::{self, Outcome};
use serde_json::{Value, json};
use sqlx::PgPool;

const OTHER: &str = "100000002";
const REGISTERED: u32 = 1_700_000_000;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// One device as the scripts read it from the database of the old server.
fn line(id: &str, machine: &[u8]) -> String {
    format!("{}|{}|{REGISTERED}\n", hex(id.as_bytes()), hex(machine))
}

fn added(added: usize) -> Outcome {
    Outcome { added, ..Outcome::default() }
}

fn known(known: usize) -> Outcome {
    Outcome { known, ..Outcome::default() }
}

fn taken(id: &str) -> Outcome {
    Outcome {
        taken: vec![id.to_owned()],
        ..Outcome::default()
    }
}

async fn count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM devices").fetch_one(pool).await.unwrap()
}

/// Enrolls the machine with this code, as the stock client does.
async fn enroll(lab: &Lab, machine: &[u8], seed: u8) -> Value {
    let token = lab.root.post("/tokens", json!({ "name": "Move", "scopes": ["enroll"], "days": 1 })).await;
    let bearer = format!("Bearer {}", token.body["token"].as_str().unwrap());
    let pk = STANDARD.encode(key(seed).public_key());
    let body = json!({ "id": DEVICE, "uuid": STANDARD.encode(machine), "pk": pk }).to_string();
    lab.post("deploy", &[("authorization", &bearer)], &body).await.1
}

#[sqlx::test]
async fn devices_arrive_without_trust(pool: PgPool) {
    let lab = Lab::new(&pool).await;
    let list = line(DEVICE, b"machine-1") + &line(OTHER, b"machine-2");
    assert_eq!(import::devices(&pool, "Root", &list, false).await.unwrap(), added(2));

    let device = lab.device().await;
    assert_eq!(
        (&device["owner"], &device["enrolled"], &device["verified"]),
        (&json!("root"), &json!(false), &json!(false))
    );
    let bare: bool = sqlx::query_scalar(
        "SELECT bool_and(public_key IS NULL AND enrolled_at IS NULL AND verified_at IS NULL AND device_group_id IS NULL AND strategy_id IS NULL \
         AND last_seen_at = to_timestamp($1)) AND NOT EXISTS (SELECT FROM device_policies) FROM devices",
    )
    .bind(f64::from(REGISTERED))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(bare);
    let event = json!({ "verified": false, "owner": "root" });
    assert_eq!(lab.events("device.import").await, [event.clone(), event]);
    // Without an enrolled key nothing that the device signs counts.
    assert_eq!(lab.send("pending", &key(1), "{}").await.0, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn a_later_proof_verifies_the_same_record(pool: PgPool) {
    let lab = Lab::new(&pool).await;
    let list = line(DEVICE, b"machine-1");
    import::devices(&pool, "root", &list, false).await.unwrap();
    let before = lab.device().await["id"].clone();

    assert_eq!(enroll(&lab, b"machine-2", 2).await, json!({ "result": "ID_TAKEN" }));
    assert_eq!(enroll(&lab, b"machine-1", 1).await, json!({ "result": "OK" }));
    assert_eq!(lab.device().await["verified"], json!(false));
    assert_eq!(lab.send("pending", &key(1), "{}").await.0, StatusCode::OK);
    let device = lab.device().await;
    assert_eq!((&device["id"], &device["verified"]), (&before, &json!(true)));

    assert_eq!(import::devices(&pool, "root", &list, false).await.unwrap(), known(1));
    assert_eq!(lab.device().await["verified"], json!(true));
    assert_eq!(count(&pool).await, 1);
}

#[sqlx::test]
async fn importing_again_adds_only_what_is_new(pool: PgPool) {
    let lab = Lab::new(&pool).await;
    let first = line(DEVICE, b"machine-1");
    import::devices(&pool, "root", &first, false).await.unwrap();
    let both = first + &line(OTHER, b"machine-2");
    let outcome = import::devices(&pool, "root", &both, false).await.unwrap();
    assert_eq!(outcome, Outcome { known: 1, ..added(1) });
    assert_eq!(outcome.to_string(), "added=1 known=1 taken=0 unusable=0");
    assert_eq!(import::devices(&pool, "root", &both, false).await.unwrap(), known(2));
    assert_eq!(count(&pool).await, 2);
    assert_eq!(lab.events("device.import").await.len(), 2);
}

#[sqlx::test]
async fn an_id_of_another_machine_stays_with_it(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let before = lab.device().await;
    assert_eq!(import::devices(&pool, "root", &line(DEVICE, b"machine-1"), false).await.unwrap(), taken(DEVICE));
    assert_eq!(lab.device().await, before);

    // An ID that a device gave up stays kept for it (ADR-0014), and so does one that it is about to get.
    sqlx::query("INSERT INTO former_device_ids (rustdesk_id, device_id) SELECT $1, id FROM devices")
        .bind(OTHER)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(import::devices(&pool, "root", &line(OTHER, b"machine-2"), false).await.unwrap(), taken(OTHER));
    sqlx::query(
        "INSERT INTO device_id_changes (device_id, old_id, new_id, requested_by, expires_at) \
         SELECT id, rustdesk_id, 'waiting-1', 'root', now() + interval '1 hour' FROM devices",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        import::devices(&pool, "root", &line("waiting-1", b"machine-3"), false).await.unwrap(),
        taken("waiting-1")
    );
    assert_eq!(count(&pool).await, 1);
}

#[sqlx::test]
async fn a_rehearsal_changes_nothing(pool: PgPool) {
    let lab = Lab::new(&pool).await;
    assert_eq!(import::devices(&pool, "root", &line(DEVICE, b"machine-1"), true).await.unwrap(), added(1));
    assert_eq!(count(&pool).await, 0);
    assert!(lab.events("device.import").await.is_empty());
}

#[sqlx::test]
async fn only_an_active_administrator_gets_the_devices(pool: PgPool) {
    let root = admin(&pool).await;
    add_user(&root, "ada").await;
    for name in ["ada", "nobody", ""] {
        let error = import::devices(&pool, name, &line(DEVICE, b"machine-1"), false).await.unwrap_err();
        assert_eq!(error.to_string(), "there is no active global administrator with this user name");
    }
    sqlx::query("UPDATE users SET is_admin = true, disabled_at = now() WHERE username = 'ada'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(import::devices(&pool, "ada", &line(DEVICE, b"machine-1"), false).await.is_err());
    assert_eq!(count(&pool).await, 0);
}

#[sqlx::test]
async fn unusable_devices_are_named_and_bad_lists_refused(pool: PgPool) {
    admin(&pool).await;
    let long = "9".repeat(65);
    let list = line("with space", b"m") + &line(&long, b"m") + &line("no-machine", b"") + &line(DEVICE, b"machine-1");
    let outcome = import::devices(&pool, "root", &list, false).await.unwrap();
    let unusable = vec!["with space".to_owned(), long, "no-machine".to_owned()];
    assert_eq!(outcome, Outcome { unusable, ..added(1) });

    for bad in ["", "31", "31|32", "31|32|x", "3|32|1", "3G|32|1", "31|32|1|4"] {
        let list = format!("{}{bad}\n", line(OTHER, b"machine-2"));
        let error = import::devices(&pool, "root", &list, false).await.unwrap_err();
        assert!(error.to_string().starts_with("line 2: "), "{bad}: {error}");
    }
    assert_eq!(count(&pool).await, 1);
}
