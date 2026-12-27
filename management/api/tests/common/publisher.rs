//! Signs bundles for tests. Every key is made during the test.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::Ed25519KeyPair;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use tempfile::TempDir;
use tough::editor::RepositoryEditor;
use tough::editor::signed::{PathExists, SignedRole};
use tough::key_source::{KeySource, LocalKeySource};
use tough::schema::{KeyHolder, RoleKeys, RoleType, Root};

pub const VERSION: &str = "1.5.5";
pub const PACKAGE: &str = "ProteoDesk-1.5.5.msi";
// JSON, because the helper for devices reads answers as JSON.
pub const CONTENT: &[u8] = b"\"synthetic package\"";
pub const DAY: SignedDuration = SignedDuration::from_hours(24);

/// The offline side: keys, roots of trust and the files of a release.
pub struct Publisher {
    folder: TempDir,
}

/// One bundle. The metadata has the same version in every role.
pub struct Bundle<'a> {
    pub key: &'a str,
    pub root: u64,
    pub version: u64,
    pub lasts: SignedDuration,
    pub manifest: Value,
    /// A folder with every file to sign, the manifest too. Without it the bundle has one synthetic package.
    pub candidate: Option<&'a Path>,
}

impl Bundle<'_> {
    pub fn new(version: u64) -> Self {
        Self {
            key: "daily",
            root: 1,
            version,
            lasts: DAY,
            manifest: manifest(),
            candidate: None,
        }
    }
}

pub fn manifest() -> Value {
    json!({
        "format": 1,
        "product": "proteodesk",
        "version": VERSION,
        "channel": "stable",
        "components": { "client": VERSION, "server": "1.1.16" },
        "updates_from": "1.5.0",
        "packages": [{ "platform": "windows", "architecture": "x86_64", "kind": "msi", "file": PACKAGE }],
        "images": [{ "name": "proteodesk-management", "digest": format!("sha256:{}", "a1".repeat(32)) }],
        "migrations": [{ "number": 20 }],
        "from_a_later_format": true,
    })
}

fn number(number: u64) -> NonZeroU64 {
    NonZeroU64::new(number).unwrap()
}

impl Publisher {
    /// Knows the keys `root`, `daily`, `next` and `foreign`. Only the first two are in the first root of trust.
    pub async fn new() -> Self {
        let publisher = Self {
            folder: TempDir::new().unwrap(),
        };
        for name in ["root", "daily", "next", "foreign"] {
            let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
            std::fs::write(publisher.path(name), key.as_ref()).unwrap();
        }
        publisher.write_root(1, "daily").await;
        publisher.write_root(2, "next").await;
        publisher
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn key(&self, name: &str) -> Box<dyn KeySource> {
        Box::new(LocalKeySource { path: self.path(name) })
    }

    pub fn root(&self, version: u64) -> PathBuf {
        self.path(&format!("{version}.root.json"))
    }

    async fn write_root(&self, version: u64, daily: &str) {
        let (mut keys, mut roles) = (HashMap::new(), HashMap::new());
        for (name, uses) in [
            ("root", &[RoleType::Root][..]),
            (daily, &[RoleType::Targets, RoleType::Snapshot, RoleType::Timestamp]),
        ] {
            let key = self.key(name).as_sign().await.unwrap().tuf_key();
            let id = key.key_id().unwrap();
            for role in uses {
                let role_keys = RoleKeys {
                    keyids: vec![id.clone()],
                    threshold: number(1),
                    _extra: HashMap::new(),
                };
                roles.insert(*role, role_keys);
            }
            keys.insert(id, key);
        }
        let root = Root {
            spec_version: "1.0.0".to_owned(),
            consistent_snapshot: true,
            version: number(version),
            expires: Timestamp::now() + DAY,
            keys,
            roles,
            _extra: HashMap::new(),
        };
        let signed = SignedRole::new(root.clone(), &KeyHolder::Root(root), &[self.key("root")], &SystemRandom::new())
            .await
            .unwrap();
        std::fs::write(self.root(version), signed.buffer()).unwrap();
    }

    /// Writes the bundle to the folder in which the service looks for it, in place of the last one.
    pub async fn publish(&self, folder: &Path, bundle: Bundle<'_>) {
        let incoming = folder.join("incoming");
        if incoming.exists() {
            std::fs::remove_dir_all(&incoming).unwrap();
        }
        let files = bundle.candidate.map_or_else(|| self.path("files"), Path::to_path_buf);
        if bundle.candidate.is_none() {
            std::fs::create_dir_all(&files).unwrap();
            std::fs::write(files.join(PACKAGE), CONTENT).unwrap();
            std::fs::write(files.join(format!("release-{VERSION}.json")), bundle.manifest.to_string()).unwrap();
        }

        let (version, expires) = (number(bundle.version), Timestamp::now() + bundle.lasts);
        let mut editor = RepositoryEditor::new(self.root(bundle.root)).await.unwrap();
        editor.targets_version(version).unwrap().targets_expires(expires).unwrap();
        editor.snapshot_version(version).snapshot_expires(expires);
        editor.timestamp_version(version).timestamp_expires(expires);
        for file in std::fs::read_dir(&files).unwrap() {
            editor.add_target_path(file.unwrap().path()).await.unwrap();
        }
        let signed = editor.sign(&[self.key(bundle.key)]).await.unwrap();
        let (metadata, targets) = (incoming.join("metadata"), incoming.join("targets"));
        signed.write(&metadata).await.unwrap();
        // A bundle has every root, so that a device with an old one can follow the changes.
        for version in 1..bundle.root {
            std::fs::copy(self.root(version), metadata.join(format!("{version}.root.json"))).unwrap();
        }
        std::fs::create_dir_all(&targets).unwrap();
        if bundle.candidate.is_some() {
            // Its files are large.
            signed.link_targets(&files, &targets, PathExists::Fail).await.unwrap();
        } else {
            signed.copy_targets(&files, &targets, PathExists::Fail).await.unwrap();
        }
    }
}
