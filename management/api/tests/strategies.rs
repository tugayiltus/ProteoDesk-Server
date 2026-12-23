//! Strategies: one effective profile, revisions, delivery to proven devices and their reports (ADR-0012, ADR-0013).

mod common;
#[path = "common/device.rs"]
mod device;

use axum::http::{Method, StatusCode};
use common::{Console, PASSWORD, add_user};
use device::{Answer, DEVICE, Lab, key};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn put(console: &Console, path: &str, body: Value) -> common::Reply {
    console.call(Method::PUT, path, body).await
}

/// Creates a strategy and returns its ID.
async fn strategy(root: &Console, name: &str, options: Value) -> String {
    let reply = root.post("/strategies", json!({ "name": name, "options": options })).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    assert_eq!(reply.body["revision"], 1);
    reply.body["id"].as_str().unwrap().to_owned()
}

async fn assign(root: &Console, target: &str, strategy: Option<&str>) {
    let reply = put(root, &format!("{target}/strategy"), json!({ "strategy_id": strategy })).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.body);
}

/// Paths of the device, its owner and its new device group.
async fn targets(lab: &Lab) -> [String; 3] {
    let device = lab.device().await["id"].as_str().unwrap().to_owned();
    let users = lab.root.get("/users").await.body;
    let owner = users["items"][0]["id"].as_str().unwrap().to_owned();
    let group = lab.root.post("/device-groups", json!({ "name": "Desks" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let moved = lab
        .root
        .call(Method::PATCH, &format!("/devices/{device}"), json!({ "device_group_id": group }))
        .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
    [format!("/devices/{device}"), format!("/users/{owner}"), format!("/device-groups/{group}")]
}

async fn pending(lab: &Lab) -> Value {
    let (status, body) = lab.send("pending", &key(1), "{}").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["strategy"].clone()
}

async fn report(lab: &Lab, revision: i64, rejected: &[&str]) -> Answer {
    let body = json!({ "strategy": { "revision": revision, "rejected": rejected } }).to_string();
    lab.send("result", &key(1), &body).await
}

async fn applied(lab: &Lab, revision: i64) {
    assert_eq!(report(lab, revision, &[]).await, (StatusCode::NO_CONTENT, Value::Null));
}

async fn hint(lab: &Lab) -> Value {
    let body = json!({ "id": DEVICE, "uuid": format!("{DEVICE}-uuid"), "ver": 1_005_005, "modified_at": 0 }).to_string();
    let request = axum::http::Request::post("/api/heartbeat").body(axum::body::Body::from(body)).unwrap();
    let response = tower::ServiceExt::oneshot(lab.app.clone(), request).await.unwrap();
    let bytes = http_body_util::BodyExt::collect(response.into_body()).await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[sqlx::test]
async fn the_first_of_device_user_and_group_applies_alone(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let [device, user, group] = targets(&lab).await;
    let of_device = strategy(&lab.root, "Device", json!({ "enable-audio": "N" })).await;
    let of_user = strategy(&lab.root, "User", json!({ "enable-camera": "N" })).await;
    let of_group = strategy(&lab.root, "Group", json!({ "enable-tunnel": "N" })).await;

    // Each combination, with the one that has to win.
    for bits in 0..8 {
        assign(&lab.root, &device, (bits & 1 != 0).then_some(&of_device)).await;
        assign(&lab.root, &user, (bits & 2 != 0).then_some(&of_user)).await;
        assign(&lab.root, &group, (bits & 4 != 0).then_some(&of_group)).await;
        let expected = match bits {
            0 => (Value::Null, Value::Null, Value::Null),
            1 | 3 | 5 | 7 => (json!("device"), json!("Device"), json!({ "enable-audio": "N" })),
            2 | 6 => (json!("user"), json!("User"), json!({ "enable-camera": "N" })),
            _ => (json!("device_group"), json!("Group"), json!({ "enable-tunnel": "N" })),
        };
        let shown = lab.root.get(&format!("{device}/strategy")).await.body;
        assert_eq!(
            (shown["source"].clone(), shown["strategy"]["name"].clone(), shown["strategy"]["options"].clone()),
            expected,
            "{bits}"
        );
    }
}

#[sqlx::test]
async fn a_device_gets_a_revision_until_it_reports_it(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let [device, ..] = targets(&lab).await;
    assert_eq!(pending(&lab).await, Value::Null);
    let id = strategy(&lab.root, "Quiet", json!({ "enable-audio": "N" })).await;
    assign(&lab.root, &device, Some(&id)).await;

    let current = async || lab.root.get(&format!("{device}/strategy")).await.body["current"].clone();

    let offer = json!({ "revision": 1, "options": { "enable-audio": "N" } });
    assert_eq!(current().await, false);
    assert_eq!(pending(&lab).await, offer);
    assert_eq!(current().await, true);
    // A lost answer or a restart does not lose it.
    assert_eq!(pending(&lab).await, offer);
    let shown = lab.root.get(&format!("{device}/strategy")).await.body["delivery"].clone();
    assert_eq!((&shown["revision"], &shown["applied_revision"]), (&json!(1), &Value::Null));

    applied(&lab, 1).await;
    applied(&lab, 1).await;
    assert_eq!(pending(&lab).await, Value::Null);
    let shown = lab.root.get(&format!("{device}/strategy")).await.body["delivery"].clone();
    assert_eq!((&shown["applied_revision"], &shown["rejected"]), (&json!(1), &json!([])));
    assert_eq!(
        lab.events("strategy.apply").await,
        [json!({ "revision": 1, "strategy": "Quiet", "strategy_revision": 1, "rejected": [] })]
    );

    // What the device has is old as soon as its strategy changes or goes away.
    let louder = json!({ "name": "Quiet", "options": { "enable-audio": "Y" } });
    put(&lab.root, &format!("/strategies/{id}"), louder).await;
    assert_eq!(current().await, false);
    pending(&lab).await;
    assert_eq!(current().await, true);
    assign(&lab.root, &device, None).await;
    assert_eq!(current().await, false);
}

#[sqlx::test]
async fn a_partly_rejected_strategy_is_shown_and_can_be_rolled_back(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let [device, ..] = targets(&lab).await;
    let id = strategy(&lab.root, "Office", json!({ "enable-audio": "N" })).await;
    assign(&lab.root, &device, Some(&id)).await;
    pending(&lab).await;
    applied(&lab, 1).await;

    let changed = put(
        &lab.root,
        &format!("/strategies/{id}"),
        json!({ "name": "Office", "options": { "enable-camera": "N", "access-mode": "view" } }),
    )
    .await;
    assert_eq!((changed.status, &changed.body["revision"]), (StatusCode::OK, &json!(2)));
    // What the new revision no longer names goes back to the default.
    let offer = json!({ "revision": 2, "options": { "enable-audio": "", "enable-camera": "N", "access-mode": "view" } });
    assert_eq!(pending(&lab).await, offer);
    assert_eq!(report(&lab, 2, &["access-mode"]).await.0, StatusCode::NO_CONTENT);
    let shown = lab.root.get(&format!("{device}/strategy")).await.body["delivery"].clone();
    assert_eq!((&shown["applied_revision"], &shown["rejected"]), (&json!(2), &json!(["access-mode"])));

    let back = lab.root.post(&format!("/strategies/{id}/rollback"), json!({ "revision": 1 })).await;
    assert_eq!(
        (back.status, &back.body["revision"], &back.body["options"]),
        (StatusCode::OK, &json!(3), &json!({ "enable-audio": "N" }))
    );
    assert_eq!(
        pending(&lab).await,
        json!({ "revision": 3, "options": { "enable-audio": "N", "enable-camera": "", "access-mode": "" } })
    );

    let history = lab.root.get(&format!("/strategies/{id}/revisions")).await.body;
    let rows: Vec<_> = history["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["revision"].clone(), r["copied_from"].clone(), r["created_by"].clone()))
        .collect();
    assert_eq!(
        rows,
        [
            (json!(3), json!(1), json!("root")),
            (json!(2), Value::Null, json!("root")),
            (json!(1), Value::Null, json!("root"))
        ]
    );
    assert_eq!(
        lab.root.post(&format!("/strategies/{id}/rollback"), json!({ "revision": 9 })).await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test]
async fn a_device_that_was_away_gets_only_the_newest_revision(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let [device, ..] = targets(&lab).await;
    let id = strategy(&lab.root, "Office", json!({ "enable-audio": "N" })).await;
    assign(&lab.root, &device, Some(&id)).await;
    // Offered, perhaps applied, never reported.
    pending(&lab).await;
    for options in [json!({ "enable-camera": "N" }), json!({ "enable-tunnel": "N" })] {
        put(&lab.root, &format!("/strategies/{id}"), json!({ "name": "Office", "options": options })).await;
    }
    assert_eq!(
        pending(&lab).await,
        json!({ "revision": 2, "options": { "enable-audio": "", "enable-tunnel": "N" } })
    );
    // The late report of the old one does not count.
    assert_eq!(report(&lab, 1, &[]).await.0, StatusCode::CONFLICT);

    // An unreported reset is not forgotten by the next offer.
    put(
        &lab.root,
        &format!("/strategies/{id}"),
        json!({ "name": "Office", "options": { "enable-camera": "N" } }),
    )
    .await;
    assert_eq!(
        pending(&lab).await["options"],
        json!({ "enable-audio": "", "enable-tunnel": "", "enable-camera": "N" })
    );
    applied(&lab, 3).await;
    // A reported one is.
    put(
        &lab.root,
        &format!("/strategies/{id}"),
        json!({ "name": "Office", "options": { "enable-tunnel": "N" } }),
    )
    .await;
    assert_eq!(pending(&lab).await["options"], json!({ "enable-camera": "", "enable-tunnel": "N" }));
}

#[sqlx::test]
async fn without_a_strategy_the_options_go_back_once(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let [device, ..] = targets(&lab).await;
    let id = strategy(&lab.root, "Office", json!({ "enable-audio": "N" })).await;
    assign(&lab.root, &device, Some(&id)).await;
    pending(&lab).await;
    applied(&lab, 1).await;
    assert_eq!(
        lab.root.call(Method::DELETE, &format!("/strategies/{id}"), Value::Null).await.status,
        StatusCode::CONFLICT
    );
    assign(&lab.root, &device, None).await;
    assert_eq!(
        lab.root.call(Method::DELETE, &format!("/strategies/{id}"), Value::Null).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(pending(&lab).await, json!({ "revision": 2, "options": { "enable-audio": "" } }));
    applied(&lab, 2).await;
    assert_eq!(pending(&lab).await, Value::Null);
}

#[sqlx::test]
async fn a_new_key_starts_again(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let [device, ..] = targets(&lab).await;
    let id = strategy(&lab.root, "Office", json!({ "enable-audio": "N" })).await;
    assign(&lab.root, &device, Some(&id)).await;
    pending(&lab).await;
    applied(&lab, 1).await;
    // Perhaps another installation, which never had these options.
    lab.enroll(DEVICE, &key(2)).await;
    let (status, body) = lab.send("pending", &key(2), "{}").await;
    assert_eq!((status, &body["strategy"]["options"]), (StatusCode::OK, &json!({ "enable-audio": "N" })));
}

#[sqlx::test]
async fn only_a_verified_device_gets_a_hint_and_never_the_options(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let [device, ..] = targets(&lab).await;
    let id = strategy(&lab.root, "Office", json!({ "enable-audio": "N" })).await;
    assign(&lab.root, &device, Some(&id)).await;
    // Stock clients never prove their key.
    assert_eq!(hint(&lab).await, json!({}));
    assert_eq!(lab.send("pending", &key(2), "{}").await.0, StatusCode::UNAUTHORIZED);
    pending(&lab).await;
    assert_eq!(hint(&lab).await, json!({ "proteodesk_pending": true }));
    applied(&lab, 1).await;
    assert_eq!(hint(&lab).await, json!({}));
    put(&lab.root, &format!("/strategies/{id}"), json!({ "name": "Office", "options": {} })).await;
    assert_eq!(hint(&lab).await, json!({ "proteodesk_pending": true }));
    pending(&lab).await;
    applied(&lab, 2).await;
    assign(&lab.root, &device, None).await;
    assert_eq!(hint(&lab).await, json!({ "proteodesk_pending": true }));
}

#[sqlx::test]
async fn a_report_needs_its_own_proof_and_offered_options(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let [device, ..] = targets(&lab).await;
    // Nothing was offered yet.
    assert_eq!(report(&lab, 1, &[]).await.0, StatusCode::CONFLICT);
    let id = strategy(&lab.root, "Office", json!({ "enable-audio": "N" })).await;
    assign(&lab.root, &device, Some(&id)).await;
    pending(&lab).await;
    assert_eq!(report(&lab, 1, &["enable-camera"]).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(lab.send("result", &key(1), r#"{"strategy":{"revision":1}}"#).await.0, StatusCode::BAD_REQUEST);
    let body = r#"{"strategy":{"revision":1,"rejected":[]}}"#;
    assert_eq!(lab.send("result", &key(2), body).await.0, StatusCode::UNAUTHORIZED);
    assert_ne!(pending(&lab).await, Value::Null);
}

#[sqlx::test]
async fn options_are_checked(pool: PgPool) {
    let root = common::admin(&pool).await;
    let long = "x".repeat(2001);
    for options in [
        json!({ "api-server": "https://other.example.test" }),
        json!({ "2fa": "" }),
        json!({ "stop-service": "Y" }),
        json!({ "no-such-option": "Y" }),
        json!({ "enable-audio": "no" }),
        json!({ "enable-audio": "" }),
        json!({ "enable-audio": true }),
        json!({ "access-mode": "all" }),
        json!({ "temporary-password-length": "7" }),
        json!({ "auto-disconnect-timeout": "0" }),
        json!({ "direct-access-port": "70000" }),
        json!({ "whitelist": long }),
        json!({ "whitelist": "a\u{0}b" }),
    ] {
        let reply = root.post("/strategies", json!({ "name": "Bad", "options": options })).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{options}");
    }
    let all =
        json!({ "access-mode": "custom", "enable-audio": "Y", "auto-disconnect-timeout": "15", "direct-access-port": "21118", "whitelist": "192.0.2.0/24" });
    strategy(&root, "Good", all).await;
}

#[sqlx::test]
async fn names_are_unique_and_a_name_alone_makes_no_revision(pool: PgPool) {
    let root = common::admin(&pool).await;
    let id = strategy(&root, "Office", json!({ "enable-audio": "N" })).await;
    let other = strategy(&root, "Other", json!({})).await;
    assert_eq!(
        root.post("/strategies", json!({ "name": "OFFICE", "options": {} })).await.status,
        StatusCode::CONFLICT
    );
    assert_eq!(
        put(&root, &format!("/strategies/{other}"), json!({ "name": "office", "options": {} }))
            .await
            .status,
        StatusCode::CONFLICT
    );
    let renamed = put(
        &root,
        &format!("/strategies/{id}"),
        json!({ "name": "Home", "options": { "enable-audio": "N" } }),
    )
    .await;
    assert_eq!((renamed.status, &renamed.body["revision"]), (StatusCode::OK, &json!(1)));
    let list = root.get("/strategies").await.body;
    assert_eq!((&list["total"], &list["items"][0]["name"]), (&json!(2), &json!("Home")));
}

#[sqlx::test]
async fn only_global_administrators_reach_strategies(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let [device, user, group] = targets(&lab).await;
    let id = strategy(&lab.root, "Office", json!({})).await;
    // A group administrator with every right.
    let user_id = add_user(&lab.root, "ada").await;
    let team = lab.root.post("/user-groups", json!({ "name": "Team" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rights = json!({ "rights": ["view_members", "assign_devices"] });
    let given = put(&lab.root, &format!("/user-groups/{team}/rights/{user_id}"), rights).await;
    assert_eq!(given.status, StatusCode::NO_CONTENT, "{}", given.body);
    let ada = lab.root.signed_in("ada", PASSWORD).await;
    let assigned = [&device, &user, &group].map(|target| format!("{target}/strategy"));
    let others = [
        "/strategies".to_owned(),
        "/strategies/options".to_owned(),
        format!("/strategies/{id}/revisions"),
    ];
    for path in others.into_iter().chain(assigned) {
        assert_eq!(ada.get(&path).await.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(
        ada.post("/strategies", json!({ "name": "Mine", "options": {} })).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        ada.post(&format!("/strategies/{id}/rollback"), json!({ "revision": 1 })).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        put(&ada, &format!("/strategies/{id}"), json!({ "name": "Mine", "options": {} })).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        ada.call(Method::DELETE, &format!("/strategies/{id}"), Value::Null).await.status,
        StatusCode::FORBIDDEN
    );
    for target in [&device, &user, &group] {
        assert_eq!(
            put(&ada, &format!("{target}/strategy"), json!({ "strategy_id": id })).await.status,
            StatusCode::FORBIDDEN,
            "{target}"
        );
        let unknown = json!({ "strategy_id": "00000000-0000-4000-8000-000000000000" });
        assert_eq!(
            put(&lab.root, &format!("{target}/strategy"), unknown).await.status,
            StatusCode::NOT_FOUND,
            "{target}"
        );
    }
    assign(&lab.root, &group, Some(&id)).await;
    assert_eq!(lab.events("strategy.assign").await, [json!({ "strategy": { "from": null, "to": "Office" } })]);
}

#[sqlx::test]
async fn accounts_and_device_groups_show_their_own_strategy(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let [_, user, group] = targets(&lab).await;
    let id = strategy(&lab.root, "Office", json!({})).await;
    for target in [user, group] {
        let path = format!("{target}/strategy");
        assert_eq!(lab.root.get(&path).await.body, json!({ "strategy": null }));
        assign(&lab.root, &target, Some(&id)).await;
        assert_eq!(lab.root.get(&path).await.body, json!({ "strategy": { "id": id, "name": "Office" } }));
        assign(&lab.root, &target, None).await;
        assert_eq!(lab.root.get(&path).await.body, json!({ "strategy": null }));
    }
    for kind in ["users", "device-groups"] {
        let path = format!("/{kind}/00000000-0000-4000-8000-000000000000/strategy");
        assert_eq!(lab.root.get(&path).await.status, StatusCode::NOT_FOUND, "{path}");
    }
}

#[sqlx::test]
async fn the_listed_options_are_the_accepted_ones(pool: PgPool) {
    let lab = Lab::enrolled(&pool).await;
    let options = lab.root.get("/strategies/options").await.body["items"].as_array().unwrap().clone();
    assert!(options.contains(&json!({ "name": "enable-audio", "values": ["Y", "N"] })));
    assert!(options.contains(&json!({ "name": "auto-disconnect-timeout", "min": 1, "max": 1440 })));
    assert!(options.contains(&json!({ "name": "whitelist" })));
    let example = |option: &Value| {
        let value = match (&option["values"][0], &option["max"]) {
            (Value::String(value), _) => value.clone(),
            (_, Value::Number(max)) => max.to_string(),
            _ => "text".to_owned(),
        };
        (option["name"].as_str().unwrap().to_owned(), value.into())
    };
    let all: serde_json::Map<String, Value> = options.iter().map(example).collect();
    assert_eq!(all.len(), options.len());
    strategy(&lab.root, "Everything", all.into()).await;
}
