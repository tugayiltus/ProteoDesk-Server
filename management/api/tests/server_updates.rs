//! What the service passes to the helper that updates the server (ADR-0021). A stand-in takes the place of the helper.

mod common;

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use common::{Console, PASSWORD, add_user, admin};
use proteodesk_management::ask_helper;
use serde_json::{Value, json};
use sqlx::PgPool;
use tempfile::TempDir;

const SERVER: &str = "/updates/server";
const CHECK: &str = "/updates/server/check";
const HISTORY: &str = "/updates/server/history";
const RECOVER: &str = "/updates/server/recover";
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
