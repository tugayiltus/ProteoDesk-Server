//! How the helper updates the server (ADR-0021), with a stand-in for the installation.
#![cfg(unix)]

#[path = "common/publisher.rs"]
mod publisher;

use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use proteodesk_management::releases::Source;
use proteodesk_management::server_update::{Helper, Images, Installation, socket};
use publisher::{Bundle, DAY, Publisher, VERSION, manifest};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::Semaphore;
use uuid::Uuid;

const BEFORE: &str = "PROTEODESK_HBBS_IMAGE=example.org/proteodesk-hbbs@sha256:old\n\
    PROTEODESK_MANAGEMENT_IMAGE=example.org/proteodesk-management@sha256:old\nPROTEODESK_VERSION=1.5.4\n";
const MIGRATION: i64 = 19;
const NEW_MIGRATION: i64 = 20;
const STEPS: [&str; 6] = ["check_space", "fetch", "back_up", "test_backup", "replace 1.5.5", "check_health"];
/// Long enough for a slow computer. A test that works never waits for it.
const LIMIT: Duration = Duration::from_secs(30);

struct State {
    images: Images,
    migration: i64,
    /// Whether the new version changes the database.
    migrates: bool,
    /// The calls that do not work.
    broken: Vec<&'static str>,
    calls: Vec<String>,
}

/// The installation. Each update waits for a permit before it copies the images.
#[derive(Clone)]
struct Server(Arc<Mutex<State>>, Arc<Semaphore>);

impl Server {
    fn call(&self, name: &str) -> anyhow::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.calls.push(name.to_owned());
        anyhow::ensure!(!state.broken.contains(&name), "{name} does not work");
        Ok(())
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap().calls)
    }

    fn breaks(&self, calls: &[&'static str]) {
        self.0.lock().unwrap().broken = calls.to_vec();
    }
}

impl Installation for Server {
    async fn images(&self) -> anyhow::Result<Images> {
        Ok(self.0.lock().unwrap().images.clone())
    }

    async fn migration(&self) -> anyhow::Result<i64> {
        Ok(self.0.lock().unwrap().migration)
    }

    async fn check_space(&self, _: &Path) -> anyhow::Result<()> {
        self.call("check_space")
    }

    async fn back_up(&self, folder: &Path) -> anyhow::Result<()> {
        std::fs::write(folder.join("backup"), "")?;
        self.call("back_up")
    }

    async fn test_backup(&self, folder: &Path) -> anyhow::Result<i64> {
        assert!(folder.join("backup").exists());
        self.call("test_backup")?;
        // A backup that is not complete.
        Ok(if self.call("compare_backup").is_ok() { MIGRATION } else { 0 })
    }

    async fn fetch(&self, _: &Images) -> anyhow::Result<()> {
        self.1.acquire().await?.forget();
        self.call("fetch")
    }

    async fn replace(&self, images: &Images) -> anyhow::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.images = images.clone();
        if state.migrates && images.version() == VERSION {
            state.migration = NEW_MIGRATION;
        }
        drop(state);
        self.call(&format!("replace {}", images.version()))
    }

    async fn check_health(&self) -> anyhow::Result<()> {
        // Only the new version is ill.
        let new = self.0.lock().unwrap().images.version() == VERSION;
        self.call(if new { "check_health" } else { "check_old_health" })
    }

    async fn restore(&self, folder: &Path) -> anyhow::Result<()> {
        assert!(folder.join("backup").exists());
        self.call("restore")?;
        self.0.lock().unwrap().migration = MIGRATION;
        Ok(())
    }
}

struct Host {
    folder: TempDir,
    publisher: Publisher,
    server: Server,
    helper: Arc<Helper<Server>>,
}

impl Host {
    async fn new() -> Self {
        let (folder, publisher) = (TempDir::new().unwrap(), Publisher::new().await);
        let state = State {
            images: Images::parse(BEFORE).unwrap(),
            migration: MIGRATION,
            migrates: false,
            broken: Vec::new(),
            calls: Vec::new(),
        };
        let server = Server(Arc::new(Mutex::new(state)), Arc::new(Semaphore::new(Semaphore::MAX_PERMITS)));
        let helper = Self::helper(&folder, &publisher, &server);
        let host = Self {
            folder,
            publisher,
            server,
            helper,
        };
        host.release(json!({ "migrations": [{ "number": NEW_MIGRATION, "recoverable": true }] })).await;
        host
    }

    fn helper(folder: &TempDir, publisher: &Publisher, server: &Server) -> Arc<Helper<Server>> {
        let source = Source::new(std::fs::read(publisher.root(1)).unwrap(), folder.path().join("updates")).unwrap();
        Helper::new(server.clone(), source, folder.path().to_owned())
    }

    /// Publishes a signed release whose manifest has these changes.
    async fn release(&self, changes: Value) {
        let mut manifest = manifest();
        for (name, value) in changes.as_object().unwrap() {
            manifest[name] = value.clone();
        }
        let bundle = Bundle { manifest, ..Bundle::new(1) };
        self.publisher.publish(&self.folder.path().join("updates"), bundle).await;
    }

    async fn ask(&self, request: Value) -> Value {
        self.ask_as(request, false).await
    }

    async fn ask_as(&self, request: Value, is_root: bool) -> Value {
        let request = serde_json::from_value(request).unwrap();
        serde_json::to_value(self.helper.answer(request, is_root).await.unwrap()).unwrap()
    }

    async fn apply(&self, id: Uuid) -> Value {
        self.ask(json!({ "request": "apply", "id": id, "version": VERSION })).await
    }

    async fn last(&self) -> Value {
        self.ask(json!({ "request": "status" })).await["status"]["run"].clone()
    }

    /// The last update after its end.
    async fn ended(&self) -> Value {
        let wait = async {
            loop {
                let run = self.last().await;
                if !run["outcome"].is_null() {
                    return run;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(LIMIT, wait).await.expect("the update has no end")
    }

    fn version(&self) -> String {
        self.server.0.lock().unwrap().images.version().to_owned()
    }

    async fn is_refused(&self, reason: &str) {
        let refused = json!({ "refused": reason });
        assert_eq!(self.ask(json!({ "request": "check", "version": VERSION })).await, refused);
        assert_eq!(self.apply(Uuid::new_v4()).await, refused);
        assert_eq!(self.server.calls(), [""; 0], "{reason}");
        assert_eq!(self.ask(json!({ "request": "history" })).await, json!({ "history": [] }));
    }
}

#[tokio::test]
async fn a_signed_release_is_installed_step_by_step() {
    let host = Host::new().await;
    let checked = json!({ "check": { "version": VERSION, "lasting_changes": false } });
    assert_eq!(host.ask(json!({ "request": "check", "version": VERSION })).await, checked);
    assert_eq!(host.server.calls(), [""; 0]);

    let id = Uuid::new_v4();
    assert_eq!(host.apply(id).await["run"]["id"], json!(id));
    let run = host.ended().await;
    assert_eq!((&run["outcome"], &run["reason"]), (&json!("installed"), &Value::Null));
    let calls = host.server.calls();
    assert_eq!(calls.iter().filter(|call| *call != "compare_backup").collect::<Vec<_>>(), STEPS);

    // The part that the release does not name keeps its image.
    let images = host.server.images().await.unwrap().text();
    assert!(images.contains("PROTEODESK_HBBS_IMAGE=example.org/proteodesk-hbbs@sha256:old\n"), "{images}");
    let new = format!("PROTEODESK_MANAGEMENT_IMAGE=proteodesk-management@sha256:{}\n", "a1".repeat(32));
    assert!(images.contains(&new), "{images}");

    // The same request again starts nothing.
    assert_eq!(host.apply(id).await["run"]["outcome"], "installed");
    assert_eq!(host.server.calls(), [""; 0]);
    let refused = json!({ "refused": "This version is not newer than the installed one" });
    assert_eq!(host.apply(Uuid::new_v4()).await, refused);
}

#[tokio::test]
async fn a_release_that_does_not_fit_changes_nothing() {
    let host = Host::new().await;
    host.release(json!({ "updates_from": "1.5.4.1" })).await;
    host.is_refused("This version needs another version in between").await;
    for images in [
        json!([]),
        json!([{ "name": "example.org/other", "digest": format!("sha256:{}", "a1".repeat(32)) }]),
        json!([{ "name": "x\nPROTEODESK_VERSION=9/proteodesk-hbbs", "digest": format!("sha256:{}", "a1".repeat(32)) }]),
    ] {
        host.release(json!({ "images": images })).await;
        host.is_refused("The release has no images for this server").await;
    }
    let bundle = Bundle { lasts: -DAY, ..Bundle::new(1) };
    host.publisher.publish(&host.folder.path().join("updates"), bundle).await;
    host.is_refused("The metadata of the bundle has expired").await;

    let wrong = json!({ "refused": "The version is not valid" });
    assert_eq!(host.ask(json!({ "request": "check", "version": "../1" })).await, wrong);
}

#[tokio::test]
async fn a_lasting_change_needs_its_own_approval() {
    let host = Host::new().await;
    host.release(json!({ "migrations": [{ "number": NEW_MIGRATION }] })).await;
    let checked = host.ask(json!({ "request": "check", "version": VERSION })).await;
    assert_eq!(checked["check"]["lasting_changes"], true);
    let refused = host.apply(Uuid::new_v4()).await;
    assert!(refused["refused"].as_str().unwrap().contains("cannot be undone"), "{refused}");
    assert_eq!(host.server.calls(), [""; 0]);
    let accepted = json!({ "request": "apply", "id": Uuid::new_v4(), "version": VERSION, "accept_lasting_changes": true });
    host.ask(accepted).await;
    assert_eq!(host.ended().await["outcome"], "installed");

    // The database already has this change.
    let host = Host::new().await;
    host.release(json!({ "migrations": [{ "number": MIGRATION }] })).await;
    let checked = host.ask(json!({ "request": "check", "version": VERSION })).await;
    assert_eq!(checked["check"]["lasting_changes"], false);
}

#[tokio::test]
async fn a_failure_before_the_backup_leaves_everything() {
    for broken in ["check_space", "fetch"] {
        let host = Host::new().await;
        host.server.breaks(&[broken]);
        host.apply(Uuid::new_v4()).await;
        let run = host.ended().await;
        assert_eq!(run["outcome"], "failed", "{broken}");
        assert_eq!(host.version(), "1.5.4");
        let calls = host.server.calls();
        assert!(
            !calls.iter().any(|call| call.starts_with("replace") || call == "restore"),
            "{broken}: {calls:?}"
        );
        // There is nothing to go back from.
        let refused = json!({ "refused": "There is no update to go back from" });
        assert_eq!(host.ask(json!({ "request": "recover", "id": run["id"] })).await, refused);
    }
}

#[tokio::test]
async fn a_failure_after_it_brings_the_old_version_back() {
    for broken in ["back_up", "test_backup", "compare_backup", "replace 1.5.5", "check_health"] {
        for migrates in [false, true] {
            let host = Host::new().await;
            host.server.breaks(&[broken]);
            host.server.0.lock().unwrap().migrates = migrates;
            host.apply(Uuid::new_v4()).await;
            let run = host.ended().await;
            let reason = if broken == "compare_backup" {
                "the backup is not complete".to_owned()
            } else {
                format!("{broken} does not work")
            };
            assert_eq!((&run["outcome"], &run["reason"]), (&json!("recovered"), &json!(reason)));
            assert_eq!(host.server.images().await.unwrap().text(), BEFORE);
            // New data stays when the database did not change.
            let calls = host.server.calls();
            let was_replaced = calls.contains(&"replace 1.5.5".to_owned());
            assert_eq!(calls.contains(&"restore".to_owned()), migrates && was_replaced, "{calls:?}");
            assert!(calls.ends_with(&["replace 1.5.4".to_owned(), "check_old_health".to_owned()]), "{calls:?}");
        }
    }
}

#[tokio::test]
async fn an_administrator_can_go_back() {
    let host = Host::new().await;
    host.server.0.lock().unwrap().migrates = true;
    host.server.breaks(&["check_health", "check_old_health"]);
    let id = Uuid::new_v4();
    host.apply(id).await;
    assert_eq!(host.ended().await["outcome"], "not_recovered");

    host.server.breaks(&[]);
    let refused = json!({ "refused": "There is no update to go back from" });
    assert_eq!(host.ask(json!({ "request": "recover", "id": Uuid::new_v4() })).await, refused);
    host.ask(json!({ "request": "recover", "id": id })).await;
    assert_eq!(host.ended().await["outcome"], "recovered");

    // Also from an update that worked.
    let id = Uuid::new_v4();
    host.apply(id).await;
    assert_eq!(host.ended().await["outcome"], "installed");
    host.server.calls();
    host.ask(json!({ "request": "recover", "id": id, "by": "ada" })).await;
    let run = host.ended().await;
    assert_eq!(
        (&run["outcome"], &run["by"], &run["recovered_by"]),
        (&json!("recovered"), &Value::Null, &json!("ada"))
    );
    assert_eq!(host.server.calls(), ["restore", "replace 1.5.4", "check_old_health"]);
    // Once is enough.
    let again = host.ask(json!({ "request": "recover", "id": id })).await;
    assert_eq!(again["run"]["outcome"], "recovered");
    assert_eq!(host.server.calls(), [""; 0]);
}

#[tokio::test]
async fn an_old_backup_does_not_come_back() {
    let host = Host::new().await;
    let id = Uuid::new_v4();
    host.ask(json!({ "request": "apply", "id": id, "version": VERSION, "by": "root" })).await;
    assert_eq!(host.ended().await["by"], "root");
    host.server.calls();
    let file = host.folder.path().join("history.json");
    let started = |ago: Duration, outcome: &str| {
        let mut history: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let start = time::OffsetDateTime::now_utc() - ago;
        history[0]["started_at"] = json!(start.format(&time::format_description::well_known::Rfc3339).unwrap());
        history[0]["outcome"] = json!(outcome);
        std::fs::write(&file, history.to_string()).unwrap();
    };
    let (hour, recover) = (Duration::from_secs(3600), json!({ "request": "recover", "id": id }));
    let accepted = json!({ "request": "recover", "id": id, "accept_old_backup": true });
    let refused = json!({ "refused": "The update is too old. Only root can still go back, with the command on the host" });
    // Somebody can have repaired the server after going back failed.
    for outcome in ["installed", "not_recovered"] {
        started(25 * hour, outcome);
        assert_eq!(host.ask(recover.clone()).await, refused, "{outcome}");
        assert_eq!(host.ask(accepted.clone()).await, refused, "{outcome}");
        assert_eq!(host.ask_as(recover.clone(), true).await, refused, "{outcome}");
        assert_eq!(host.server.calls(), [""; 0], "{outcome}");
    }
    host.ask_as(accepted, true).await;
    assert_eq!(host.ended().await["outcome"], "recovered");
    started(23 * hour, "installed");
    host.ask(recover).await;
    assert_eq!(host.ended().await["outcome"], "recovered");
}

#[tokio::test]
async fn an_interrupted_update_has_an_end() {
    for (step, outcome) in [
        ("fetch", "failed"),
        ("back_up", "recovered"),
        ("replace", "recovered"),
        ("check_health", "recovered"),
        ("go_back", "recovered"),
    ] {
        let host = Host::new().await;
        host.apply(Uuid::new_v4()).await;
        host.ended().await;
        host.server.calls();
        // As a loss of power in this step leaves it.
        let file = host.folder.path().join("history.json");
        let mut history: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        (history[0]["step"], history[0]["outcome"]) = (json!(step), Value::Null);
        std::fs::write(&file, history.to_string()).unwrap();

        let helper = Host::helper(&host.folder, &host.publisher, &host.server);
        helper.resume().await.unwrap();
        assert_eq!(host.last().await["outcome"], outcome, "{step}");
        let went_back = host.server.calls().contains(&"replace 1.5.4".to_owned());
        assert_eq!(went_back, outcome == "recovered", "{step}");
        // The next start has nothing to do.
        helper.resume().await.unwrap();
        assert_eq!(host.server.calls(), [""; 0]);
    }
}

#[tokio::test]
async fn only_one_update_runs() {
    let host = Host::new().await;
    host.server.1.forget_permits(Semaphore::MAX_PERMITS);
    let id = Uuid::new_v4();
    host.apply(id).await;
    // A start after a loss of power has to know the step.
    let fetching = async {
        while host.last().await["step"] != "fetch" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(LIMIT, fetching).await.expect("the step is not on the disk");
    let busy = json!({ "refused": "Another update is running" });
    assert_eq!(host.apply(Uuid::new_v4()).await, busy);
    assert_eq!(host.ask(json!({ "request": "recover", "id": id })).await, busy);
    assert_eq!(host.apply(id).await["run"]["outcome"], Value::Null);
    host.server.1.add_permits(1);
    assert_eq!(host.ended().await["outcome"], "installed");
}

#[test]
fn only_known_settings_are_images() {
    let images = Images::parse(&format!("# comment\n\n{BEFORE}")).unwrap();
    assert_eq!((images.version(), images.text().as_str()), ("1.5.4", BEFORE));
    assert_eq!(images.references().count(), 2);
    for wrong in ["", "PROTEODESK_VERSION", "PROTEODESK_VERSION=new", "PROTEODESK_VERSION=1.5.4\nPATH=/tmp"] {
        assert!(Images::parse(wrong).is_err(), "{wrong}");
    }
}

#[tokio::test]
async fn the_socket_takes_only_known_requests() {
    let host = Host::new().await;
    let socket = host.folder.path().join("helper.sock");
    std::fs::write(&socket, "left by the last run").unwrap();
    let user = std::fs::metadata(host.folder.path()).unwrap().uid();
    let (helper, place) = (host.helper.clone(), socket.clone());
    tokio::spawn(async move { socket::serve(helper, &place, user).await });
    let status = json!({ "request": "status" });
    let answer = async {
        loop {
            if let Ok(answer) = socket::ask(&socket, &status).await {
                return answer;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let answer = tokio::time::timeout(LIMIT, answer).await.unwrap();
    assert_eq!(answer, json!({ "status": { "version": "1.5.4", "run": null } }));
    assert_eq!(std::fs::metadata(&socket).unwrap().mode() & 0o777, 0o600);
    let wrong = json!({ "refused": "The request is not valid" });
    for request in [json!({ "request": "run", "command": "id" }), json!({ "request": "apply", "version": VERSION })] {
        assert_eq!(socket::ask(&socket, &request).await.unwrap(), wrong);
    }
}
