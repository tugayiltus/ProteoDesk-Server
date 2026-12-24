//! Update policies, installed versions, outdated devices and their history (ADR-0013).

mod common;
#[path = "common/device.rs"]
mod device;

use axum::http::{Method, StatusCode};
use common::{Console, PASSWORD, add_user};
use device::{DEVICE, Lab, key};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const GLOBAL: &str = "/update-policy";

async fn put(console: &Console, path: &str, body: Value) -> StatusCode {
    console.call(Method::PUT, path, body).await.status
}

async fn set(console: &Console, target: &str, policy: Value) -> StatusCode {
    put(console, &format!("{target}{GLOBAL}"), json!({ "policy": policy })).await
}

fn rule(mode: &str) -> Value {
    json!({ "channel": "stable", "rule": { "mode": mode } })
}

fn pinned(version: &str) -> Value {
    json!({ "channel": "stable", "rule": { "mode": "pinned", "version": version } })
}

async fn group(root: &Console, name: &str) -> String {
    let reply = root.post("/device-groups", json!({ "name": name })).await;
    reply.body["id"].as_str().unwrap().to_owned()
}

/// Paths of the device and of its new device group.
async fn targets(lab: &Lab) -> [String; 2] {
    let device = format!("/devices/{}", lab.device().await["id"].as_str().unwrap());
    let group = group(&lab.root, "Desks").await;
    let moved = lab.root.call(Method::PATCH, &device, json!({ "device_group_id": group })).await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
    [device, format!("/device-groups/{group}")]
}

async fn check(lab: &Lab) -> Value {
    let (status, body) = lab.send("update-check", &key(1), "{}").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

async fn effective(lab: &Lab, device: &str) -> (Value, Value) {
    let body = lab.root.get(&format!("{device}{GLOBAL}")).await.body;
    (body["source"].clone(), body["effective"]["rule"]["mode"].clone())
}

#[sqlx::test]
async fn the_most_specific_policy_answers_the_device(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let [device, group] = targets(&lab).await;
    assert_eq!(effective(&lab, &device).await, (json!("global"), json!("disabled")));
    assert_eq!(check(&lab).await, json!({ "updates": "disabled", "mode": "disabled" }));

    for (target, mode, source) in [("", "automatic", "global"), (&group, "manual", "device_group"), (&device, "approval", "device")] {
        assert_eq!(set(&lab.root, target, rule(mode)).await, StatusCode::NO_CONTENT);
        assert_eq!(effective(&lab, &device).await, (json!(source), json!(mode)));
        assert_eq!(check(&lab).await, json!({ "updates": "none", "mode": mode }));
    }
    let own = lab.root.get(&format!("{group}{GLOBAL}")).await.body;
    assert_eq!(own, json!({ "policy": rule("manual") }));

    // Without its own policy the next level counts again.
    assert_eq!(set(&lab.root, &device, Value::Null).await, StatusCode::NO_CONTENT);
    assert_eq!(effective(&lab, &device).await, (json!("device_group"), json!("manual")));
    assert_eq!(set(&lab.root, &group, rule("disabled")).await, StatusCode::NO_CONTENT);
    assert_eq!(check(&lab).await, json!({ "updates": "disabled", "mode": "disabled" }));
}

#[sqlx::test]
async fn every_mode_is_kept_and_wrong_settings_are_refused(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let root = &lab.root;
    let pilot = group(root, "Pilot").await;
    let scheduled = |days: Value, from: &str, to: &str| json!({ "mode": "scheduled", "days": days, "from": from, "to": to });
    let staged = |group: &str, percent: i32, failures: i32| json!({ "mode": "staged", "pilot_group_id": group, "percent": percent, "max_failures": failures });
    let modes = [
        json!({ "mode": "automatic" }),
        json!({ "mode": "approval" }),
        json!({ "mode": "manual" }),
        json!({ "mode": "security_only" }),
        json!({ "mode": "disabled" }),
        json!({ "mode": "pinned", "version": "1.5.5" }),
        scheduled(json!([6, 7]), "22:00", "04:30"),
        staged(&pilot, 100, 0),
    ];
    for rule in &modes {
        for channel in ["stable", "beta", "preview"] {
            let policy = json!({ "channel": channel, "rule": rule });
            assert_eq!(set(root, "", policy.clone()).await, StatusCode::NO_CONTENT, "{policy}");
            assert_eq!(root.get(GLOBAL).await.body, json!({ "policy": policy }));
            assert_eq!(check(&lab).await["mode"], rule["mode"]);
        }
    }

    let wrong = [
        json!({ "mode": "sometimes" }),
        json!({ "mode": "pinned" }),
        json!({ "mode": "pinned", "version": "newest" }),
        json!({ "mode": "pinned", "version": "1" }),
        json!({ "mode": "pinned", "version": "1.2.3.4.5" }),
        json!({ "mode": "pinned", "version": "1.9999999" }),
        json!({ "mode": "pinned", "version": "1.5.5", "days": [1] }),
        scheduled(json!([]), "22:00", "04:00"),
        scheduled(json!([0]), "22:00", "04:00"),
        scheduled(json!([8]), "22:00", "04:00"),
        scheduled(json!([1, 1]), "22:00", "04:00"),
        scheduled(json!([1]), "24:00", "04:00"),
        scheduled(json!([1]), "22:60", "04:00"),
        scheduled(json!([1]), "2:00", "04:00"),
        scheduled(json!([1]), "22:00", "+4:00"),
        scheduled(json!([1]), "22:00", "22:00"),
        staged(&Uuid::new_v4().to_string(), 10, 5),
        staged(&pilot, 0, 5),
        staged(&pilot, 101, 5),
        staged(&pilot, 10, -1),
        staged(&pilot, 10, 101),
    ];
    let before = root.get(GLOBAL).await.body;
    for rule in wrong {
        let status = set(root, "", json!({ "channel": "stable", "rule": rule })).await;
        assert!(status.is_client_error(), "{rule} {status}");
    }
    assert!(
        set(root, "", json!({ "channel": "nightly", "rule": { "mode": "manual" } }))
            .await
            .is_client_error()
    );
    // There is no level below the global one.
    assert_eq!(set(root, "", Value::Null).await, StatusCode::BAD_REQUEST);
    assert!(put(root, GLOBAL, json!({})).await.is_client_error());
    assert_eq!(root.get(GLOBAL).await.body, before);
    let nowhere = format!("/devices/{}", Uuid::new_v4());
    assert_eq!(set(root, &nowhere, rule("manual")).await, StatusCode::NOT_FOUND);
    assert_eq!(root.get(&format!("{nowhere}{GLOBAL}")).await.status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn each_change_of_a_policy_is_recorded_once(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let [device, group] = targets(&lab).await;
    for target in ["", &group, &device] {
        for _ in 0..2 {
            assert_eq!(set(&lab.root, target, rule("manual")).await, StatusCode::NO_CONTENT);
        }
    }
    let audit = lab.root.get("/audit").await.body;
    let events = audit["items"].as_array().unwrap().iter().filter(|event| event["action"] == "update_policy.set");
    let events: Vec<_> = events.map(|event| (event["scope"].clone(), event["target"].clone())).collect();
    let expected = [("devices", DEVICE), ("device_groups", "Desks"), ("updates", "global")];
    assert_eq!(events, expected.map(|(scope, target)| (json!(scope), json!(target))));
    let changes = lab.events("update_policy.set").await;
    assert_eq!(changes[2], json!({ "policy": { "from": rule("disabled"), "to": rule("manual") } }));
    assert_eq!(changes[0], json!({ "policy": { "from": null, "to": rule("manual") } }));

    for _ in 0..2 {
        assert_eq!(put(&lab.root, "/updates/expected", json!({ "version": "1.5.5" })).await, StatusCode::NO_CONTENT);
    }
    assert_eq!(lab.events("update.expected").await, [json!({ "version": { "from": null, "to": "1.5.5" } })]);
}

/// `ada` administers Support with `ben` in it, `cem` is in no group. Each owns the device `<name>-pc`.
async fn world(lab: &Lab, pool: &PgPool) -> Console {
    let root = &lab.root;
    let support = root.post("/user-groups", json!({ "name": "Support" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for name in ["ada", "ben", "cem"] {
        let user = add_user(root, name).await;
        if name != "cem" {
            assert!(put(root, &format!("/user-groups/{support}/members/{user}"), Value::Null).await.is_success());
        }
        if name == "ada" {
            let rights = json!({ "rights": ["assign_devices"] });
            assert!(put(root, &format!("/user-groups/{support}/rights/{user}"), rights).await.is_success());
        }
        sqlx::query("INSERT INTO devices (id, rustdesk_id, uuid, owner_id, hostname, os) VALUES ($1, $2, $3, $4, '', '')")
            .bind(Uuid::new_v4())
            .bind(format!("{name}-pc"))
            .bind(format!("{name}-uuid"))
            .bind(user.parse::<Uuid>().unwrap())
            .execute(pool)
            .await
            .unwrap();
    }
    root.signed_in("ada", PASSWORD).await
}

async fn install(lab: &Lab, name: &str, version: &str) {
    let body = json!({ "id": format!("{name}-pc"), "uuid": format!("{name}-uuid"), "os": "linux", "version": version }).to_string();
    lab.post_sysinfo(&body).await;
}

impl Lab {
    async fn post_sysinfo(&self, body: &str) {
        let request = axum::http::Request::post("/api/sysinfo").body(axum::body::Body::from(body.to_owned())).unwrap();
        let response = tower::ServiceExt::oneshot(self.root.app.clone(), request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}

/// The devices of a list with one field of each.
async fn fields(console: &Console, path: &str, name: &str, field: &str) -> Vec<(String, Value)> {
    let reply = console.get(path).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let items = reply.body["items"].as_array().unwrap();
    assert_eq!(reply.body["total"], items.len());
    items
        .iter()
        .map(|item| (item[name].as_str().unwrap().to_owned(), item[field].clone()))
        .collect()
}

fn pairs<const N: usize>(expected: [(&str, Value); N]) -> Vec<(String, Value)> {
    expected.map(|(name, value)| (name.to_owned(), value)).to_vec()
}

#[sqlx::test]
async fn outdated_is_older_than_the_expected_or_pinned_version(pool: PgPool) {
    let lab = Lab::new(&pool).await;
    world(&lab, &pool).await;
    // Compared as numbers: as text 1.10.0 is older than 1.9.0.
    for (name, version) in [("ada", "1.10.0"), ("ben", "1.8.9"), ("cem", "custom")] {
        install(&lab, name, version).await;
    }
    let states = async || fields(&lab.root, "/updates/devices", "rustdesk_id", "state").await;
    assert_eq!(
        states().await,
        pairs([("ada-pc", json!("unknown")), ("ben-pc", json!("unknown")), ("cem-pc", json!("unknown"))])
    );

    assert_eq!(
        put(&lab.root, "/updates/expected", json!({ "version": "newest" })).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(put(&lab.root, "/updates/expected", json!({ "version": "1.9.0" })).await, StatusCode::NO_CONTENT);
    assert_eq!(lab.root.get("/updates/expected").await.body, json!({ "version": "1.9.0" }));
    assert_eq!(
        states().await,
        pairs([("ada-pc", json!("current")), ("ben-pc", json!("outdated")), ("cem-pc", json!("unknown"))])
    );

    let ada = lab.root.get("/updates/devices?device=ada-pc").await.body["items"][0].clone();
    assert_eq!(
        (&ada["mode"], &ada["source"], &ada["wanted"]),
        (&json!("disabled"), &json!("global"), &json!("1.9.0"))
    );
    let device = format!("/devices/{}", ada["id"].as_str().unwrap());
    assert_eq!(set(&lab.root, &device, pinned("1.10.0-2")).await, StatusCode::NO_CONTENT);
    assert_eq!(states().await[0], ("ada-pc".to_owned(), json!("outdated")));

    // Taken away again, only the pinned version is known.
    assert_eq!(put(&lab.root, "/updates/expected", json!({ "version": null })).await, StatusCode::NO_CONTENT);
    assert_eq!(
        states().await,
        pairs([("ada-pc", json!("outdated")), ("ben-pc", json!("unknown")), ("cem-pc", json!("unknown"))])
    );
}

#[sqlx::test]
async fn devices_are_found_by_every_filter(pool: PgPool) {
    let lab = Lab::new(&pool).await;
    world(&lab, &pool).await;
    for (name, version) in [("ada", "1.5.5"), ("ben", "1.5.4"), ("cem", "1.5.5")] {
        install(&lab, name, version).await;
    }
    assert_eq!(put(&lab.root, "/updates/expected", json!({ "version": "1.5.5" })).await, StatusCode::NO_CONTENT);
    let desks = group(&lab.root, "Desks").await;
    let cem = lab.root.get("/updates/devices?device=cem-pc").await.body["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    lab.root
        .call(Method::PATCH, &format!("/devices/{cem}"), json!({ "device_group_id": desks }))
        .await;
    sqlx::query("UPDATE devices SET os = 'windows' WHERE rustdesk_id = 'ada-pc'")
        .execute(&pool)
        .await
        .unwrap();

    for (filter, expected) in [
        ("version=1.5.5", vec!["ada-pc", "cem-pc"]),
        ("state=outdated", vec!["ben-pc"]),
        ("state=current&os=WIN", vec!["ada-pc"]),
        ("os=lin", vec!["ben-pc", "cem-pc"]),
        ("os=%25", vec![]),
        (&format!("device_group_id={desks}"), vec!["cem-pc"]),
    ] {
        let found = fields(&lab.root, &format!("/updates/devices?{filter}"), "rustdesk_id", "id").await;
        assert_eq!(found.iter().map(|(name, _)| name).collect::<Vec<_>>(), expected, "{filter}");
    }
    assert!(lab.root.get("/updates/devices?state=broken").await.status.is_client_error());
    let page = lab.root.get("/updates/devices?page=2&page_size=2").await.body;
    assert_eq!((&page["total"], &page["items"][0]["rustdesk_id"]), (&json!(3), &json!("cem-pc")));
}

#[sqlx::test]
async fn a_group_administrator_sees_the_own_scope_and_changes_nothing(pool: PgPool) {
    let lab = Lab::new(&pool).await;
    let ada = world(&lab, &pool).await;
    for (name, version) in [("ada", "1.5.5"), ("ben", "1.5.4"), ("cem", "1.5.4")] {
        install(&lab, name, version).await;
    }
    assert_eq!(put(&lab.root, "/updates/expected", json!({ "version": "1.5.5" })).await, StatusCode::NO_CONTENT);
    let devices = fields(&ada, "/updates/devices", "rustdesk_id", "state").await;
    assert_eq!(devices, pairs([("ada-pc", json!("current")), ("ben-pc", json!("outdated"))]));
    let one = |outdated: i32| (json!(1), json!(outdated));
    let rows = ada.get("/updates/versions").await.body;
    let rows = rows["items"].as_array().unwrap();
    assert_eq!(
        rows.iter().map(|row| (row["devices"].clone(), row["outdated"].clone())).collect::<Vec<_>>(),
        [one(0), one(1)]
    );
    let all = fields(&lab.root, "/updates/versions", "version", "devices").await;
    assert_eq!(all, pairs([("1.5.5", json!(1)), ("1.5.4", json!(2))]));
    let history = fields(&ada, "/updates/history", "device", "version").await;
    assert_eq!(history, pairs([("ben-pc", json!("1.5.4")), ("ada-pc", json!("1.5.5"))]));

    let device = lab.root.get("/updates/devices?device=ben-pc").await.body["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let device = format!("/devices/{device}{GLOBAL}");
    for path in [GLOBAL, "/updates/expected", &device] {
        assert_eq!(ada.get(path).await.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(put(&ada, GLOBAL, json!({ "policy": rule("automatic") })).await, StatusCode::FORBIDDEN);
    assert_eq!(put(&ada, &device, json!({ "policy": rule("automatic") })).await, StatusCode::FORBIDDEN);
    assert_eq!(put(&ada, "/updates/expected", json!({ "version": null })).await, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn the_history_holds_each_change_of_a_version(pool: PgPool) {
    let lab = Lab::new(&pool).await;
    world(&lab, &pool).await;
    for version in ["1.5.4", "1.5.4", "", "1.5.5", "1.5.4"] {
        install(&lab, "ada", version).await;
    }
    let history = async || fields(&lab.root, "/updates/history?device=ada-pc", "version", "previous").await;
    // A report without a version is no change. A return to an older version is one.
    assert_eq!(
        history().await,
        pairs([("1.5.4", json!("1.5.5")), ("1.5.5", json!("1.5.4")), ("1.5.4", Value::Null)])
    );
    // A forged report reaches no other device, and nobody fills the table.
    lab.post_sysinfo(&json!({ "id": "ada-pc", "uuid": "wrong", "version": "9.9.9" }).to_string())
        .await;
    assert_eq!(history().await.len(), 3);
    for number in 0..60 {
        install(&lab, "ada", &format!("2.0.{number}")).await;
    }
    install(&lab, "ben", "1.5.5").await;
    let rows = history().await;
    assert_eq!((rows.len(), rows[0].0.as_str()), (50, "2.0.59"));
}
