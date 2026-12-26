//! Runs hbbs with two relays in two regions and looks at the relay that the target is told.
//! Linux only: the devices of the regions use different addresses of 127.0.0.0/8.
#![cfg(target_os = "linux")]
use hbb_common::{
    protobuf::Message as _,
    rendezvous_proto::{
        rendezvous_message::Union, PunchHoleRequest, RegisterPeer, RegisterPk, RendezvousMessage,
    },
    tcp::FramedStream,
    tokio::{
        self,
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpSocket, TcpStream, UdpSocket},
        time::{sleep, timeout},
    },
};
use std::{
    collections::HashSet,
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};

const EAST: &str = "127.0.1.1";
const WEST: &str = "127.0.2.1";
const NOWHERE: &str = "127.0.3.1";
/// hbbs looks at the relays every 3 seconds and waits up to 3 seconds for each.
const CHECKS: Duration = Duration::from_secs(10);

/// Accepts connections like a relay until it is dropped.
struct Relay(String, Option<TcpListener>);

impl Relay {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        Self(listener.local_addr().unwrap().to_string(), Some(listener))
    }
    fn stop(&mut self) {
        self.1 = None;
    }
    fn restart(&mut self) {
        self.1 = Some(TcpListener::bind(&self.0).unwrap());
    }
}

struct Lab {
    hbbs: Child,
    folder: tempfile::TempDir,
    _ports: TcpListener,
    port: u16,
    east: Relay,
    west: Relay,
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.hbbs.kill().unwrap();
        self.hbbs.wait().unwrap();
    }
}

fn regions(east: &str, west: &str) -> String {
    format!(
        r#"{{ "regions": [
            {{ "name": "east", "networks": ["127.0.1.0/24"], "relays": ["{east}"] }},
            {{ "name": "west", "networks": ["127.0.2.0/24"], "relays": ["{west}"] }}
        ] }}"#
    )
}

/// hbbs also uses the port below and the port two above. The returned socket keeps the block.
fn free_port() -> (u16, TcpListener) {
    for port in (31_001..32_000).step_by(4) {
        let bind = |port| TcpListener::bind(("127.0.0.1", port));
        if let Ok(lock) = bind(port + 1) {
            if bind(port - 1).is_ok() && bind(port).is_ok() && bind(port + 2).is_ok() {
                return (port, lock);
            }
        }
    }
    panic!("no free ports");
}

fn hbbs(folder: &tempfile::TempDir, port: u16, relays: &str) -> Child {
    Command::new(env!("CARGO_BIN_EXE_hbbs"))
        .args(["-p", &port.to_string(), "-b", "127.0.0.1", "-k", ""])
        .args(["-r", relays, "--relay-regions", "regions.json"])
        .current_dir(folder.path())
        .env("HOME", folder.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

impl Lab {
    fn start() -> Self {
        let (east, west) = (Relay::new(), Relay::new());
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(
            folder.path().join("regions.json"),
            regions(&east.0, &west.0),
        )
        .unwrap();
        let (port, lock) = free_port();
        Self {
            hbbs: hbbs(&folder, port, &format!("{},{}", east.0, west.0)),
            folder,
            _ports: lock,
            port,
            east,
            west,
        }
    }

    fn file(&self) -> PathBuf {
        self.folder.path().join("regions.json")
    }

    /// A target that registers like the stock client. Repeats until hbbs is up.
    async fn target(&self, id: &'static str, address: &str) -> Target {
        let socket = UdpSocket::bind((address, 0)).await.unwrap();
        socket.connect(("127.0.0.1", self.port)).await.unwrap();
        let target = Target { id, socket };
        let mut hello = RendezvousMessage::new();
        hello.set_register_peer(RegisterPeer {
            id: id.into(),
            ..Default::default()
        });
        let mut key = RendezvousMessage::new();
        key.set_register_pk(RegisterPk {
            id: id.into(),
            uuid: id.as_bytes().to_vec().into(),
            pk: vec![7; 32].into(),
            ..Default::default()
        });
        for _ in 0..100 {
            // Sending fails while nothing listens on the port.
            let _ = target.socket.send(&hello.write_to_bytes().unwrap()).await;
            match target.next(Duration::from_millis(200)).await {
                Some(Union::RegisterPeerResponse(reply)) if !reply.request_pk => return target,
                Some(Union::RegisterPeerResponse(_)) => {
                    let key = key.write_to_bytes().unwrap();
                    target.socket.send(&key).await.unwrap();
                    target.next(Duration::from_secs(1)).await;
                }
                _ => sleep(Duration::from_millis(50)).await,
            }
        }
        panic!("hbbs did not register {id}");
    }

    /// The relay that the target is told when the caller asks for it.
    async fn relay(&self, caller: &str, target: &Target) -> String {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind(format!("{caller}:0").parse().unwrap()).unwrap();
        let server: SocketAddr = ([127, 0, 0, 1], self.port).into();
        let mut stream = FramedStream::from(socket.connect(server).await.unwrap(), server);
        let mut message = RendezvousMessage::new();
        message.set_punch_hole_request(PunchHoleRequest {
            id: target.id.into(),
            ..Default::default()
        });
        stream.send(&message).await.unwrap();
        match target.next(Duration::from_secs(4)).await {
            Some(Union::PunchHole(it)) => it.relay_server,
            // Both devices have the same address.
            Some(Union::FetchLocalAddr(it)) => it.relay_server,
            other => panic!("not a punch hole: {other:?}"),
        }
    }

    /// Waits for the relay that the checks of hbbs lead to.
    async fn becomes(&self, caller: &str, target: &Target, relay: &str) -> bool {
        timeout(CHECKS, async {
            while self.relay(caller, target).await != relay {
                sleep(Duration::from_millis(300)).await;
            }
        })
        .await
        .is_ok()
    }

    async fn console(&self, command: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port - 1))
            .await
            .unwrap();
        stream.write_all(command.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    }
}

struct Target {
    id: &'static str,
    socket: UdpSocket,
}

impl Target {
    async fn next(&self, wait: Duration) -> Option<Union> {
        let mut buffer = [0; 2048];
        let size = timeout(wait, self.socket.recv(&mut buffer))
            .await
            .ok()?
            .ok()?;
        RendezvousMessage::parse_from_bytes(&buffer[..size])
            .unwrap()
            .union
    }
}

#[tokio::test]
async fn region_fallback_and_recovery() {
    let mut lab = Lab::start();
    let east = lab.target("target-east", EAST).await;
    let nowhere = lab.target("target-nowhere", NOWHERE).await;

    // Several times, because without regions hbbs gives the relays in turn.
    for _ in 0..4 {
        assert_eq!(lab.relay(WEST, &east).await, lab.east.0, "target first");
        assert_eq!(lab.relay(WEST, &nowhere).await, lab.west.0, "then caller");
    }
    // More than two, because a check can change the order of the list.
    let mut given = HashSet::new();
    for _ in 0..10 {
        given.insert(lab.relay("127.0.4.1", &nowhere).await);
    }
    assert_eq!(given.len(), 2, "without a region all relays are given");

    lab.east.stop();
    assert!(lab.becomes(EAST, &east, &lab.west.0).await, "fallback");
    for _ in 0..4 {
        assert_eq!(lab.relay(EAST, &east).await, lab.west.0);
    }
    lab.east.restart();
    assert!(lab.becomes(EAST, &east, &lab.east.0).await, "recovery");
    for _ in 0..4 {
        assert_eq!(lab.relay(WEST, &east).await, lab.east.0);
    }
}

#[tokio::test]
async fn reload_takes_a_good_file_and_keeps_the_old_regions_with_a_bad_one() {
    let lab = Lab::start();
    let east = lab.target("target-east", EAST).await;
    assert_eq!(lab.relay(WEST, &east).await, lab.east.0);

    std::fs::write(lab.file(), "{").unwrap();
    let answer = lab.console("reload-geo").await;
    assert!(answer.contains("old relay regions stay"), "{answer}");
    for _ in 0..4 {
        assert_eq!(lab.relay(WEST, &east).await, lab.east.0);
    }

    std::fs::write(lab.file(), regions(&lab.west.0, &lab.east.0)).unwrap();
    assert_eq!(lab.console("rg").await, "relay regions: 2 networks");
    assert!(lab.becomes(WEST, &east, &lab.west.0).await, "new regions");
    for _ in 0..4 {
        assert_eq!(lab.relay(WEST, &east).await, lab.west.0);
    }
    // The first address is the caller, the second the target.
    let answer = lab.console(&format!("tg {EAST} {WEST}")).await;
    assert_eq!(answer, format!("{:?}", lab.east.0));
}

#[test]
fn a_wrong_file_stops_the_start() {
    let folder = tempfile::tempdir().unwrap();
    let relay = "127.0.0.1:21117";
    std::fs::write(folder.path().join("regions.json"), regions(relay, "other")).unwrap();
    let (port, _lock) = free_port();
    let mut hbbs = hbbs(&folder, port, relay);
    for _ in 0..100 {
        if let Some(status) = hbbs.try_wait().unwrap() {
            assert!(!status.success());
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    hbbs.kill().unwrap();
    hbbs.wait().unwrap();
    panic!("hbbs started");
}
