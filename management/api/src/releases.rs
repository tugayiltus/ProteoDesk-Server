//! Releases that the service checked and keeps (ADR-0011, ADR-0023). Only the signature of the metadata gives trust,
//! never the place where the files came from.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use axum::Json;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json as Stored;
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use tokio::fs;
use tokio::sync::Mutex;
use tough::error::Error as Fault;
use tough::schema::{Root, Signed};
use tough::{FilesystemTransport, IntoVec, Prefix, Repository, RepositoryLoader, TargetName};
use url::Url;
use uuid::Uuid;

use crate::audit::{self, Event};
use crate::http::{ApiError, Input, Page};
use crate::sessions::Admin;
use crate::updates::{Channel, WRONG_VERSION, is_version};

/// The major version of the manifest format that this service reads.
const FORMAT: u32 = 1;
const PRODUCT: &str = "proteodesk";
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_FILE_NAME: usize = 200;
const SHA256_DIGITS: usize = 64;

/// Where an administrator puts the bundle, with the folders `metadata` and `targets`.
const INCOMING: &str = "incoming";
/// The last metadata that was accepted. The protection against old metadata depends on it. Each check makes a new
/// folder with the next number, and the highest number counts.
const TRUSTED: &str = "trusted";
/// What the library works on. It deletes files before it writes them again, so an interrupted check must not count.
const DRAFT: &str = ".draft";
/// The signed metadata of a release, inside its folder.
const METADATA: &str = "metadata";
const FINISHED: &str = ".finished";
const RELEASES: &str = "releases";
/// The copy that is being checked, inside the folder of the releases.
const UNCHECKED: &str = ".unchecked";

const NOT_READ: &str = "cannot read a file of a release";
const NO_FOLDER: ApiError = ApiError::Unavailable("No update folder is configured");
const EXPIRED: &str = "The metadata of the bundle has expired";
const OLDER: &str = "The metadata of the bundle is older than the last accepted one";
const NOT_TRUSTED: &str = "The bundle is not complete, was changed or is not signed with a trusted key";
const NOT_SIGNED: &str = "The signed metadata does not contain this version";
const WRONG_MANIFEST: &str = "The release manifest is not valid";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Platform {
    Windows,
    Macos,
    Linux,
    Android,
}

#[derive(Serialize, Deserialize)]
struct Package {
    platform: Platform,
    architecture: String,
    /// The type of the package. The file name ends with it.
    kind: String,
    file: String,
}

#[derive(Serialize, Deserialize)]
pub struct Image {
    pub name: String,
    pub digest: String,
}

#[derive(Serialize, Deserialize)]
pub struct Migration {
    pub number: u32,
    /// A release that says nothing about it cannot be recovered.
    #[serde(default)]
    pub recoverable: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Manifest {
    format: u32,
    product: String,
    version: String,
    channel: Channel,
    #[serde(default)]
    security: bool,
    components: BTreeMap<String, String>,
    /// The lowest version that can go to this one without a step in between.
    pub updates_from: String,
    #[serde(default)]
    packages: Vec<Package>,
    #[serde(default)]
    pub images: Vec<Image>,
    #[serde(default)]
    pub migrations: Vec<Migration>,
}

/// One plain name, so that it can never lead out of its folder.
fn is_file_name(name: &str) -> bool {
    name.len() <= MAX_FILE_NAME
        && name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

fn is_digest(digest: &str) -> bool {
    digest
        .strip_prefix("sha256:")
        .is_some_and(|hash| hash.len() == SHA256_DIGITS && hash.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
}

impl Manifest {
    fn is_valid_for(&self, version: &str) -> bool {
        self.format == FORMAT
            && self.product == PRODUCT
            && self.version == version
            && is_version(&self.updates_from)
            && self.components.values().all(|version| is_version(version))
            && self
                .packages
                .iter()
                .all(|package| is_file_name(&package.file) && !package.architecture.is_empty() && package.file.ends_with(&format!(".{}", package.kind)))
            && self.images.iter().all(|image| !image.name.is_empty() && is_digest(&image.digest))
    }
}

/// Which files of a release a device asks for.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Metadata,
    Targets,
}

/// Why a bundle is not taken.
#[derive(Debug)]
pub enum Problem {
    Refused(&'static str),
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for Problem {
    fn from(error: anyhow::Error) -> Self {
        Self::Internal(error)
    }
}

impl From<Fault> for Problem {
    fn from(fault: Fault) -> Self {
        let reason = match &fault {
            Fault::ExpiredMetadata { .. } => EXPIRED,
            Fault::OlderMetadata { .. } | Fault::OlderSnapshotInTimestamp { .. } | Fault::SnapshotRoleRollback { .. } => OLDER,
            // The fault is on this computer, not in the bundle.
            Fault::DatastoreInit { .. }
            | Fault::DatastoreCreate { .. }
            | Fault::DatastoreOpen { .. }
            | Fault::DatastoreRemove { .. }
            | Fault::FileWrite { .. }
            | Fault::NamedTempFileCreate { .. }
            | Fault::NamedTempFilePersist { .. }
            | Fault::SystemTimeSteppedBackward { .. } => return Self::Internal(fault.into()),
            _ => NOT_TRUSTED,
        };
        tracing::warn!("update bundle refused: {:#}", anyhow::Error::from(fault));
        Self::Refused(reason)
    }
}

/// The folder with the bundles and the releases, and the root of trust that came with the installation.
pub struct Source {
    root: Vec<u8>,
    folder: PathBuf,
    /// Two checks at once would mix their accepted metadata.
    busy: Mutex<()>,
}

pub type Folder = Option<Extension<Arc<Source>>>;

fn root_version(root: &[u8]) -> anyhow::Result<u64> {
    let root: Signed<Root> = serde_json::from_slice(root).context("the root of trust is not valid")?;
    Ok(root.signed.version.get())
}

/// Reads the manifest of a release from a bundle whose signatures are good.
async fn manifest_of(bundle: &Repository, version: &str) -> Result<(TargetName, Manifest), Problem> {
    let name = TargetName::new(format!("release-{version}.json"))?;
    let signed = bundle.targets().signed.targets.get(&name).ok_or(Problem::Refused(NOT_SIGNED))?;
    if signed.length > MAX_MANIFEST_BYTES {
        return Err(Problem::Refused(WRONG_MANIFEST));
    }
    let content = bundle.read_target(&name).await?.ok_or(Problem::Refused(NOT_SIGNED))?.into_vec().await?;
    let manifest: Manifest = serde_json::from_slice(&content).map_err(|error| {
        tracing::warn!("release manifest refused: {error}");
        Problem::Refused(WRONG_MANIFEST)
    })?;
    if !manifest.is_valid_for(version) {
        return Err(Problem::Refused(WRONG_MANIFEST));
    }
    Ok((name, manifest))
}

impl Source {
    pub fn new(root: Vec<u8>, folder: PathBuf) -> anyhow::Result<Self> {
        root_version(&root)?;
        anyhow::ensure!(folder.is_absolute(), "the update folder needs an absolute path");
        for name in [TRUSTED, RELEASES] {
            std::fs::create_dir_all(folder.join(name)).context("cannot write to the update folder")?;
        }
        Ok(Self {
            root,
            folder,
            busy: Mutex::new(()),
        })
    }

    /// The number of the last accepted metadata, 0 before the first check.
    async fn accepted(&self) -> anyhow::Result<u64> {
        self.last(TRUSTED).await
    }

    /// The highest number of the folders in this one, 0 without any.
    async fn last(&self, place: &str) -> anyhow::Result<u64> {
        let mut last = 0;
        let mut folders = match fs::read_dir(self.folder.join(place)).await {
            Err(error) if error.kind() == ErrorKind::NotFound && place != TRUSTED => return Ok(0),
            folders => folders.context("cannot read the accepted metadata")?,
        };
        while let Some(folder) = folders.next_entry().await.context("cannot read the accepted metadata")? {
            last = last.max(folder.file_name().to_str().and_then(|name| name.parse().ok()).unwrap_or(0));
        }
        Ok(last)
    }

    /// The newest root of trust. The library keeps the last accepted one but does not read it again. Without it here,
    /// a bundle that leaves out the change of a key could use the key that was taken away.
    async fn trusted_root(&self, accepted: u64) -> anyhow::Result<Vec<u8>> {
        if accepted == 0 {
            return Ok(self.root.clone());
        }
        let kept = fs::read(self.folder.join(TRUSTED).join(accepted.to_string()).join("root.json"))
            .await
            .context("cannot read the accepted root of trust")?;
        Ok(if root_version(&self.root)? > root_version(&kept)? {
            self.root.clone()
        } else {
            kept
        })
    }

    /// The signed content of the bundle, after the checks of signatures, expiry and versions.
    async fn open(&self) -> Result<Repository, Problem> {
        let trusted = self.folder.join(TRUSTED);
        let accepted = self.accepted().await?;
        let root = self.trusted_root(accepted).await?;
        let draft = trusted.join(DRAFT);
        if accepted == 0 {
            remove(&draft).await?;
            fs::create_dir(&draft).await.context("cannot write to the update folder")?;
        } else {
            copy_folder(&trusted.join(accepted.to_string()), &draft).await?;
        }
        let bundle = self.folder.join(INCOMING);
        let url = |name: &str| Url::from_directory_path(bundle.join(name)).map_err(|()| anyhow::anyhow!("the update folder has no valid path"));
        let loader = RepositoryLoader::new(&root, url("metadata")?, url("targets")?)
            .transport(FilesystemTransport)
            .datastore(&draft);
        let opened = loader.load().await.map_err(Problem::from);
        // A refused bundle can still bring a new root of trust. After a local fault the draft is not complete.
        if !matches!(opened, Err(Problem::Internal(_))) && fs::try_exists(draft.join("root.json")).await.context("cannot read the update folder")? {
            let finished = trusted.join(FINISHED);
            copy_folder(&draft, &finished).await?;
            fs::rename(finished, trusted.join((accepted + 1).to_string()))
                .await
                .context("cannot keep the accepted metadata")?;
            if accepted > 0 {
                remove(&trusted.join(accepted.to_string())).await?;
            }
        }
        opened
    }

    /// Opens the bundle and applies its signed list: a release that it no longer names is withdrawn, and devices get the
    /// new metadata. This does not depend on what happens with a release of the bundle afterwards.
    async fn refresh(&self, pool: &PgPool) -> Result<Repository, Problem> {
        let bundle = self.open().await?;
        let signed: Vec<_> = bundle.targets().signed.targets.keys().map(|name| name.raw().to_owned()).collect();
        sqlx::query("UPDATE update_releases SET withdrawn = 'release-' || version || '.json' <> ALL($1)")
            .bind(signed)
            .execute(pool)
            .await
            .context("cannot withdraw releases")?;
        let published = self.folder.join(METADATA);
        let draft = published.join(DRAFT);
        remove(&draft).await?;
        fs::create_dir_all(&published).await.context("cannot write to the update folder")?;
        bundle.cache_metadata(&draft, true).await?;
        let before = self.last(METADATA).await?;
        fs::rename(&draft, published.join((before + 1).to_string()))
            .await
            .context("cannot publish the accepted metadata")?;
        if before > 0 {
            remove(&published.join(before.to_string())).await?;
        }
        Ok(bundle)
    }

    /// A file of a release that was checked, or of the newest metadata. None when there is no such file.
    pub async fn file(&self, version: &str, part: Part, name: &str) -> anyhow::Result<Option<fs::File>> {
        let path = match part {
            Part::Metadata => self.folder.join(METADATA).join(self.last(METADATA).await?.to_string()).join(name),
            // The metadata can ask for `<hash>.<name>`.
            Part::Targets => self.folder.join(RELEASES).join(version).join(match name.split_once('.') {
                Some((hash, plain)) if hash.len() == SHA256_DIGITS => plain,
                _ => name,
            }),
        };
        if !is_file_name(name) || !path.file_name().and_then(|name| name.to_str()).is_some_and(is_file_name) {
            return Ok(None);
        }
        match fs::File::open(path).await {
            Ok(file) if file.metadata().await.context(NOT_READ)?.is_file() => Ok(Some(file)),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).context(NOT_READ),
        }
    }

    /// The checked manifest of a release, for the program that updates the server. It has its own folder and database.
    pub async fn server_release(&self, version: &str) -> Result<Manifest, Problem> {
        let _busy = self.busy.lock().await;
        Ok(manifest_of(&self.open().await?, version).await?.1)
    }

    /// Checks the release in the bundle and copies its files to `folder`. What is checked is the copy.
    async fn take(&self, pool: &PgPool, version: &str, folder: &Path) -> Result<Manifest, Problem> {
        let bundle = self.refresh(pool).await?;
        let (name, manifest) = manifest_of(&bundle, version).await?;
        fs::create_dir(folder).await.context("cannot write to the update folder")?;
        for package in &manifest.packages {
            bundle.save_target(&TargetName::new(&package.file)?, folder, Prefix::None).await?;
        }
        // Devices check the release again with these.
        bundle.save_target(&name, folder, Prefix::None).await?;
        Ok(manifest)
    }
}

async fn is_known(pool: &PgPool, version: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM update_releases WHERE version = $1)")
        .bind(version)
        .fetch_one(pool)
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Import {
    version: String,
}

/// Takes a release from the bundle in the update folder.
pub async fn import(admin: Admin, State(pool): State<PgPool>, source: Folder, Input(input): Input<Import>) -> Result<StatusCode, ApiError> {
    let Extension(source) = source.ok_or(NO_FOLDER)?;
    let version = input.version;
    if !is_version(&version) {
        return Err(WRONG_VERSION);
    }
    let _busy = source.busy.lock().await;
    if is_known(&pool, &version).await? {
        return Err(ApiError::Conflict("This version is already there"));
    }
    let releases = source.folder.join(RELEASES);
    let copy = releases.join(UNCHECKED);
    // A request that was interrupted can have left it.
    remove(&copy).await?;
    match source.take(&pool, &version, &copy).await {
        Ok(manifest) => keep(&admin, &pool, &manifest, &copy, &releases.join(&version)).await,
        Err(problem) => Err(refused(admin.actor(), &pool, &version, problem).await?),
    }
}

/// Records why a bundle was not taken.
async fn refused(actor: Option<(Uuid, &str)>, pool: &PgPool, target: &str, problem: Problem) -> Result<ApiError, ApiError> {
    let reason = match problem {
        Problem::Internal(error) => return Err(error.into()),
        Problem::Refused(reason) => reason,
    };
    let event = Event {
        actor,
        action: "update_release.refused",
        scope: "updates",
        target,
        changes: json!({ "reason": reason }),
    };
    audit::record(&mut *pool.acquire().await?, event).await?;
    Ok(ApiError::BadRequest(reason))
}

/// Takes only the signed list of the bundle: for withdrawn releases, and before the old list expires.
pub async fn refresh(admin: Admin, State(pool): State<PgPool>, source: Folder) -> Result<StatusCode, ApiError> {
    let Extension(source) = source.ok_or(NO_FOLDER)?;
    let _busy = source.busy.lock().await;
    if let Err(problem) = source.refresh(&pool).await {
        return Err(refused(admin.actor(), &pool, "", problem).await?);
    }
    let event = Event {
        actor: admin.actor(),
        action: "update_metadata.refreshed",
        scope: "updates",
        target: "",
        changes: json!({}),
    };
    audit::record(&mut *pool.acquire().await?, event).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Copies the files of one folder and waits until they are on the disk.
async fn copy_folder(from: &Path, to: &Path) -> anyhow::Result<()> {
    const FAILED: &str = "cannot copy the accepted metadata";
    remove(to).await?;
    fs::create_dir(to).await.context(FAILED)?;
    let mut files = fs::read_dir(from).await.context(FAILED)?;
    while let Some(file) = files.next_entry().await.context(FAILED)? {
        let copy = to.join(file.file_name());
        fs::copy(file.path(), &copy).await.context(FAILED)?;
        fs::File::open(copy).await.context(FAILED)?.sync_all().await.context(FAILED)?;
    }
    Ok(())
}

async fn remove(folder: &Path) -> anyhow::Result<()> {
    match fs::remove_dir_all(folder).await {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error).context("cannot clean the update folder"),
        _ => Ok(()),
    }
}

/// Puts the checked copy in its place.
async fn keep(admin: &Admin, pool: &PgPool, manifest: &Manifest, copy: &Path, place: &Path) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    sqlx::query("INSERT INTO update_releases (version, channel, manifest) VALUES ($1, $2, $3)")
        .bind(&manifest.version)
        .bind(manifest.channel.name())
        .bind(Stored(manifest))
        .execute(&mut *transaction)
        .await?;
    let event = Event {
        actor: admin.actor(),
        action: "update_release.added",
        scope: "updates",
        target: &manifest.version,
        changes: json!({ "channel": manifest.channel, "packages": manifest.packages.len() }),
    };
    audit::record(&mut transaction, event).await?;
    // Only an import that was interrupted before the commit can have left something here.
    remove(place).await?;
    fs::rename(copy, place).await.context("cannot write to the update folder")?;
    transaction.commit().await?;
    Ok(StatusCode::CREATED)
}

#[derive(FromRow, Serialize)]
struct Release {
    version: String,
    channel: String,
    manifest: Value,
    #[serde(with = "time::serde::rfc3339")]
    added_at: OffsetDateTime,
    approved: bool,
    paused: bool,
    withdrawn: bool,
    installed: i64,
    failed: i64,
}

/// The releases that were checked, the newest first.
pub async fn list(_: Admin, State(pool): State<PgPool>, page: Page) -> Result<Json<Value>, ApiError> {
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM update_releases").fetch_one(&pool).await?;
    let items: Vec<Release> =
        sqlx::query_as("SELECT version, channel, manifest, added_at, approved_at IS NOT NULL AS approved, paused_at IS NOT NULL AS paused, withdrawn, \
         (SELECT count(*) FROM update_results o WHERE o.version = r.version AND NOT o.failed) AS installed, \
         (SELECT count(*) FROM update_results o WHERE o.version = r.version AND o.failed) AS failed FROM update_releases r ORDER BY version_key(version) DESC, version LIMIT $1 OFFSET $2")
            .bind(page.limit)
            .bind(page.offset)
            .fetch_all(&pool)
            .await?;
    Ok(Json(json!({ "total": total, "items": items })))
}
