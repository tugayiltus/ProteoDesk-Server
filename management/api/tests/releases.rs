//! Which releases the service takes (ADR-0011, ADR-0023). Every key is made during the test.

mod common;
#[path = "common/device.rs"]
mod device;

#[path = "common/publisher.rs"]
mod publisher;

use std::path::{Path, PathBuf};

use axum::http::{Method, StatusCode};
use common::{Console, PASSWORD, add_user, admin};
use device::{Lab, key};
use proteodesk_management::{keep_releases, releases::Source};
use publisher::{Bundle, CONTENT, DAY, PACKAGE, Publisher, VERSION, manifest};
use serde_json::{Value, json};
use sqlx::PgPool;
use tempfile::TempDir;

const METADATA: &str = "/updates/metadata";
const RELEASES: &str = "/updates/releases";
const NOT_TRUSTED: &str = "The bundle is not complete, was changed or is not signed with a trusted key";

/// What happens to one file of a bundle after it was signed.
type Change = fn(&Path);

struct Desk {
    publisher: Publisher,
    folder: TempDir,
    root: Console,
}

impl Desk {
    async fn new(pool: &PgPool) -> Self {
        let publisher = Publisher::new().await;
        let folder = TempDir::new().unwrap();
        let source = Source::new(std::fs::read(publisher.root(1)).unwrap(), folder.path().to_owned()).unwrap();
        let mut root = admin(pool).await;
        root.app = keep_releases(root.app, source);
        Self { publisher, folder, root }
    }

    async fn publish(&self, bundle: Bundle<'_>) {
        self.publisher.publish(self.folder.path(), bundle).await;
    }

    async fn import(&self) -> (StatusCode, Value) {
        let reply = self.root.post(RELEASES, json!({ "version": VERSION })).await;
        (reply.status, reply.body)
    }

    /// The import must fail for this reason, leave nothing behind and be in the audit log.
    async fn is_refused(&self, reason: &str, case: &str) {
        let (status, body) = self.import().await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{case}: {body}");
        assert!(body.to_string().contains(reason), "{case}: {body}");
        assert_eq!(self.root.get(RELEASES).await.body, json!({ "total": 0, "items": [] }), "{case}");
        assert!(!self.stored().exists(), "{case}");
        let audit = self.root.get("/audit").await.body;
        let event = &audit["items"][0];
        assert_eq!(event["action"], "update_release.refused", "{case}");
        assert_eq!((&event["target"], &event["changes"]), (&json!(VERSION), &json!({ "reason": reason })), "{case}");
    }

    fn stored(&self) -> PathBuf {
        self.folder.path().join("releases").join(VERSION)
    }

    /// The only file of the bundle in this folder whose name ends like this.
    fn incoming(&self, folder: &str, end: &str) -> PathBuf {
        let files = std::fs::read_dir(self.folder.path().join("incoming").join(folder)).unwrap();
        let mut files = files.map(|file| file.unwrap().path()).filter(|path| path.to_str().unwrap().ends_with(end));
        let file = files.next().unwrap();
        assert!(files.next().is_none());
        file
    }
}

#[sqlx::test]
async fn a_signed_release_is_kept_once(pool: PgPool) {
    let desk = Desk::new(&pool).await;
    desk.publish(Bundle::new(1)).await;
    let (status, body) = desk.import().await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(std::fs::read(desk.stored().join(PACKAGE)).unwrap(), CONTENT);

    let listed = desk.root.get(RELEASES).await.body;
    let release = &listed["items"][0];
    assert_eq!(
        (&listed["total"], &release["version"], &release["channel"]),
        (&json!(1), &json!(VERSION), &json!("stable"))
    );
    assert_eq!(release["manifest"]["packages"], manifest()["packages"]);
    // A migration without a statement and a release that does not say so.
    assert_eq!(release["manifest"]["migrations"], json!([{ "number": 20, "recoverable": false }]));
    assert_eq!(release["manifest"]["security"], json!(false));
    let audit = desk.root.get("/audit").await.body;
    assert_eq!(audit["items"][0]["action"], "update_release.added");
    assert_eq!(audit["items"][0]["target"], VERSION);

    assert_eq!(desk.import().await.0, StatusCode::CONFLICT);
    assert_eq!(std::fs::read(desk.stored().join(PACKAGE)).unwrap(), CONTENT);
}

#[sqlx::test]
async fn a_changed_bundle_is_refused(pool: PgPool) {
    let desk = Desk::new(&pool).await;
    let cases: [(&str, &str, &str, Change); 6] = [
        ("other content", "targets", PACKAGE, |file| {
            std::fs::write(file, b"\"synthetic pAckage\"").unwrap()
        }),
        ("shorter file", "targets", PACKAGE, |file| std::fs::write(file, &CONTENT[..5]).unwrap()),
        ("longer file", "targets", PACKAGE, |file| {
            std::fs::write(file, [CONTENT, b"!"].concat()).unwrap()
        }),
        ("no package", "targets", PACKAGE, |file| std::fs::remove_file(file).unwrap()),
        ("no metadata", "metadata", "timestamp.json", |file| std::fs::remove_file(file).unwrap()),
        ("no signature", "metadata", "timestamp.json", |file| {
            let mut role: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
            role["signatures"] = json!([]);
            std::fs::write(file, role.to_string()).unwrap();
        }),
    ];
    for (version, (case, folder, file, change)) in (1..).zip(cases) {
        desk.publish(Bundle::new(version)).await;
        change(&desk.incoming(folder, file));
        desk.is_refused(NOT_TRUSTED, case).await;
    }

    // The same bundle without a change is good, so each case failed for its own reason.
    desk.publish(Bundle::new(10)).await;
    assert_eq!(desk.import().await.0, StatusCode::CREATED);
}

#[sqlx::test]
async fn expired_and_older_metadata_is_refused(pool: PgPool) {
    let desk = Desk::new(&pool).await;
    desk.publish(Bundle { lasts: -DAY, ..Bundle::new(4) }).await;
    desk.is_refused("The metadata of the bundle has expired", "expired").await;

    // The service remembers what it saw, also when the release in it was not taken.
    desk.publish(Bundle {
        manifest: json!({}),
        ..Bundle::new(5)
    })
    .await;
    desk.is_refused("The release manifest is not valid", "empty manifest").await;
    desk.publish(Bundle::new(4)).await;
    desk.is_refused("The metadata of the bundle is older than the last accepted one", "older").await;
    desk.publish(Bundle::new(6)).await;
    assert_eq!(desk.import().await.0, StatusCode::CREATED);
}

#[sqlx::test]
async fn a_key_that_was_taken_away_stays_refused(pool: PgPool) {
    let desk = Desk::new(&pool).await;
    // The second root names another daily key. The bundle has it, so the change of the key is known now.
    desk.publish(Bundle {
        key: "next",
        root: 2,
        manifest: json!({}),
        ..Bundle::new(1)
    })
    .await;
    desk.is_refused("The release manifest is not valid", "new key").await;

    // Somebody with the old key leaves out the second root.
    desk.publish(Bundle::new(9)).await;
    desk.is_refused(NOT_TRUSTED, "old key").await;

    // A check that was interrupted after a file was deleted does not count.
    let trusted = desk.folder.path().join("trusted");
    std::fs::remove_file(trusted.join(".draft/root.json")).unwrap();
    std::fs::create_dir_all(trusted.join(".finished")).unwrap();
    desk.is_refused(NOT_TRUSTED, "old key after an interruption").await;

    desk.publish(Bundle {
        key: "next",
        root: 2,
        ..Bundle::new(2)
    })
    .await;
    assert_eq!(desk.import().await.0, StatusCode::CREATED);
}

#[sqlx::test]
async fn without_the_accepted_root_nothing_is_taken(pool: PgPool) {
    let desk = Desk::new(&pool).await;
    desk.publish(Bundle {
        manifest: json!({}),
        ..Bundle::new(1)
    })
    .await;
    desk.is_refused("The release manifest is not valid", "empty manifest").await;
    let trusted = desk.folder.path().join("trusted");
    let accepted: Vec<_> = std::fs::read_dir(&trusted)
        .unwrap()
        .map(|folder| folder.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with('.'))
        .collect();
    assert_eq!(accepted, ["1"]);
    std::fs::remove_file(trusted.join("1/root.json")).unwrap();
    desk.publish(Bundle::new(2)).await;
    assert_eq!(desk.import().await.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!desk.stored().exists());
}

#[sqlx::test]
async fn a_root_of_trust_from_somebody_else_is_refused(pool: PgPool) {
    let desk = Desk::new(&pool).await;
    let stranger = Publisher::new().await;
    stranger.publish(desk.folder.path(), Bundle::new(1)).await;
    desk.is_refused(NOT_TRUSTED, "stranger").await;
}

#[sqlx::test]
async fn a_signed_but_wrong_manifest_is_refused(pool: PgPool) {
    let desk = Desk::new(&pool).await;
    let package = |file: &str, kind: &str| json!([{ "platform": "windows", "architecture": "x86_64", "kind": kind, "file": file }]);
    let cases = [
        ("format", json!(2)),
        ("product", json!("rustdesk")),
        ("version", json!("1.5.4")),
        ("channel", json!("nightly")),
        ("updates_from", json!("first")),
        ("components", json!({ "client": "newest" })),
        ("packages", package("../ProteoDesk-1.5.5.msi", "msi")),
        ("packages", package(".msi", "msi")),
        ("packages", package(PACKAGE, "exe")),
        ("packages", package(PACKAGE, "")),
        (
            "packages",
            json!([{ "platform": "beos", "architecture": "x86_64", "kind": "msi", "file": PACKAGE }]),
        ),
        (
            "packages",
            json!([{ "platform": "windows", "architecture": "", "kind": "msi", "file": PACKAGE }]),
        ),
        ("images", json!([{ "name": "proteodesk-management", "digest": "latest" }])),
        (
            "images",
            json!([{ "name": "proteodesk-management", "digest": format!("sha256:{}", "A1".repeat(32)) }]),
        ),
        ("images", json!([{ "name": "", "digest": format!("sha256:{}", "a1".repeat(32)) }])),
    ];
    for (version, (field, value)) in (1..).zip(cases) {
        let mut manifest = manifest();
        manifest[field] = value;
        let case = format!("{field}: {}", manifest[field]);
        desk.publish(Bundle {
            manifest,
            ..Bundle::new(version)
        })
        .await;
        desk.is_refused("The release manifest is not valid", &case).await;
    }

    // A package that the manifest names but nobody signed.
    let mut manifest = manifest();
    manifest["packages"] = package("ProteoDesk-other.msi", "msi");
    desk.publish(Bundle { manifest, ..Bundle::new(50) }).await;
    desk.is_refused(NOT_TRUSTED, "not signed").await;

    let reply = desk.root.post(RELEASES, json!({ "version": "1.5.6" })).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(reply.body.to_string().contains("does not contain this version"), "{}", reply.body);
    let reply = desk.root.post(RELEASES, json!({ "version": "../1.5.5" })).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(reply.body.to_string().contains("two to four numbers"), "{}", reply.body);
}

#[sqlx::test]
async fn only_administrators_take_releases_and_only_with_a_folder(pool: PgPool) {
    let desk = Desk::new(&pool).await;
    desk.publish(Bundle::new(1)).await;
    // She manages a user group, but releases belong to global administrators.
    let ada = add_user(&desk.root, "ada").await;
    let group = desk.root.post("/user-groups", json!({ "name": "Support" })).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rights = json!({ "rights": ["view_members", "manage_members"] });
    let given = desk.root.call(Method::PUT, &format!("/user-groups/{group}/rights/{ada}"), rights).await;
    assert!(given.status.is_success(), "{}", given.body);
    let ada = desk.root.signed_in("ada", PASSWORD).await;
    assert_eq!(ada.post(RELEASES, json!({ "version": VERSION })).await.status, StatusCode::FORBIDDEN);
    assert_eq!(ada.get(RELEASES).await.status, StatusCode::FORBIDDEN);
    assert_eq!(ada.post(METADATA, Value::Null).await.status, StatusCode::FORBIDDEN);

    let without = Console::new(&pool).signed_in("root", PASSWORD).await;
    assert_eq!(
        without.post(RELEASES, json!({ "version": VERSION })).await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(without.get(RELEASES).await.body["total"], 0);
    assert_eq!(desk.import().await.0, StatusCode::CREATED);
}

#[sqlx::test]
async fn a_proven_device_gets_the_files_of_a_release(pool: PgPool) {
    let publisher = Publisher::new().await;
    let folder = TempDir::new().unwrap();
    let source = Source::new(std::fs::read(publisher.root(1)).unwrap(), folder.path().to_owned()).unwrap();
    let mut lab = Lab::enrolled(&pool).await;
    let ask = async |lab: &Lab, seed: u8, part: &str, name: &str| {
        let body = json!({ "version": VERSION, "part": part, "name": name }).to_string();
        lab.send("update-file", &key(seed), &body).await
    };
    assert_eq!(ask(&lab, 1, "targets", PACKAGE).await.0, StatusCode::NOT_FOUND);
    lab.app = keep_releases(lab.app, source);
    lab.root.app = lab.app.clone();
    publisher
        .publish(
            folder.path(),
            Bundle {
                key: "next",
                root: 2,
                ..Bundle::new(1)
            },
        )
        .await;
    assert_eq!(ask(&lab, 1, "metadata", "timestamp.json").await.0, StatusCode::NOT_FOUND);
    assert_eq!(lab.root.post(RELEASES, json!({ "version": VERSION })).await.status, StatusCode::CREATED);

    assert_eq!(lab.events("update_release.added").await, [json!({ "channel": "stable", "packages": 1 })]);
    assert_eq!(lab.device().await["verified"], true);

    // The same list can be taken again. Devices get the one that was taken last.
    assert_eq!(lab.root.post(METADATA, Value::Null).await.status, StatusCode::NO_CONTENT);
    // A package needs an offer. One to another device does not count.
    sqlx::query(
        "WITH other AS (INSERT INTO devices (id, rustdesk_id, uuid, owner_id, hostname, os) \
         SELECT gen_random_uuid(), 'other', 'other', owner_id, '', '' FROM devices LIMIT 1 RETURNING id) \
         INSERT INTO update_offers (device_id, version, staged) SELECT id, $1, false FROM other",
    )
    .bind(VERSION)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(ask(&lab, 1, "targets", PACKAGE).await.0, StatusCode::NOT_FOUND);
    let policy = json!({ "policy": { "channel": "stable", "rule": { "mode": "automatic" } } });
    assert_eq!(lab.root.call(Method::PUT, "/update-policy", policy).await.status, StatusCode::NO_CONTENT);
    let machine = json!({ "version": "1.5.0", "platform": "windows", "architecture": "x86_64", "kind": "msi" }).to_string();
    let offer = json!({ "updates": "available", "mode": "automatic", "version": VERSION, "file": PACKAGE });
    assert_eq!(lab.send("update-check", &key(1), &machine).await.1, offer);

    let content: Value = serde_json::from_slice(CONTENT).unwrap();
    assert_eq!(ask(&lab, 1, "targets", PACKAGE).await, (StatusCode::OK, content.clone()));
    let hashed = format!("{}.{PACKAGE}", "a1".repeat(32));
    assert_eq!(ask(&lab, 1, "targets", &hashed).await, (StatusCode::OK, content));
    let (_, kept) = ask(&lab, 1, "targets", &format!("release-{VERSION}.json")).await;
    assert_eq!(kept, manifest());
    for (name, role) in [
        ("1.root.json", "root"),
        ("2.root.json", "root"),
        ("timestamp.json", "timestamp"),
        ("1.snapshot.json", "snapshot"),
        ("1.targets.json", "targets"),
    ] {
        let (status, body) = ask(&lab, 1, "metadata", name).await;
        assert_eq!((status, &body["signed"]["_type"]), (StatusCode::OK, &json!(role)), "{name}");
    }

    std::fs::write(folder.path().join("releases/secret.json"), "{}").unwrap();
    std::fs::write(folder.path().join("secret.json"), "{}").unwrap();
    let hidden = format!("{}.../secret.json", "a1".repeat(32));
    for (part, name) in [
        ("targets", "../secret.json"),
        ("targets", hidden.as_str()),
        ("targets", ""),
        ("metadata", "../../secret.json"),
        ("metadata", PACKAGE),
    ] {
        assert_eq!(ask(&lab, 1, part, name).await.0, StatusCode::NOT_FOUND, "{part} {name}");
    }
    assert_eq!(ask(&lab, 2, "targets", PACKAGE).await.0, StatusCode::UNAUTHORIZED);

    // The offer from before does not help when the release is stopped.
    for (stop, go) in [("paused_at = now()", "paused_at = NULL"), ("withdrawn = true", "withdrawn = false")] {
        for (change, status) in [(stop, StatusCode::NOT_FOUND), (go, StatusCode::OK)] {
            sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE update_releases SET {change}")))
                .execute(&pool)
                .await
                .unwrap();
            assert_eq!(ask(&lab, 1, "targets", PACKAGE).await.0, status, "{change}");
        }
    }
    assert_eq!(ask(&lab, 1, "metadata", "timestamp.json").await.0, StatusCode::OK);
}

#[sqlx::test]
async fn a_device_that_never_ends_gets_no_more_packages(pool: PgPool) {
    const LIMIT: usize = 10;
    let publisher = Publisher::new().await;
    let folder = TempDir::new().unwrap();
    let source = Source::new(std::fs::read(publisher.root(1)).unwrap(), folder.path().to_owned()).unwrap();
    let mut lab = Lab::enrolled(&pool).await;
    lab.app = keep_releases(lab.app, source);
    lab.root.app = lab.app.clone();
    publisher.publish(folder.path(), Bundle::new(1)).await;
    assert_eq!(lab.root.post(RELEASES, json!({ "version": VERSION })).await.status, StatusCode::CREATED);
    let policy = json!({ "policy": { "channel": "stable", "rule": { "mode": "automatic" } } });
    assert_eq!(lab.root.call(Method::PUT, "/update-policy", policy).await.status, StatusCode::NO_CONTENT);
    let machine = json!({ "version": "1.5.0", "platform": "windows", "architecture": "x86_64", "kind": "msi" }).to_string();
    let check = async || lab.send("update-check", &key(1), &machine).await.1["updates"].take();
    let take = async |name: &str| {
        let body = json!({ "version": VERSION, "part": "targets", "name": name }).to_string();
        lab.send("update-file", &key(1), &body).await.0
    };
    let manifest = format!("release-{VERSION}.json");
    let hashed = format!("{}.{PACKAGE}", "a1".repeat(32));

    assert_eq!(check().await, "available");
    // A device that waits for the end of a session reads only the manifest again. That never ends its turn.
    for _ in 0..=LIMIT {
        assert_eq!(take(&manifest).await, StatusCode::OK);
    }
    for _ in 0..LIMIT {
        assert_eq!(check().await, "available");
        assert_eq!(take(&hashed).await, StatusCode::OK);
    }
    assert_eq!(lab.events("update.failed").await, [] as [Value; 0]);
    assert_eq!(take(&hashed).await, StatusCode::NOT_FOUND);
    let failure = json!({ "version": VERSION, "reason": "No result after 10 downloads" });
    assert_eq!(lab.events("update.failed").await, std::slice::from_ref(&failure));
    // Neither a new question nor the old offer helps.
    assert_eq!(check().await, "none");
    for name in [&hashed, &manifest] {
        assert_eq!(take(name).await, StatusCode::NOT_FOUND);
    }
    assert_eq!(lab.events("update.failed").await, [failure]);

    // Its own reports do not help either.
    let report = async |result: &str, reason: &str| {
        let body = json!({ "version": VERSION, "result": result, "reason": reason }).to_string();
        lab.send("update-result", &key(1), &body).await.0
    };
    for (result, reason) in [("installed", ""), ("failed", "disk full"), ("installed", "")] {
        assert_eq!(report(result, reason).await, StatusCode::NO_CONTENT);
        assert_eq!(check().await, "none");
        assert_eq!(take(&hashed).await, StatusCode::NOT_FOUND);
    }

    // Only an administrator gives it another turn, and that has the same limit.
    let start = format!("/devices/{}/update", lab.device().await["id"].as_str().unwrap());
    assert_eq!(lab.root.post(&start, json!({ "version": VERSION })).await.status, StatusCode::NO_CONTENT);
    assert_eq!(check().await, "available");
    for _ in 0..LIMIT {
        assert_eq!(take(PACKAGE).await, StatusCode::OK);
    }
    // A good report does not start the count again.
    assert_eq!(report("installed", "").await, StatusCode::NO_CONTENT);
    assert_eq!(take(PACKAGE).await, StatusCode::NOT_FOUND);
    assert_eq!(check().await, "none");

    let path = format!("{RELEASES}/{VERSION}");
    for paused in [true, false] {
        let answer = lab.root.call(Method::PATCH, &path, json!({ "paused": paused })).await;
        assert_eq!(answer.status, StatusCode::NO_CONTENT);
    }
    assert_eq!(check().await, "available");
    assert_eq!(take(PACKAGE).await, StatusCode::OK);
}

#[sqlx::test]
async fn a_release_that_is_no_longer_signed_is_withdrawn(pool: PgPool) {
    let desk = Desk::new(&pool).await;
    for version in ["1.5.3", "1.5.4"] {
        sqlx::query("INSERT INTO update_releases (version, channel, manifest) VALUES ($1, 'stable', '{}')")
            .bind(version)
            .execute(&pool)
            .await
            .unwrap();
    }
    std::fs::create_dir_all(desk.publisher.path("files")).unwrap();
    std::fs::write(desk.publisher.path("files").join("release-1.5.4.json"), "{}").unwrap();
    desk.publish(Bundle::new(1)).await;
    assert_eq!(desk.import().await.0, StatusCode::CREATED);
    let withdrawn = async || {
        let listed = desk.root.get(RELEASES).await.body;
        let items = listed["items"].as_array().unwrap().iter();
        items.map(|item| item["withdrawn"].as_bool().unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(withdrawn().await, [false, false, true]);

    // The signed list counts, also when the release that was asked for is refused.
    std::fs::remove_file(desk.publisher.path("files").join("release-1.5.4.json")).unwrap();
    desk.publish(Bundle::new(2)).await;
    let wanted = json!({ "version": "9.9.9" });
    assert_eq!(desk.root.post(RELEASES, wanted).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(withdrawn().await, [false, true, true]);
}

#[sqlx::test]
async fn a_new_signed_list_is_taken_without_a_release(pool: PgPool) {
    let desk = Desk::new(&pool).await;
    desk.publish(Bundle::new(1)).await;
    assert_eq!(desk.import().await.0, StatusCode::CREATED);
    std::fs::write(desk.publisher.path("files").join("release-1.5.4.json"), "{}").unwrap();
    desk.publish(Bundle::new(2)).await;
    assert_eq!(desk.root.post(METADATA, Value::Null).await.status, StatusCode::NO_CONTENT);
    let places: Vec<_> = std::fs::read_dir(desk.folder.path().join("metadata"))
        .unwrap()
        .map(|place| place.unwrap().path())
        .collect();
    let [place] = places.as_slice() else { panic!("{places:?}") };
    assert!(place.join("2.targets.json").exists());
    assert_eq!(desk.root.get("/audit").await.body["items"][0]["action"], "update_metadata.refreshed");

    // An older list changes nothing.
    desk.publish(Bundle::new(1)).await;
    assert_eq!(desk.root.post(METADATA, Value::Null).await.status, StatusCode::BAD_REQUEST);
    assert!(place.join("2.targets.json").exists());

    add_user(&desk.root, "ada").await;
    let ada = desk.root.signed_in("ada", PASSWORD).await;
    assert_eq!(ada.post(METADATA, Value::Null).await.status, StatusCode::FORBIDDEN);
}

#[test]
fn a_wrong_root_or_folder_stops_the_start() {
    let folder = TempDir::new().unwrap();
    assert!(Source::new(b"{}".to_vec(), folder.path().to_owned()).is_err());
    assert!(!folder.path().join("releases").exists());
}
