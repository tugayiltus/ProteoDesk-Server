//! What the service passes to the helper that updates the server (ADR-0021). A stand-in takes the place of the helper.

mod common;

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::{Console, PASSWORD, add_user, admin};
use proteodesk_management::ask_helper;
use proteodesk_management::maintenance::{self, Window};
use serde_json::{Value, json};
use sqlx::PgPool;
use tempfile::TempDir;
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

const SERVER: &str = "/updates/server";
const CHECK: &str = "/updates/server/check";
const HISTORY: &str = "/updates/server/history";
const RECOVER: &str = "/updates/server/recover";
const WINDOW: &str = "/updates/server/window";
const ID: &str = "7b0f1a52-6a52-4c39-9d0e-0d2f3a1f5c11";

/// Gives always the same answer, or none, and keeps the requests.
struct Stand {
    root: Console,
    /// Holds the socket until the end of the test.
    _folder: TempDir,
    answer: Arc<Mutex<Value>>,
    requests: Arc<Mutex<Vec<Value>>>,
}

impl Stand {
    async fn new(pool: &PgPool) -> Self {
        let folder = TempDir::new().unwrap();
        let socket = folder.path().join("helper.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (answer, requests) = (Arc::new(Mutex::new(Value::Null)), Arc::new(Mutex::new(Vec::new())));
        let (gives, takes) = (Arc::clone(&answer), Arc::clone(&requests));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (mut stream, mut text) = (stream.unwrap(), String::new());
                stream.read_to_string(&mut text).unwrap();
                takes.lock().unwrap().push(serde_json::from_str(&text).unwrap());
                let answer = gives.lock().unwrap().clone();
                if !answer.is_null() {
                    stream.write_all(answer.to_string().as_bytes()).unwrap();
                }
            }
        });
        let mut root = admin(pool).await;
        root.app = ask_helper(root.app, socket);
        Self {
            root,
            _folder: folder,
            answer,
            requests,
        }
    }

    fn answers(&self, answer: Value) {
        *self.answer.lock().unwrap() = answer;
    }

    fn requests(&self) -> Vec<Value> {
        std::mem::take(&mut self.requests.lock().unwrap())
    }

    async fn last_event(&self) -> Value {
        self.root.get("/audit").await.body["items"][0].clone()
    }
}

#[sqlx::test]
async fn an_administrator_updates_the_server_and_goes_back(pool: PgPool) {
    let stand = Stand::new(&pool).await;
    stand.answers(json!({ "status": { "version": "1.5.4", "run": null } }));
    let status = json!({ "helper": true, "version": "1.5.4", "run": null });
    assert_eq!(stand.root.get(SERVER).await.body, status);
    stand.answers(json!({ "history": [] }));
    assert_eq!(stand.root.get(HISTORY).await.body, json!([]));
    stand.answers(json!({ "check": { "version": "1.5.5", "lasting_changes": true } }));
    let checked = stand.root.post(CHECK, json!({ "version": "1.5.5" })).await;
    assert_eq!(checked.body, json!({ "version": "1.5.5", "lasting_changes": true }));
    let asked = [
        json!({ "request": "status" }),
        json!({ "request": "history" }),
        json!({ "request": "check", "version": "1.5.5" }),
    ];
    assert_eq!(stand.requests(), asked);

    stand.answers(json!({ "run": { "id": ID, "version": "1.5.5" } }));
    let started = stand.root.post(SERVER, json!({ "version": "1.5.5" })).await;
    assert_eq!((started.status, &started.body["id"]), (StatusCode::OK, &json!(ID)));
    let event = stand.last_event().await;
    assert_eq!((&event["action"], &event["target"]), (&json!("server_update.ordered"), &json!("1.5.5")));
    stand.root.post(SERVER, json!({ "version": "1.5.5", "accept_lasting_changes": true })).await;
    let [first, second] = stand.requests().try_into().unwrap();
    assert_eq!((&first["request"], &first["version"]), (&json!("apply"), &json!("1.5.5")));
    // An approval is never added by the service, and each order is a new one.
    assert_eq!(
        (&first["accept_lasting_changes"], &second["accept_lasting_changes"]),
        (&json!(false), &json!(true))
    );
    assert_ne!(first["id"], second["id"]);
    assert_eq!(first["by"], "root");

    assert_eq!(stand.root.post(RECOVER, json!({ "id": ID })).await.status, StatusCode::OK);
    assert_eq!(stand.requests(), [json!({ "request": "recover", "id": ID, "by": "root" })]);
    let event = stand.last_event().await;
    assert_eq!((&event["action"], &event["target"]), (&json!("server_update.recovery_ordered"), &json!(ID)));
}

#[sqlx::test]
async fn every_order_is_on_record_also_without_an_answer(pool: PgPool) {
    let stand = Stand::new(&pool).await;
    stand.answers(json!({ "refused": "Another update is running" }));
    for (path, body) in [(SERVER, json!({ "version": "1.5.5" })), (RECOVER, json!({ "id": ID }))] {
        let refused = stand.root.post(path, body).await;
        let expected = (StatusCode::CONFLICT, json!({ "error": "Another update is running" }));
        assert_eq!((refused.status, refused.body), expected);
        let event = stand.last_event().await;
        assert_eq!(
            (&event["action"], &event["changes"]["reason"]),
            (&json!("server_update.refused"), &json!("Another update is running"))
        );
    }
    // The helper can have started the update although nobody hears of it.
    stand.answers(Value::Null);
    let silent = stand.root.post(SERVER, json!({ "version": "1.5.6" })).await;
    assert_eq!(silent.status, StatusCode::SERVICE_UNAVAILABLE);
    let event = stand.last_event().await;
    assert_eq!((&event["action"], &event["target"]), (&json!("server_update.ordered"), &json!("1.5.6")));

    stand.requests();
    let command = json!({ "version": "1.5.5", "command": "id" });
    assert_eq!(stand.root.post(SERVER, command).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(stand.root.post(RECOVER, json!({ "id": "../1" })).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(stand.requests(), [] as [Value; 0]);
}

#[sqlx::test]
async fn only_global_administrators_reach_the_helper(pool: PgPool) {
    let stand = Stand::new(&pool).await;
    // An administrator of a group has rights in the console, but not over the server.
    let ada = add_user(&stand.root, "ada").await;
    let group = stand.root.post("/user-groups", json!({ "name": "Support" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for (path, body) in [("members", Value::Null), ("rights", json!({ "rights": ["assign_devices"] }))] {
        let reply = stand.root.call(Method::PUT, &format!("/user-groups/{group}/{path}/{ada}"), body).await;
        assert!(reply.status.is_success(), "{}", reply.body);
    }
    let ada = stand.root.signed_in("ada", PASSWORD).await;
    for (method, path, body) in [
        (Method::GET, SERVER, Value::Null),
        (Method::GET, HISTORY, Value::Null),
        (Method::POST, CHECK, json!({ "version": "1.5.5" })),
        (Method::POST, SERVER, json!({ "version": "1.5.5" })),
        (Method::POST, RECOVER, json!({ "id": ID })),
        (Method::GET, WINDOW, Value::Null),
        (Method::PUT, WINDOW, json!({ "window": null })),
    ] {
        assert_eq!(ada.call(method, path, body).await.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(stand.requests(), [] as [Value; 0]);
}

#[sqlx::test]
async fn a_missing_helper_is_told(pool: PgPool) {
    let mut root = admin(&pool).await;
    assert_eq!(root.get(SERVER).await.body, json!({ "helper": false }));
    let none = root.post(SERVER, json!({ "version": "1.5.5" })).await;
    assert_eq!(
        (none.status, none.body),
        (StatusCode::BAD_REQUEST, json!({ "error": "No update helper is configured" }))
    );

    let folder = TempDir::new().unwrap();
    root.app = ask_helper(root.app, folder.path().join("nobody.sock"));
    let silent = root.get(SERVER).await;
    let expected = (StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "The update helper does not answer" }));
    assert_eq!((silent.status, silent.body), expected);
}

/// A window on every day that starts and ends so many hours from now.
fn window(from: i64, to: i64) -> Value {
    let time = |hours: i64| {
        let time = OffsetDateTime::now_utc() + Duration::hours(hours);
        format!("{:02}:{:02}", time.hour(), time.minute())
    };
    json!({ "days": [1, 2, 3, 4, 5, 6, 7], "from": time(from), "to": time(to), "time_zone": "UTC" })
}

async fn set(console: &Console, window: &Value) -> StatusCode {
    console.call(Method::PUT, WINDOW, json!({ "window": window })).await.status
}

#[sqlx::test]
async fn an_update_waits_for_the_window_or_names_a_reason(pool: PgPool) {
    let stand = Stand::new(&pool).await;
    stand.answers(json!({ "run": { "id": ID, "version": "1.5.5" } }));
    assert_eq!(stand.root.get(WINDOW).await.body, json!({ "window": null, "open": true }));

    let closed = window(2, 4);
    assert_eq!(set(&stand.root, &closed).await, StatusCode::NO_CONTENT);
    let event = stand.last_event().await;
    assert_eq!(
        (&event["action"], &event["changes"]),
        (&json!("server_update.window_set"), &json!({ "window": { "from": null, "to": closed } }))
    );
    assert_eq!(stand.root.get(WINDOW).await.body, json!({ "window": closed, "open": false }));

    for wish in [
        json!({ "version": "1.5.5" }),
        json!({ "version": "1.5.5", "outside_window": " \n " }),
        json!({ "version": "1.5.5", "accept_lasting_changes": true }),
    ] {
        let refused = stand.root.post(SERVER, wish).await;
        assert_eq!(refused.status, StatusCode::CONFLICT);
        assert!(
            refused.body["error"].as_str().unwrap().contains("maintenance window is closed"),
            "{}",
            refused.body
        );
        let event = stand.last_event().await;
        assert_eq!((&event["action"], &event["target"]), (&json!("server_update.refused"), &json!("1.5.5")));
        assert_eq!(event["changes"]["reason"], refused.body["error"]);
    }
    assert_eq!(stand.requests(), [] as [Value; 0]);

    // The reason is on record, and the helper gets the same request as always.
    let urgent = json!({ "version": "1.5.5", "outside_window": "urgent\u{7} fix" });
    assert_eq!(stand.root.post(SERVER, urgent).await.status, StatusCode::OK);
    let event = stand.last_event().await;
    assert_eq!(
        (&event["action"], &event["changes"]),
        (
            &json!("server_update.ordered"),
            &json!({ "accept_lasting_changes": false, "outside_window": "urgent fix" })
        )
    );
    let [request] = stand.requests().try_into().unwrap();
    assert_eq!((&request["request"], &request["outside_window"]), (&json!("apply"), &Value::Null));
    // Going back does not wait.
    assert_eq!(stand.root.post(RECOVER, json!({ "id": ID })).await.status, StatusCode::OK);

    assert_eq!(set(&stand.root, &window(-2, 2)).await, StatusCode::NO_CONTENT);
    assert_eq!(stand.root.get(WINDOW).await.body["open"], true);
    assert_eq!(stand.root.post(SERVER, json!({ "version": "1.5.5" })).await.status, StatusCode::OK);
    let event = stand.last_event().await;
    assert_eq!(event["changes"], json!({ "accept_lasting_changes": false }));

    assert_eq!(set(&stand.root, &closed).await, StatusCode::NO_CONTENT);
    assert_eq!(set(&stand.root, &Value::Null).await, StatusCode::NO_CONTENT);
    assert_eq!(stand.root.post(SERVER, json!({ "version": "1.5.5" })).await.status, StatusCode::OK);
}

#[sqlx::test]
async fn a_window_needs_days_times_and_a_known_time_zone(pool: PgPool) {
    let root = admin(&pool).await;
    for (part, wrong) in [
        ("days", json!([])),
        ("days", json!([8])),
        ("days", json!([1, 1])),
        ("from", json!("24:00")),
        ("to", json!("20:00")),
        ("time_zone", json!("Europe/Atlantis")),
        ("time_zone", json!("")),
        ("zone", json!("UTC")),
    ] {
        let mut window = json!({ "days": [6], "from": "20:00", "to": "04:00", "time_zone": "Europe/Istanbul" });
        window[part] = wrong;
        assert_eq!(set(&root, &window).await, StatusCode::BAD_REQUEST, "{window}");
    }
    assert_eq!(root.call(Method::PUT, WINDOW, json!({})).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(root.get(WINDOW).await.body["window"], Value::Null);
}

/// The days, both times, and moments with whether the window is open.
type Case = (&'static [u8], &'static str, &'static str, &'static [(&'static str, bool)]);

/// The clocks in Berlin go from 02:00 to 03:00 on 2026-03-29 and from 03:00 back to 02:00 on 2026-10-25.
#[sqlx::test]
async fn a_window_follows_the_clocks_of_its_time_zone(pool: PgPool) {
    let all: &'static [u8] = &[1, 2, 3, 4, 5, 6, 7];
    let cases: [Case; 3] = [
        // Saturday night, over midnight and over the change.
        (
            &[6],
            "22:00",
            "04:00",
            &[
                ("2026-03-28T20:59:59Z", false),
                ("2026-03-28T21:00:00Z", true),
                ("2026-03-29T01:59:59Z", true),
                ("2026-03-29T02:00:00Z", false),
                ("2026-03-29T20:30:00Z", false),
                ("2026-04-04T19:59:59Z", false),
                ("2026-04-04T20:00:00Z", true),
            ],
        ),
        // Its start does not exist on this day.
        (
            all,
            "02:30",
            "04:00",
            &[
                ("2026-03-29T00:59:59Z", false),
                ("2026-03-29T01:00:00Z", true),
                ("2026-03-29T01:59:59Z", true),
                ("2026-03-29T02:00:00Z", false),
            ],
        ),
        // The hour that comes twice.
        (
            all,
            "02:00",
            "03:00",
            &[
                ("2026-10-24T23:59:59Z", false),
                ("2026-10-25T00:00:00Z", true),
                ("2026-10-25T01:59:59Z", true),
                ("2026-10-25T02:00:00Z", false),
            ],
        ),
    ];
    for (days, from, to, moments) in cases {
        let window = Window {
            days: days.to_vec(),
            from: from.to_owned(),
            to: to.to_owned(),
            time_zone: "Europe/Berlin".to_owned(),
        };
        for (moment, expected) in moments {
            let now = OffsetDateTime::parse(moment, &Rfc3339).unwrap();
            assert_eq!(maintenance::is_open(&pool, &window, now).await.unwrap(), *expected, "{from} {moment}");
        }
    }
}
