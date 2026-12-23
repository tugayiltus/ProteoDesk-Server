//! Runs hbbs with a stand-in for the management service, a caller and a target that speak the stock protocol.
use axum::{http::HeaderMap, response::IntoResponse, routing::post, Json, Router};
use hbb_common::{
    futures_util::{SinkExt, StreamExt},
    protobuf::Message as _,
    rendezvous_proto::{
        rendezvous_message::Union, ConnType, ControlPermissions, ControlledContext, KeyExchange,
        PunchHoleRequest, RegisterPeer, RegisterPk, RendezvousMessage, RequestRelay,
    },
    sodiumoxide::crypto::{box_, secretbox, sign},
    tcp::FramedStream,
    tokio::{
        self,
        net::{TcpStream, UdpSocket},
        time::{sleep, timeout},
    },
};
use serde_json::{json, Value};
use std::{
    net::TcpListener,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

const SECRET: &str = "synthetic-service-secret-0123456789";
const TARGET: &str = "target-01";
const UUID: &str = "e4c181d0-41c7-4ae6-8ef0-36581b6b2b12";
/// Keyboard and files switched off.
const FORBIDDEN: u64 = 1 | 1 << 6;
const NOT_DECIDED: &str = "The server cannot check this connection now. Try again later.";
const SILENCE: Duration = Duration::from_millis(400);

fn allow() -> Reply {
    Reply::Json(
        200,
        json!({ "decision": "allow", "control_permissions": FORBIDDEN, "audit_ref": "ref-1" }),
    )
}

fn deny() -> Reply {
    Reply::Json(
        200,
        json!({ "decision": "deny", "message": "Not for this account." }),
    )
}

#[derive(Clone)]
enum Reply {
    Json(u16, Value),
    Text(&'static str),
    Late,
}

/// The stand-in: it answers every question alike and keeps the questions.
#[derive(Clone)]
struct Management {
    reply: Arc<Mutex<Reply>>,
    asked: Arc<Mutex<Vec<(String, Value)>>>,
}

async fn answer(it: Management, headers: HeaderMap, body: Value) -> impl IntoResponse {
    let secret = headers["authorization"].to_str().unwrap().to_owned();
    it.asked.lock().unwrap().push((secret, body));
    let reply = it.reply.lock().unwrap().clone();
    match reply {
        Reply::Json(status, body) => (status.try_into().unwrap(), body.to_string()),
        Reply::Text(text) => (axum::http::StatusCode::OK, text.to_owned()),
        Reply::Late => {
            sleep(Duration::from_secs(4)).await;
            (
                axum::http::StatusCode::OK,
                json!({ "decision": "allow", "control_permissions": 0, "audit_ref": "late" })
                    .to_string(),
            )
        }
    }
}

struct Lab {
    hbbs: Child,
    _folder: tempfile::TempDir,
    _ports: TcpListener,
    port: u16,
    key: String,
    server_pk: sign::PublicKey,
    management: Management,
    target: UdpSocket,
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.hbbs.kill().unwrap();
        self.hbbs.wait().unwrap();
    }
}

fn hbbs(folder: &tempfile::TempDir, port: u16, key: &str, settings: &[(&str, &str)]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_hbbs"))
        .args(["-p", &port.to_string(), "-b", "127.0.0.1", "-k", key])
        .current_dir(folder.path())
        .env("HOME", folder.path())
        .envs(settings.iter().copied())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// hbbs also uses the port below and the port two above, and opens them shared, so a second hbbs
/// on them would not fail. The returned socket keeps the block for one test until it is dropped.
fn free_port() -> (u16, TcpListener) {
    let first = 20_000 + (std::process::id() % 2_500) as u16 * 4;
    for port in (first..30_000).chain(20_000..first).step_by(4) {
        let bind = |port| TcpListener::bind(("127.0.0.1", port));
        if let Ok(lock) = bind(port + 1) {
            if bind(port - 1).is_ok() && bind(port).is_ok() && bind(port + 2).is_ok() {
                return (port, lock);
            }
        }
    }
    panic!("no free ports");
}

impl Lab {
    async fn start(admission: bool, reply: Reply) -> Self {
        let management = Management {
            reply: Arc::new(Mutex::new(reply)),
            asked: Default::default(),
        };
        let it = management.clone();
        let app = Router::new().route(
            "/internal/v1/admission",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                answer(it.clone(), headers, body)
            }),
        );
        let service =
            axum::Server::bind(&"127.0.0.1:0".parse().unwrap()).serve(app.into_make_service());
        let url = format!("http://{}/internal/v1/admission", service.local_addr());
        tokio::spawn(service);

        let (server_pk, server_sk) = sign::gen_keypair();
        let folder = tempfile::tempdir().unwrap();
        let (port, lock) = free_port();
        let settings = [
            ("PROTEODESK_ADMISSION_URL", url.as_str()),
            ("PROTEODESK_ADMISSION_SECRET", SECRET),
        ];
        let hbbs = hbbs(
            &folder,
            port,
            &base64::encode(server_sk.0),
            if admission { &settings } else { &[] },
        );
        let target = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        target.connect(("127.0.0.1", port)).await.unwrap();
        let lab = Self {
            hbbs,
            _folder: folder,
            _ports: lock,
            port,
            key: base64::encode(server_pk.0),
            server_pk,
            management,
            target,
        };
        lab.register().await;
        lab
    }

    /// The target registers like the stock client: ID, key, ID again. Repeats until hbbs is up.
    async fn register(&self) {
        let mut hello = RendezvousMessage::new();
        hello.set_register_peer(RegisterPeer {
            id: TARGET.into(),
            ..Default::default()
        });
        let mut key = RendezvousMessage::new();
        key.set_register_pk(RegisterPk {
            id: TARGET.into(),
            uuid: b"target-uuid"[..].to_vec().into(),
            pk: vec![7; 32].into(),
            ..Default::default()
        });
        for _ in 0..100 {
            // Sending fails while nothing listens on the port.
            let _ = self.target.send(&hello.write_to_bytes().unwrap()).await;
            match self.at_target(Duration::from_millis(200)).await {
                Some(Union::RegisterPeerResponse(reply)) if !reply.request_pk => return,
                Some(Union::RegisterPeerResponse(_)) => {
                    self.target
                        .send(&key.write_to_bytes().unwrap())
                        .await
                        .unwrap();
                    self.at_target(Duration::from_secs(1))
                        .await
                        .expect("the key is accepted");
                }
                _ => sleep(Duration::from_millis(50)).await,
            }
        }
        panic!("hbbs did not register the target");
    }

    async fn at_target(&self, wait: Duration) -> Option<Union> {
        let mut buffer = [0; 2048];
        let size = timeout(wait, self.target.recv(&mut buffer))
            .await
            .ok()?
            .ok()?;
        RendezvousMessage::parse_from_bytes(&buffer[..size])
            .unwrap()
            .union
    }

    fn questions(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.management.asked.lock().unwrap())
    }

    fn answer_with(&self, reply: Reply) {
        *self.management.reply.lock().unwrap() = reply;
    }

    fn punch(&self) -> RendezvousMessage {
        let mut message = RendezvousMessage::new();
        message.set_punch_hole_request(PunchHoleRequest {
            id: TARGET.into(),
            token: "ada-token".into(),
            licence_key: self.key.clone(),
            conn_type: ConnType::FILE_TRANSFER.into(),
            ..Default::default()
        });
        message
    }

    async fn connect(&self) -> FramedStream {
        FramedStream::from(
            TcpStream::connect(("127.0.0.1", self.port)).await.unwrap(),
            ([127, 0, 0, 1], self.port).into(),
        )
    }

    /// The stock key exchange (client/src/common.rs, key_exchange).
    async fn secured(&self) -> FramedStream {
        let mut stream = self.connect().await;
        let Some(Union::KeyExchange(offer)) = received(&mut stream).await else {
            panic!("no key exchange offered");
        };
        let their_pk =
            sign::verify(&offer.keys[0], &self.server_pk).expect("signed with the server key");
        let (our_pk, our_sk) = box_::gen_keypair();
        let key = secretbox::gen_key();
        let sealed = box_::seal(
            &key.0,
            &box_::Nonce([0; box_::NONCEBYTES]),
            &box_::PublicKey(their_pk.try_into().unwrap()),
            &our_sk,
        );
        let mut answer = RendezvousMessage::new();
        answer.set_key_exchange(KeyExchange {
            keys: vec![our_pk.0.to_vec().into(), sealed.into()],
            ..Default::default()
        });
        stream.send(&answer).await.unwrap();
        stream.set_key(key);
        stream
    }

    /// Sends one request and returns the answer to the caller, if one comes.
    async fn call(&self, websocket: bool, message: &RendezvousMessage) -> Option<Union> {
        if !websocket {
            let mut stream = self.secured().await;
            stream.send(message).await.unwrap();
            return received(&mut stream).await;
        }
        let url = format!("ws://127.0.0.1:{}", self.port + 2);
        let (mut stream, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        stream
            .send(tungstenite::Message::Binary(
                message.write_to_bytes().unwrap().into(),
            ))
            .await
            .unwrap();
        let reply = timeout(Duration::from_secs(4), stream.next())
            .await
            .ok()??
            .ok()?;
        RendezvousMessage::parse_from_bytes(&reply.into_data())
            .unwrap()
            .union
    }
}

async fn received(stream: &mut FramedStream) -> Option<Union> {
    let bytes = stream.next_timeout(4_000).await?.ok()?;
    RendezvousMessage::parse_from_bytes(&bytes).unwrap().union
}

/// Whether the server closed the connection. A server that only stays silent is not enough.
async fn closed(stream: &mut FramedStream) -> bool {
    let answer = timeout(Duration::from_secs(4), stream.next()).await;
    matches!(answer, Ok(None | Some(Err(_))))
}

/// Everything a caller could try to pass on to the target.
fn relay() -> RendezvousMessage {
    let mut message = RendezvousMessage::new();
    message.set_request_relay(RequestRelay {
        id: TARGET.into(),
        uuid: UUID.into(),
        token: "ada-token".into(),
        control_permissions: Some(ControlPermissions {
            permissions: 2,
            ..Default::default()
        })
        .into(),
        controlled_context: Some(ControlledContext {
            conn_audit_ref: "forged".into(),
            ..Default::default()
        })
        .into(),
        ..Default::default()
    });
    message
}

fn text_for_caller(answer: Option<Union>) -> String {
    match answer {
        Some(Union::PunchHoleResponse(reply)) if reply.socket_addr.is_empty() => {
            reply.other_failure
        }
        Some(Union::RelayResponse(reply)) => reply.refuse_reason,
        other => panic!("not a refusal: {other:?}"),
    }
}

/// Permissions and audit reference in the message to the target, and its token if it has one.
fn passed_on(message: Option<Union>) -> (&'static str, Option<u64>, Option<String>, String) {
    let (kind, permissions, context, token) = match message {
        Some(Union::FetchLocalAddr(it)) => (
            "local",
            it.control_permissions,
            it.controlled_context,
            String::new(),
        ),
        Some(Union::PunchHole(it)) => (
            "punch",
            it.control_permissions,
            it.controlled_context,
            String::new(),
        ),
        Some(Union::RequestRelay(it)) => {
            assert_eq!(it.uuid, UUID);
            (
                "relay",
                it.control_permissions,
                it.controlled_context,
                it.token,
            )
        }
        other => panic!("not a connection request: {other:?}"),
    };
    let permissions = permissions.into_option().map(|it| it.permissions);
    (
        kind,
        permissions,
        context.into_option().map(|it| it.conn_audit_ref),
        token,
    )
}

fn question(request: &str, connection_type: Value, transport: &str) -> Value {
    json!({
        "target": TARGET, "token": "ada-token", "request": request, "connection_type": connection_type,
        "transport": transport, "address": "127.0.0.1",
    })
}

#[tokio::test]
async fn every_path_asks_and_passes_the_grant_on() {
    let lab = Lab::start(true, allow()).await;
    // hbbs asks a target in the same network for its local address. Over WebSocket it always sends PunchHole.
    let cases = [
        (
            false,
            lab.punch(),
            "local",
            question("punch_hole", json!("file_transfer"), "tcp"),
        ),
        (
            true,
            lab.punch(),
            "punch",
            question("punch_hole", json!("file_transfer"), "websocket"),
        ),
        (
            false,
            relay(),
            "relay",
            question("relay", Value::Null, "tcp"),
        ),
        (
            true,
            relay(),
            "relay",
            question("relay", Value::Null, "websocket"),
        ),
    ];
    for (websocket, message, kind, asked) in cases {
        let (_, at_target) = tokio::join!(
            timeout(Duration::from_secs(1), lab.call(websocket, &message)),
            lab.at_target(Duration::from_secs(2))
        );
        assert_eq!(
            passed_on(at_target),
            (kind, Some(FORBIDDEN), Some("ref-1".into()), String::new())
        );
        assert_eq!(lab.questions(), [(format!("Bearer {SECRET}"), asked)]);
    }
}

#[tokio::test]
async fn a_refusal_reaches_the_caller_and_not_the_target() {
    let lab = Lab::start(true, deny()).await;
    for websocket in [false, true] {
        for message in [lab.punch(), relay()] {
            assert_eq!(
                text_for_caller(lab.call(websocket, &message).await),
                "Not for this account."
            );
            assert!(lab.at_target(SILENCE).await.is_none());
        }
    }
    // The answer for an unknown device is the same.
    let mut unknown = lab.punch();
    unknown.mut_punch_hole_request().id = "nobody-01".into();
    assert_eq!(
        text_for_caller(lab.call(false, &unknown).await),
        "Not for this account."
    );
    // An allowed and a refused caller do not disturb each other.
    let mut waiting = lab.secured().await;
    assert_eq!(
        text_for_caller(lab.call(false, &lab.punch()).await),
        "Not for this account."
    );
    lab.answer_with(allow());
    waiting.send(&relay()).await.unwrap();
    assert_eq!(
        passed_on(lab.at_target(Duration::from_secs(2)).await).0,
        "relay"
    );
}

#[tokio::test]
async fn no_valid_answer_means_no_connection() {
    let lab = Lab::start(true, deny()).await;
    let bad = [
        Reply::Json(401, Value::Null),
        Reply::Json(404, Value::Null),
        // Not even when the body of an error says allow.
        Reply::Json(
            500,
            json!({ "decision": "allow", "control_permissions": 0, "audit_ref": "x" }),
        ),
        Reply::Json(
            302,
            json!({ "decision": "allow", "control_permissions": 0, "audit_ref": "x" }),
        ),
        Reply::Json(200, json!({ "decision": "maybe" })),
        Reply::Json(200, json!({ "decision": "allow" })),
        Reply::Json(
            200,
            json!({ "decision": "allow", "control_permissions": -1, "audit_ref": "x" }),
        ),
        Reply::Json(
            200,
            json!({ "decision": "allow", "control_permissions": 0 }),
        ),
        Reply::Json(200, json!({ "decision": "deny" })),
        Reply::Text(""),
        Reply::Text("allow"),
        Reply::Late,
    ];
    for (case, reply) in bad.into_iter().enumerate() {
        lab.answer_with(reply);
        let (punch, relay) = (lab.punch(), relay());
        let (first, second) = tokio::join!(lab.call(false, &punch), lab.call(true, &relay));
        assert!(
            lab.at_target(SILENCE).await.is_none(),
            "answer {case} reaches the target"
        );
        assert_eq!(text_for_caller(first), NOT_DECIDED, "answer {case}");
        assert_eq!(text_for_caller(second), NOT_DECIDED, "answer {case}");
    }
}

#[tokio::test]
async fn a_wrong_server_key_and_a_bad_relay_id_ask_nothing() {
    let lab = Lab::start(true, allow()).await;
    let mut message = lab.punch();
    message.mut_punch_hole_request().licence_key = "wrong".into();
    assert_eq!(text_for_caller(lab.call(false, &message).await), "");
    let mut message = relay();
    message.mut_request_relay().uuid = "\r\n".into();
    assert!(lab.call(false, &message).await.is_none());
    assert!(lab.questions().is_empty());
    assert!(lab.at_target(SILENCE).await.is_none());
}

#[tokio::test]
async fn clients_may_skip_the_key_exchange_but_not_break_it() {
    let lab = Lab::start(true, deny()).await;
    // The stock client without an account sends its request at once and skips the offer.
    let mut plain = lab.connect().await;
    plain.send(&lab.punch()).await.unwrap();
    assert!(matches!(
        received(&mut plain).await,
        Some(Union::KeyExchange(_))
    ));
    assert_eq!(
        text_for_caller(received(&mut plain).await),
        "Not for this account."
    );

    for keys in [
        vec![],
        vec![vec![1; 32]],
        vec![vec![1; 32], vec![2; 48]],
        vec![vec![1; 3], vec![2; 48]],
    ] {
        let mut broken = lab.connect().await;
        received(&mut broken).await.unwrap();
        let mut answer = RendezvousMessage::new();
        answer.set_key_exchange(KeyExchange {
            keys: keys.into_iter().map(Into::into).collect(),
            ..Default::default()
        });
        broken.send(&answer).await.unwrap();
        assert!(closed(&mut broken).await, "the connection stays open");
    }

    // After the exchange nothing is read in plain text.
    lab.questions();
    let mut mixed = lab.secured().await;
    mixed.2 = None;
    mixed.send(&lab.punch()).await.unwrap();
    assert!(closed(&mut mixed).await);
    assert!(lab.questions().is_empty());
}

#[tokio::test]
async fn without_the_setting_nothing_changes() {
    let lab = Lab::start(false, deny()).await;
    for (message, kind) in [(lab.punch(), "local"), (relay(), "relay")] {
        let mut stream = lab.connect().await;
        assert!(
            stream.next_timeout(300).await.is_none(),
            "a key exchange is offered"
        );
        stream.send(&message).await.unwrap();
        assert_eq!(
            passed_on(lab.at_target(Duration::from_secs(2)).await),
            (kind, None, None, String::new())
        );
    }
    assert!(lab.questions().is_empty());
}

#[tokio::test]
async fn an_incomplete_setting_stops_the_start() {
    let folder = tempfile::tempdir().unwrap();
    let (server_pk, server_sk) = sign::gen_keypair();
    let private = base64::encode(server_sk.0);
    let public = base64::encode(server_pk.0);
    let url = (
        "PROTEODESK_ADMISSION_URL",
        "http://127.0.0.1:9/internal/v1/admission",
    );
    let secret = ("PROTEODESK_ADMISSION_SECRET", SECRET);
    let bad: [(&str, &[(&str, &str)]); 5] = [
        (&private, &[url]),
        (&private, &[secret]),
        (
            &private,
            &[("PROTEODESK_ADMISSION_URL", "management:21114"), secret],
        ),
        (
            &private,
            &[("PROTEODESK_ADMISSION_URL", "not an address"), secret],
        ),
        (&public, &[url, secret]),
    ];
    for (key, settings) in bad {
        let (port, _lock) = free_port();
        let mut child = hbbs(&folder, port, key, settings);
        let mut ended = None;
        for _ in 0..100 {
            ended = child.try_wait().unwrap();
            if ended.is_some() {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        child.kill().unwrap();
        assert!(
            !ended.expect("hbbs keeps running").success(),
            "{settings:?}"
        );
    }
}
