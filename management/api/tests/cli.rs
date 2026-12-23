//! The command line tool against a running service.

mod common;

use std::net::SocketAddr;
use std::process::{Command, Output};

use axum::http::StatusCode;
use common::{Console, add_user, admin};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;

/// Runs the tool with only these two variables set.
async fn run(url: &str, token: &str, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_proteodesk"));
    command.env_clear().args(args);
    for (name, value) in [("PROTEODESK_URL", url), ("PROTEODESK_TOKEN", token)] {
        if !value.is_empty() {
            command.env(name, value);
        }
    }
    tokio::task::spawn_blocking(move || command.output().unwrap()).await.unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

async fn serve(root: &Console) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = root.app.clone().into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}")
}

async fn token(root: &Console, scopes: Value) -> String {
    let reply = root.post("/tokens", json!({ "name": "Script", "scopes": scopes, "days": 1 })).await;
    assert_eq!(reply.status, StatusCode::CREATED);
    reply.body["token"].as_str().unwrap().to_owned()
}

#[sqlx::test]
async fn assigns_a_device_again_and_again(pool: PgPool) {
    let root = admin(&pool).await;
    add_user(&root, "ada").await;
    root.post("/device-groups", json!({ "name": "Lab PCs" })).await;
    root.post("/address-books", json!({ "name": "Servers" })).await;
    sqlx::query("INSERT INTO devices (id, rustdesk_id, uuid, owner_id, hostname, os) SELECT gen_random_uuid(), 'pc-1', 'u', id, '', '' FROM users WHERE username = 'root'")
        .execute(&pool)
        .await
        .unwrap();
    let url = serve(&root).await;
    let secret = token(&root, json!(["assign", "address_books"])).await;
    let args = [
        "assign",
        "pc-1",
        "--user",
        "ada",
        "--device-group",
        "Lab PCs",
        "--address-book",
        "Servers",
        "--tag",
        "office",
        "--alias",
        "Front desk",
        "--note",
        "-",
    ];
    for _ in 0..2 {
        let output = run(&url, &secret, &args).await;
        assert!(output.status.success(), "{}", text(&output.stderr));
        assert_eq!(text(&output.stdout), "pc-1 is assigned as requested.\n");
    }
    let device = &root.get("/devices").await.body["items"][0];
    assert_eq!((&device["owner"], &device["device_group"]["name"]), (&json!("ada"), &json!("Lab PCs")));
    let entry: (String, String, Vec<String>) = sqlx::query_as("SELECT alias, note, tags FROM address_book_peers")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(entry, ("Front desk".to_owned(), "-".to_owned(), vec!["office".to_owned()]));

    for (args, reason) in [
        (&["assign", "pc-1", "--user", "nobody"][..], "There is no account with this user name"),
        (&["assign", "pc-2", "--user", "ada"][..], "This device is not known"),
    ] {
        let output = run(&url, &secret, args).await;
        assert_eq!(output.status.code(), Some(1));
        assert!(text(&output.stderr).contains(reason), "{}", text(&output.stderr));
    }
    let output = run(&url, "wrong", &["assign", "pc-1", "--user", "ada"]).await;
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("The API token is wrong, expired or revoked"));
}

#[tokio::test]
async fn wrong_use_is_explained_and_sends_nothing() {
    for args in [
        &[][..],
        &["remove"],
        &["assign"],
        &["assign", "pc-1"],
        &["assign", "--user", "ada"],
        &["assign", "pc-1", "--user"],
        &["assign", "pc-1", "--user", "ada", "--user", "ben"],
        &["assign", "pc-1", "--password", "synthetic"],
        &["assign", "pc-1", "--tag", "office"],
        &["assign", "pc-1", "pc-2", "--user", "ada"],
    ] {
        let output = run("https://127.0.0.1:1", "synthetic", args).await;
        assert_eq!(output.status.code(), Some(2), "{args:?}: {}", text(&output.stderr));
        assert!(text(&output.stderr).contains("usage: proteodesk assign"));
    }
    let help = run("", "", &["--help"]).await;
    assert!(help.status.success() && text(&help.stdout).contains("usage: proteodesk assign"));
}

#[tokio::test]
async fn the_token_travels_only_over_https_or_inside_this_computer() {
    let args = ["assign", "pc-1", "--user", "ada"];
    for (url, token, reason) in [
        ("", "synthetic", "PROTEODESK_URL is not set"),
        ("https://127.0.0.1:1", "", "PROTEODESK_TOKEN is not set"),
        ("http://192.0.2.1", "synthetic", "must start with https://"),
        ("http://localhost.example.com", "synthetic", "must start with https://"),
        ("http://localhost:1@192.0.2.1", "synthetic", "must start with https://"),
        ("ftp://127.0.0.1", "synthetic", "must start with https://"),
        ("127.0.0.1", "synthetic", "must start with https://"),
        ("https://127.0.0.1/console", "synthetic", "without a path"),
    ] {
        let output = run(url, token, &args).await;
        assert_eq!(output.status.code(), Some(1), "{url}");
        assert!(text(&output.stderr).contains(reason), "{url}: {}", text(&output.stderr));
    }
}

/// A server that is not the management service, or a proxy that sends requests elsewhere.
#[tokio::test]
async fn an_unexpected_answer_is_no_success() {
    use axum::Router;
    use axum::response::Redirect;
    use axum::routing::post;

    let app = Router::new()
        .route("/api/devices/cli", post(|| async { Redirect::temporary("/elsewhere") }))
        .route("/elsewhere", post(|| async {}));
    let page = Router::new().route("/api/devices/cli", post(|| async { "<html>\u{1b}[31mWelcome" }));
    for app in [app, page] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let output = run(&url, "synthetic", &["assign", "pc-1", "--user", "ada"]).await;
        assert_eq!(output.status.code(), Some(1));
        assert!(
            text(&output.stderr).contains("unexpected answer") && !text(&output.stderr).contains('\u{1b}'),
            "{}",
            text(&output.stderr)
        );
    }
}

/// Something other than TLS answers at the address, so the token is never sent.
#[tokio::test]
async fn https_needs_a_real_tls_server() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}", listener.local_addr().unwrap());
    let received = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut hello = [0; 4096];
        let length = stream.read(&mut hello).await.unwrap();
        stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await.unwrap();
        hello[..length].to_vec()
    });
    let output = run(&url, "synthetic-secret", &["assign", "pc-1", "--user", "ada"]).await;
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("cannot reach the management service"), "{}", text(&output.stderr));
    let received = received.await.unwrap();
    assert_eq!(received[0], 22, "a TLS handshake record");
    assert!(!received.windows(16).any(|part| part == b"synthetic-secret"));
}
