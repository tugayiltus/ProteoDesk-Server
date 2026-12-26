//! Runs hbbs behind a proxy that must never be asked. The stock source asks its maker for a new version at the start.
use std::{
    io::ErrorKind,
    net::{TcpListener, TcpStream},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

const START: Duration = Duration::from_secs(30);
/// The stock source asks before it opens its port.
const QUIET: Duration = Duration::from_secs(5);
const PORT: u16 = 32_101;

#[test]
fn hbbs_asks_nobody_for_updates() {
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    proxy.set_nonblocking(true).unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    let folder = tempfile::tempdir().unwrap();
    let mut hbbs = Command::new(env!("CARGO_BIN_EXE_hbbs"))
        .args(["-p", &PORT.to_string(), "-b", "127.0.0.1"])
        .current_dir(folder.path())
        .env("HOME", folder.path())
        .envs(["ALL_PROXY", "HTTP_PROXY", "HTTPS_PROXY"].map(|name| (name, &address)))
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let mut runs = false;
    while !runs && started.elapsed() < START {
        sleep(Duration::from_millis(100));
        runs = TcpStream::connect(("127.0.0.1", PORT)).is_ok();
    }
    sleep(QUIET);
    let asked = proxy.accept().map(|_| ()).map_err(|error| error.kind());
    hbbs.kill().unwrap();
    hbbs.wait().unwrap();
    assert!(runs, "hbbs did not start");
    assert_eq!(asked, Err(ErrorKind::WouldBlock), "hbbs asked for something");
}
