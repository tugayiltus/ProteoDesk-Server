//! Which update a device is offered and what its results change (ADR-0024).

mod common;
#[path = "common/device.rs"]
mod device;

use axum::http::{Method, StatusCode};
use common::{Console, PASSWORD, add_user};
use device::{DEVICE, Lab, key};
use serde_json::{Value, json};
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

const MSI: [&str; 3] = ["windows", "x86_64", "msi"];

/// Adds a release as if it had been checked, with one package.
async fn release(pool: &PgPool, version: &str, channel: &str, security: bool) {
    let [platform, architecture, kind] = MSI;
    let package = json!({ "platform": platform, "architecture": architecture, "kind": kind, "file": format!("ProteoDesk-{version}.msi") });
    let manifest = json!({ "security": security, "updates_from": "1.5.0", "packages": [package] });
    sqlx::query("INSERT INTO update_releases (version, channel, manifest) VALUES ($1, $2, $3)")
        .bind(version)
        .bind(channel)
        .bind(manifest)
        .execute(pool)
        .await
        .unwrap();
}

async fn ask(lab: &Lab, version: &str, [platform, architecture, kind]: [&str; 3]) -> Value {
    let body = json!({ "version": version, "platform": platform, "architecture": architecture, "kind": kind });
    let (status, body) = lab.send("update-check", &key(1), &body.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// The version that a device with 1.5.4 is offered.
async fn offered(lab: &Lab) -> Value {
    ask(lab, "1.5.4", MSI).await["version"].take()
}

async fn set(lab: &Lab, channel: &str, rule: Value) {
    let policy = json!({ "policy": { "channel": channel, "rule": rule } });
    assert_eq!(lab.root.call(Method::PUT, "/update-policy", policy).await.status, StatusCode::NO_CONTENT);
}

async fn change(console: &Console, version: &str, change: Value) -> StatusCode {
    console.call(Method::PATCH, &format!("/updates/releases/{version}"), change).await.status
}

async fn report(lab: &Lab, version: &str, result: &str, reason: &str) -> StatusCode {
    let body = json!({ "version": version, "result": result, "reason": reason }).to_string();
    lab.send("update-result", &key(1), &body).await.0
}

async fn device_id(lab: &Lab) -> String {
    lab.device().await["id"].as_str().unwrap().to_owned()
}

#[sqlx::test]
async fn the_newest_release_that_fits_is_offered(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    set(&lab, "stable", json!({ "mode": "automatic" })).await;
    assert_eq!(ask(&lab, "1.5.4", MSI).await, json!({ "updates": "none", "mode": "automatic" }));
    for (version, channel) in [("1.5.5", "stable"), ("1.5.10", "stable"), ("1.6.0", "beta"), ("1.7.0", "preview")] {
        release(&pool, version, channel, false).await;
    }

    let offer = json!({ "updates": "available", "mode": "automatic", "version": "1.5.10", "file": "ProteoDesk-1.5.10.msi" });
    assert_eq!(ask(&lab, "1.5.4", MSI).await, offer);
    // Never the same or an older one, and never without the step in between.
    for version in ["1.5.10", "1.5.11", "1.4.9", "newest"] {
        assert_eq!(ask(&lab, version, MSI).await["updates"], "none", "{version}");
    }
    for machine in [["macos", "x86_64", "msi"], ["windows", "aarch64", "msi"], ["windows", "x86_64", "exe"]] {
        assert_eq!(ask(&lab, "1.5.4", machine).await["updates"], "none", "{machine:?}");
    }
    // A client that says nothing about itself.
    assert_eq!(
        lab.send("update-check", &key(1), "{}").await.1,
        json!({ "updates": "none", "mode": "automatic" })
    );

    set(&lab, "beta", json!({ "mode": "automatic" })).await;
    assert_eq!(offered(&lab).await, "1.6.0");
    set(&lab, "preview", json!({ "mode": "automatic" })).await;
    assert_eq!(offered(&lab).await, "1.7.0");
}

#[sqlx::test]
async fn a_mixed_fleet_gets_only_packages_that_fit(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    set(&lab, "stable", json!({ "mode": "automatic" })).await;
    let package =
        |[platform, architecture, kind]: [&str; 3], file: &str| json!({ "platform": platform, "architecture": architecture, "kind": kind, "file": file });
    let exe = ["windows", "x86_64", "exe"];
    let arm = ["macos", "aarch64", "dmg"];
    let intel = ["macos", "x86_64", "dmg"];
    let deb = ["linux", "x86_64", "deb"];
    // The step to 1.6 is for all but Intel Macs, and 1.7 can only be installed over it and leaves out Linux.
    let steps = [
        (
            "1.6.0",
            "1.4.0",
            vec![package(MSI, "6.msi"), package(exe, "6.exe"), package(arm, "6.dmg"), package(deb, "6.deb")],
        ),
        (
            "1.7.0",
            "1.6.0",
            vec![package(MSI, "7.msi"), package(arm, "7-arm.dmg"), package(intel, "7-intel.dmg")],
        ),
    ];
    for (version, from, packages) in steps {
        let manifest = json!({ "security": false, "updates_from": from, "packages": packages });
        sqlx::query("INSERT INTO update_releases (version, channel, manifest) VALUES ($1, 'stable', $2)")
            .bind(version)
            .bind(manifest)
            .execute(&pool)
            .await
            .unwrap();
    }
    for (version, machine, file) in [
        ("1.3.9", MSI, None),
        ("1.4.0", MSI, Some("6.msi")),
        ("1.5.4", exe, Some("6.exe")),
        ("1.5.4", arm, Some("6.dmg")),
        ("1.5.4", intel, None),
        ("1.5.4", deb, Some("6.deb")),
        ("1.6.0", MSI, Some("7.msi")),
        ("1.6.0", exe, None),
        ("1.6.0", arm, Some("7-arm.dmg")),
        ("1.6.0", intel, Some("7-intel.dmg")),
        ("1.6.0", deb, None),
        ("1.7.0", MSI, None),
    ] {
        assert_eq!(ask(&lab, version, machine).await["file"], json!(file), "{version} {machine:?}");
    }
}

#[sqlx::test]
async fn each_mode_offers_only_what_it_allows(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    release(&pool, "1.5.5", "stable", true).await;
    release(&pool, "1.5.6", "stable", false).await;
    release(&pool, "1.5.7", "stable", false).await;

    set(&lab, "stable", json!({ "mode": "disabled" })).await;
    assert_eq!(ask(&lab, "1.5.4", MSI).await, json!({ "updates": "disabled", "mode": "disabled" }));

    set(&lab, "stable", json!({ "mode": "security_only" })).await;
    assert_eq!(offered(&lab).await, "1.5.5");

    set(&lab, "stable", json!({ "mode": "pinned", "version": "1.5.6" })).await;
    assert_eq!(offered(&lab).await, "1.5.6");
    // A pinned version is no reason to go back.
    assert_eq!(ask(&lab, "1.5.7", MSI).await["updates"], "none");

    set(&lab, "stable", json!({ "mode": "approval" })).await;
    assert_eq!(offered(&lab).await, Value::Null);
    assert_eq!(change(&lab.root, "1.5.6", json!({ "approved": true })).await, StatusCode::NO_CONTENT);
    assert_eq!(offered(&lab).await, "1.5.6");
    assert_eq!(change(&lab.root, "1.5.6", json!({ "approved": false })).await, StatusCode::NO_CONTENT);
    assert_eq!(offered(&lab).await, Value::Null);

    set(&lab, "stable", json!({ "mode": "manual" })).await;
    assert_eq!(offered(&lab).await, Value::Null);
    let start = format!("/devices/{}/update", device_id(&lab).await);
    assert_eq!(lab.root.post(&start, json!({ "version": "9.9.9" })).await.status, StatusCode::NOT_FOUND);
    assert_eq!(lab.root.post(&start, json!({ "version": "1.5.6" })).await.status, StatusCode::NO_CONTENT);
    assert_eq!(offered(&lab).await, "1.5.6");
    assert_eq!(lab.events("update.started").await, [json!({ "version": "1.5.6" })]);
}

#[sqlx::test]
async fn a_schedule_offers_only_inside_its_window(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    release(&pool, "1.5.5", "stable", false).await;
    let now = OffsetDateTime::now_utc();
    let time = |hours: i64| {
        let time = now + Duration::hours(hours);
        format!("{:02}:{:02}", time.hour(), time.minute())
    };
    let day = |hours: i64| (now + Duration::hours(hours)).weekday().number_from_monday();
    let all = [1, 2, 3, 4, 5, 6, 7];
    let window = |days: &[u8], from: i64, to: i64| json!({ "mode": "scheduled", "days": days, "from": time(from), "to": time(to) });

    // The day is the one on which the window starts, also when it ends after midnight.
    let others: Vec<u8> = all.into_iter().filter(|other| *other != day(-2)).collect();
    for (rule, expected) in [
        (window(&[day(-2)], -2, 2), json!("1.5.5")),
        (window(&others, -2, 2), Value::Null),
        (window(&all, 2, 4), Value::Null),
        (window(&all, -4, -2), Value::Null),
    ] {
        set(&lab, "stable", rule.clone()).await;
        assert_eq!(offered(&lab).await, expected, "{now} {rule}");
    }
}

#[sqlx::test]
async fn a_staged_rollout_grows_from_its_pilot_group(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    release(&pool, "1.5.5", "stable", false).await;
    let group = lab.root.post("/device-groups", json!({ "name": "Pilots" })).await.body["id"].clone();
    // Its hash decides about the device, so the test looks up its place.
    let place: i32 = sqlx::query_scalar("SELECT ('x' || left(md5(id::text || '1.5.5'), 7))::bit(28)::integer % 100 FROM devices WHERE rustdesk_id = $1")
        .bind(DEVICE)
        .fetch_one(&pool)
        .await
        .unwrap();
    let staged = |percent: i32| json!({ "mode": "staged", "pilot_group_id": group, "percent": percent, "max_failures": 10 });
    if place > 0 {
        set(&lab, "stable", staged(place)).await;
        assert_eq!(offered(&lab).await, Value::Null, "{place}");
    }
    set(&lab, "stable", staged(place + 1)).await;
    assert_eq!(offered(&lab).await, "1.5.5", "{place}");

    // Another version, for which the device is not in the first percent.
    let mut minor = 0;
    let far = loop {
        minor += 1;
        let version = format!("1.6.{minor}");
        let place: i32 = sqlx::query_scalar("SELECT ('x' || left(md5(id::text || $2), 7))::bit(28)::integer % 100 FROM devices WHERE rustdesk_id = $1")
            .bind(DEVICE)
            .bind(&version)
            .fetch_one(&pool)
            .await
            .unwrap();
        if place > 0 {
            break version;
        }
    };
    sqlx::query("DELETE FROM update_releases").execute(&pool).await.unwrap();
    release(&pool, &far, "stable", false).await;
    set(&lab, "stable", staged(1)).await;
    assert_eq!(offered(&lab).await, Value::Null);
    let device = format!("/devices/{}", device_id(&lab).await);
    let moved = lab.root.call(Method::PATCH, &device, json!({ "device_group_id": group })).await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
    assert_eq!(offered(&lab).await, far);
}

/// Adds results of other devices.
async fn others(pool: &PgPool, version: &str, count: i32, failed: bool, staged: bool) {
    sqlx::query(
        "WITH added AS (INSERT INTO devices (id, rustdesk_id, uuid, owner_id, hostname, os) \
         SELECT id, id::text, id::text, owner_id, '', '' FROM (SELECT gen_random_uuid() AS id, (SELECT owner_id FROM devices LIMIT 1) AS owner_id \
         FROM generate_series(1, $2)) new RETURNING id), \
         offered AS (INSERT INTO update_offers (device_id, version, staged) SELECT id, $1, $4 FROM added) \
         INSERT INTO update_results (device_id, version, failed) SELECT id, $1, $3 FROM added",
    )
    .bind(version)
    .bind(count)
    .bind(failed)
    .bind(staged)
    .execute(pool)
    .await
    .unwrap();
}

async fn staged(lab: &Lab, max_failures: u8) -> Value {
    let group = lab.root.post("/device-groups", json!({ "name": "Pilots" })).await.body["id"].clone();
    json!({ "mode": "staged", "pilot_group_id": group, "percent": 100, "max_failures": max_failures })
}

async fn first_release(lab: &Lab) -> Value {
    lab.root.get("/updates/releases").await.body["items"][0].take()
}

#[sqlx::test]
async fn too_many_failures_pause_a_staged_rollout(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    release(&pool, "1.5.5", "stable", false).await;
    others(&pool, "1.5.5", 27, false, true).await;
    others(&pool, "1.5.5", 2, true, true).await;

    // Three of thirty are exactly the limit.
    let mut rule = staged(&lab, 10).await;
    set(&lab, "stable", rule.clone()).await;
    assert_eq!(offered(&lab).await, "1.5.5");
    assert_eq!(report(&lab, "1.5.5", "failed", "disk full").await, StatusCode::NO_CONTENT);
    let state = first_release(&lab).await;
    assert_eq!(
        (&state["paused"], &state["installed"], &state["failed"]),
        (&json!(false), &json!(27), &json!(3))
    );
    // This device does not try the same version again by itself.
    assert_eq!(offered(&lab).await, Value::Null);

    rule["max_failures"] = json!(9);
    set(&lab, "stable", rule).await;
    assert_eq!(report(&lab, "1.5.5", "failed", "disk still full").await, StatusCode::NO_CONTENT);
    assert_eq!(first_release(&lab).await["paused"], true);
    assert_eq!(lab.events("update_release.paused").await, [json!({ "max_failures": 9 })]);
    // More good results do not end the pause, and it counts in every mode.
    assert_eq!(report(&lab, "1.5.5", "installed", "").await, StatusCode::NO_CONTENT);
    assert_eq!(first_release(&lab).await["paused"], true);
    set(&lab, "stable", json!({ "mode": "automatic" })).await;
    assert_eq!(offered(&lab).await, Value::Null);

    assert_eq!(change(&lab.root, "1.5.5", json!({ "paused": false })).await, StatusCode::NO_CONTENT);
    assert_eq!(offered(&lab).await, "1.5.5");
    let changed = json!({ "paused": { "from": true, "to": false } });
    assert_eq!(lab.events("update_release.changed").await, [changed]);
}

#[sqlx::test]
async fn a_few_devices_cannot_stop_the_rollout_for_all(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    release(&pool, "1.5.5", "stable", false).await;
    set(&lab, "stable", staged(&lab, 10).await).await;
    // A device can say nothing about a release that it was not offered.
    assert_eq!(report(&lab, "1.5.5", "failed", "").await, StatusCode::NOT_FOUND);
    assert_eq!(first_release(&lab).await["failed"], 0);

    // Two of two failed, and the failures outside the rollout do not count.
    others(&pool, "1.5.5", 1, true, true).await;
    others(&pool, "1.5.5", 5, true, false).await;
    assert_eq!(offered(&lab).await, "1.5.5");
    assert_eq!(report(&lab, "1.5.5", "failed", "").await, StatusCode::NO_CONTENT);
    assert_eq!(first_release(&lab).await["paused"], false);
    // With the third one it stops.
    others(&pool, "1.5.5", 1, true, true).await;
    assert_eq!(report(&lab, "1.5.5", "failed", "again").await, StatusCode::NO_CONTENT);
    assert_eq!(first_release(&lab).await["paused"], true);
}

#[sqlx::test]
async fn failures_pause_nothing_without_a_staged_rollout(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    release(&pool, "1.5.5", "stable", false).await;
    others(&pool, "1.5.5", 5, true, true).await;
    set(&lab, "stable", json!({ "mode": "automatic" })).await;
    assert_eq!(offered(&lab).await, "1.5.5");
    assert_eq!(report(&lab, "1.5.5", "failed", "").await, StatusCode::NO_CONTENT);
    assert_eq!(first_release(&lab).await["paused"], false);
}

#[sqlx::test]
async fn a_failed_device_tries_again_only_after_a_decision(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    release(&pool, "1.5.5", "stable", false).await;
    set(&lab, "stable", json!({ "mode": "automatic" })).await;
    assert_eq!(offered(&lab).await, "1.5.5");
    // A pause also holds back a device without a failure.
    assert_eq!(change(&lab.root, "1.5.5", json!({ "paused": true })).await, StatusCode::NO_CONTENT);
    assert_eq!(offered(&lab).await, Value::Null);
    assert_eq!(change(&lab.root, "1.5.5", json!({ "paused": false })).await, StatusCode::NO_CONTENT);
    assert_eq!(offered(&lab).await, "1.5.5");
    assert_eq!(report(&lab, "1.5.5", "failed", "bad\u{7}disk").await, StatusCode::NO_CONTENT);
    // A repeated report is no second event.
    assert_eq!(report(&lab, "1.5.5", "failed", "bad\u{7}disk").await, StatusCode::NO_CONTENT);
    assert_eq!(lab.events("update.failed").await, [json!({ "version": "1.5.5", "reason": "baddisk" })]);
    assert_eq!(offered(&lab).await, Value::Null);

    let start = format!("/devices/{}/update", device_id(&lab).await);
    assert_eq!(lab.root.post(&start, json!({ "version": "1.5.5" })).await.status, StatusCode::NO_CONTENT);
    assert_eq!(offered(&lab).await, "1.5.5");

    assert_eq!(report(&lab, "1.5.5", "failed", "").await, StatusCode::NO_CONTENT);
    assert_eq!(change(&lab.root, "1.5.5", json!({ "paused": true })).await, StatusCode::NO_CONTENT);
    assert_eq!(change(&lab.root, "1.5.5", json!({ "paused": false })).await, StatusCode::NO_CONTENT);
    assert_eq!(offered(&lab).await, "1.5.5");

    // The start is used up by the result.
    set(&lab, "stable", json!({ "mode": "manual" })).await;
    assert_eq!(lab.root.post(&start, json!({ "version": "1.5.5" })).await.status, StatusCode::NO_CONTENT);
    assert_eq!(report(&lab, "1.5.5", "installed", "").await, StatusCode::NO_CONTENT);
    assert_eq!(offered(&lab).await, Value::Null);
    // Also by a failure, so resuming the release does not start it again.
    assert_eq!(lab.root.post(&start, json!({ "version": "1.5.5" })).await.status, StatusCode::NO_CONTENT);
    assert_eq!(offered(&lab).await, "1.5.5");
    assert_eq!(report(&lab, "1.5.5", "failed", "").await, StatusCode::NO_CONTENT);
    for paused in [true, false] {
        assert_eq!(change(&lab.root, "1.5.5", json!({ "paused": paused })).await, StatusCode::NO_CONTENT);
    }
    assert_eq!(offered(&lab).await, Value::Null);

    assert_eq!(report(&lab, "9.9.9", "installed", "").await, StatusCode::NOT_FOUND);
    assert_eq!(report(&lab, "1.5.5", "unsure", "").await, StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn a_failed_device_gives_itself_no_new_turn(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    release(&pool, "1.5.5", "stable", false).await;
    set(&lab, "stable", staged(&lab, 10).await).await;
    assert_eq!(offered(&lab).await, "1.5.5");
    for (result, reason) in [
        ("failed", "disk full"),
        ("installed", ""),
        ("failed", "network"),
        ("installed", "at last"),
        ("installed", ""),
        ("failed", ""),
    ] {
        assert_eq!(report(&lab, "1.5.5", result, reason).await, StatusCode::NO_CONTENT);
        let state = first_release(&lab).await;
        assert_eq!((&state["installed"], &state["failed"]), (&json!(0), &json!(1)), "{result} {reason}");
        assert_eq!(offered(&lab).await, Value::Null, "{result} {reason}");
    }
    assert_eq!(lab.events("update.installed").await, [] as [Value; 0]);
    // Also a device that has the version now stays counted, because only its word says so.
    assert_eq!(ask(&lab, "1.5.5", MSI).await["updates"], "none");
    assert_eq!(first_release(&lab).await["failed"], 1);
    assert_eq!(offered(&lab).await, Value::Null);
}

#[sqlx::test]
async fn a_device_that_stays_old_is_no_success(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    release(&pool, "1.5.5", "stable", false).await;
    others(&pool, "1.5.5", 2, true, true).await;
    set(&lab, "stable", staged(&lab, 10).await).await;
    assert_eq!(offered(&lab).await, "1.5.5");
    assert_eq!(report(&lab, "1.5.5", "installed", "").await, StatusCode::NO_CONTENT);
    // The same or a newer version fits to the report, and an unknown one says nothing.
    for version in ["1.5.5", "1.5.6", "newest"] {
        assert_eq!(ask(&lab, version, MSI).await["updates"], "none", "{version}");
    }
    assert_eq!(lab.events("update.failed").await, [] as [Value; 0]);
    assert_eq!(first_release(&lab).await["paused"], false);

    // It would take the same release for ever. So it counts as the third failure.
    for _ in 0..2 {
        assert_eq!(offered(&lab).await, Value::Null);
    }
    let failure = json!({ "version": "1.5.5", "reason": "The device still has version 1.5.4" });
    assert_eq!(lab.events("update.failed").await, [failure]);
    let state = first_release(&lab).await;
    assert_eq!((&state["paused"], &state["installed"], &state["failed"]), (&json!(true), &json!(0), &json!(3)));
    // Resuming lets it try once more.
    assert_eq!(change(&lab.root, "1.5.5", json!({ "paused": false })).await, StatusCode::NO_CONTENT);
    assert_eq!(offered(&lab).await, "1.5.5");
}

#[sqlx::test]
async fn a_withdrawn_release_is_not_offered(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    release(&pool, "1.5.5", "stable", false).await;
    release(&pool, "1.5.6", "stable", false).await;
    set(&lab, "stable", json!({ "mode": "automatic" })).await;
    sqlx::query("UPDATE update_releases SET withdrawn = true WHERE version = '1.5.6'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(offered(&lab).await, "1.5.5");
}

#[sqlx::test]
async fn only_the_device_itself_reports_a_result(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    release(&pool, "1.5.5", "stable", false).await;
    let body = json!({ "version": "1.5.5", "result": "installed" }).to_string();
    assert_eq!(lab.send("update-result", &key(2), &body).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(lab.root.get("/updates/results").await.body["total"], 0);

    // An offer to another device does not count.
    others(&pool, "1.5.5", 1, false, false).await;
    assert_eq!(report(&lab, "1.5.5", "failed", "").await, StatusCode::NOT_FOUND);
    assert_eq!(lab.root.get("/updates/results").await.body["total"], 1);
}

#[sqlx::test]
async fn a_group_administrator_sees_the_own_results_and_decides_nothing(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    release(&pool, "1.5.5", "stable", false).await;
    set(&lab, "stable", json!({ "mode": "automatic" })).await;
    assert_eq!(offered(&lab).await, "1.5.5");
    assert_eq!(report(&lab, "1.5.5", "failed", "disk full").await, StatusCode::NO_CONTENT);
    release(&pool, "1.5.6", "stable", false).await;
    let ada = add_user(&lab.root, "ada").await;
    let group = lab.root.post("/user-groups", json!({ "name": "Support" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let member = lab.root.call(Method::PUT, &format!("/user-groups/{group}/members/{ada}"), Value::Null).await;
    assert!(member.status.is_success(), "{}", member.body);
    let rights = lab
        .root
        .call(
            Method::PUT,
            &format!("/user-groups/{group}/rights/{ada}"),
            json!({ "rights": ["assign_devices"] }),
        )
        .await;
    assert!(rights.status.is_success(), "{}", rights.body);
    sqlx::query("INSERT INTO devices (id, rustdesk_id, uuid, owner_id, hostname, os) VALUES ($1, 'ada-pc', 'ada-uuid', $2, '', '')")
        .bind(Uuid::new_v4())
        .bind(ada.parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO update_results (device_id, version, failed) SELECT id, '1.5.6', false FROM devices WHERE rustdesk_id = 'ada-pc'")
        .execute(&pool)
        .await
        .unwrap();

    let devices = async |console: &Console, query: &str| {
        let body = console.get(&format!("/updates/results{query}")).await.body;
        let items = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["rustdesk_id"].as_str().unwrap().to_owned());
        let items: Vec<_> = items.collect();
        assert_eq!(body["total"], items.len());
        items
    };
    assert_eq!(devices(&lab.root, "").await, ["ada-pc", DEVICE]);
    assert_eq!(devices(&lab.root, "?failed=true").await, [DEVICE]);
    assert_eq!(devices(&lab.root, "?version=1.5.6").await, ["ada-pc"]);
    let ada = lab.root.signed_in("ada", PASSWORD).await;
    assert_eq!(devices(&ada, "").await, ["ada-pc"]);

    assert_eq!(change(&ada, "1.5.5", json!({ "paused": true })).await, StatusCode::FORBIDDEN);
    let start = format!("/devices/{}/update", device_id(&lab).await);
    assert_eq!(ada.post(&start, json!({ "version": "1.5.5" })).await.status, StatusCode::FORBIDDEN);
    assert_eq!(change(&lab.root, "9.9.9", json!({ "paused": true })).await, StatusCode::NOT_FOUND);
}
