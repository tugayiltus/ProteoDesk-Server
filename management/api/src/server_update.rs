//! Updates the server on its host (ADR-0021). It runs in its own program, because control over Docker is the same as
//! root. It takes only signed releases and knows a fixed set of requests.

pub mod compose;
pub mod socket;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::time::timeout;
use uuid::Uuid;

use crate::releases::{Image, Manifest, Problem, Source};
use crate::updates::is_version;

/// The parts that a release can replace, by the last part of the image name, and their settings in the Compose file.
const PARTS: [(&str, &str); 4] = [
    ("proteodesk-hbbs", "PROTEODESK_HBBS_IMAGE"),
    ("proteodesk-hbbr", "PROTEODESK_HBBR_IMAGE"),
    ("proteodesk-management", "PROTEODESK_MANAGEMENT_IMAGE"),
    ("proteodesk-console", "PROTEODESK_CONSOLE_IMAGE"),
];
const VERSION_SETTING: &str = "PROTEODESK_VERSION";
const HISTORY: &str = "history.json";
const BACKUPS: &str = "backups";
const MAX_VERSION_PARTS: usize = 4;
const END_LIMIT: Duration = Duration::from_secs(1);

const BUSY: Problem = Problem::Refused("Another update is running");
const WRONG_VERSION: Problem = Problem::Refused("The version is not valid");
const NOT_NEWER: Problem = Problem::Refused("This version is not newer than the installed one");
const STEP_BETWEEN: Problem = Problem::Refused("This version needs another version in between");
const NO_IMAGES: Problem = Problem::Refused("The release has no images for this server");
const NOT_RECOVERABLE: Problem = Problem::Refused("The release changes the database in a way that cannot be undone. This needs its own approval");
const NO_BACKUP: Problem = Problem::Refused("There is no update to go back from");
const TOO_OLD: Problem = Problem::Refused("The update is too old. Only root can still go back, with the command on the host");
const RECOVERABLE_FOR: time::Duration = time::Duration::hours(24);
const INTERRUPTED: &str = "The update was interrupted";

/// The installed version and the image of each part, as lines for Docker Compose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Images(BTreeMap<String, String>);

impl Images {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let lines = text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#'));
        let settings = lines.map(|line| {
            let (name, value) = line.split_once('=').context("a line of the images has no value")?;
            anyhow::ensure!(
                name == VERSION_SETTING || PARTS.iter().any(|(_, setting)| *setting == name),
                "{name} is not a setting of the images"
            );
            Ok((name.to_owned(), value.to_owned()))
        });
        let images = Self(settings.collect::<anyhow::Result<_>>()?);
        anyhow::ensure!(is_version(images.version()), "{VERSION_SETTING} has no valid version");
        Ok(images)
    }

    pub fn version(&self) -> &str {
        self.0.get(VERSION_SETTING).map_or("", String::as_str)
    }

    pub fn text(&self) -> String {
        self.0.iter().map(|(name, value)| format!("{name}={value}\n")).collect()
    }

    /// The images with their digests.
    pub fn references(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter(|(name, _)| *name != VERSION_SETTING).map(|(_, image)| image.as_str())
    }

    /// These images, with the ones of a release in their place.
    fn with(&self, version: &str, release: &[Image]) -> Result<Self, Problem> {
        let mut images = self.0.clone();
        images.insert(VERSION_SETTING.to_owned(), version.to_owned());
        for Image { name, digest } in release {
            let last = name.rsplit('/').next().unwrap_or(name);
            let setting = PARTS.iter().find(|(part, _)| *part == last).map(|(_, setting)| *setting);
            let is_plain = name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/' | ':'));
            let setting = setting.filter(|_| is_plain).ok_or(NO_IMAGES)?;
            images.insert(setting.to_owned(), format!("{name}@{digest}"));
        }
        if release.is_empty() { Err(NO_IMAGES) } else { Ok(Self(images)) }
    }
}

/// What the helper can do with the installation. Nothing else on the host changes.
pub trait Installation: Send + Sync + 'static {
    fn images(&self) -> impl Future<Output = anyhow::Result<Images>> + Send;
    /// The number of the last database migration.
    fn migration(&self) -> impl Future<Output = anyhow::Result<i64>> + Send;
    fn check_space(&self, backups: &Path) -> impl Future<Output = anyhow::Result<()>> + Send;
    /// Stops what writes data, until the next replacement, and copies everything into the folder.
    fn back_up(&self, folder: &Path) -> impl Future<Output = anyhow::Result<()>> + Send;
    /// Restores the backup into a database that is removed again, and tells its last migration.
    fn test_backup(&self, folder: &Path) -> impl Future<Output = anyhow::Result<i64>> + Send;
    fn fetch(&self, images: &Images) -> impl Future<Output = anyhow::Result<()>> + Send;
    /// Starts every part with these images and waits until they are healthy.
    fn replace(&self, images: &Images) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn check_health(&self) -> impl Future<Output = anyhow::Result<()>> + Send;
    /// Stops what uses the database and puts the backup in its place.
    fn restore(&self, folder: &Path) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// The step that is being done. It is on the disk before the step starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    CheckSpace,
    Fetch,
    BackUp,
    TestBackup,
    Replace,
    CheckHealth,
    GoBack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Installed,
    /// Nothing was replaced.
    Failed,
    /// The version from before runs again.
    Recovered,
    /// Somebody has to look at the host.
    NotRecovered,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Run {
    pub id: Uuid,
    pub version: String,
    /// What ran before.
    pub before: Images,
    pub migration: i64,
    pub step: Step,
    pub outcome: Option<Outcome>,
    pub reason: Option<String>,
    /// Who started the update, and who went back. Nobody is named for a command on the host.
    #[serde(default)]
    pub by: Option<String>,
    #[serde(default)]
    pub recovered_by: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub ended_at: Option<OffsetDateTime>,
}

#[derive(Deserialize)]
#[serde(tag = "request", rename_all = "snake_case")]
pub enum Request {
    Status,
    Check {
        version: String,
    },
    Apply {
        id: Uuid,
        version: String,
        #[serde(default)]
        accept_lasting_changes: bool,
        /// Who asked, as the service says. It is only written down.
        #[serde(default)]
        by: Option<String>,
    },
    Recover {
        id: Uuid,
        /// Only root can accept that everything stored in a longer time is lost.
        #[serde(default)]
        accept_old_backup: bool,
        #[serde(default)]
        by: Option<String>,
    },
    History,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Status { version: String, run: Option<Run> },
    Check { version: String, lasting_changes: bool },
    Run(Run),
    History(Vec<Run>),
    Refused(&'static str),
}

/// Numbers that can be compared. A part that is missing counts as 0.
fn order(version: &str) -> [u64; MAX_VERSION_PARTS] {
    let mut order = [0; MAX_VERSION_PARTS];
    for (place, part) in order.iter_mut().zip(version.split(['.', '-'])) {
        *place = part.parse().unwrap_or(0);
    }
    order
}

struct Plan {
    before: Images,
    after: Images,
    migration: i64,
    lasting_changes: bool,
}

pub struct Helper<I> {
    installation: I,
    source: Source,
    folder: PathBuf,
    busy: Arc<Mutex<()>>,
}

impl<I: Installation> Helper<I> {
    /// `folder` holds the history and the backups. Only the helper may open it.
    pub fn new(installation: I, source: Source, folder: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            installation,
            source,
            folder,
            busy: Arc::default(),
        })
    }

    /// Ends an update that was interrupted, for example by a restart of the host.
    pub async fn resume(&self) -> anyhow::Result<()> {
        let _busy = self.busy.lock().await;
        let Some(mut run) = self.history().await?.pop().filter(|run| run.outcome.is_none()) else {
            return Ok(());
        };
        tracing::warn!("the update {} to {} was interrupted at {:?}", run.id, run.version, run.step);
        self.end(&mut run, INTERRUPTED).await
    }

    pub async fn answer(self: &Arc<Self>, request: Request, is_root: bool) -> anyhow::Result<Answer> {
        let answer = match request {
            Request::Status => self.status().await,
            Request::Check { version } => self.plan(&version).await.map(|plan| Answer::Check {
                version,
                lasting_changes: plan.lasting_changes,
            }),
            Request::Apply {
                id,
                version,
                accept_lasting_changes,
                by,
            } => self.apply(id, version, accept_lasting_changes, by).await.map(Answer::Run),
            Request::Recover { id, accept_old_backup, by } => self.recover(id, accept_old_backup && is_root, by).await.map(Answer::Run),
            Request::History => self.history().await.map(Answer::History).map_err(Problem::from),
        };
        match answer {
            Err(Problem::Refused(reason)) => Ok(Answer::Refused(reason)),
            Err(Problem::Internal(error)) => Err(error),
            Ok(answer) => Ok(answer),
        }
    }

    async fn status(&self) -> Result<Answer, Problem> {
        Ok(Answer::Status {
            version: self.installation.images().await?.version().to_owned(),
            run: self.history().await?.pop(),
        })
    }

    /// What an update to this version means. Nothing changes except the accepted metadata.
    async fn plan(&self, version: &str) -> Result<Plan, Problem> {
        if !is_version(version) {
            return Err(WRONG_VERSION);
        }
        let release: Manifest = self.source.server_release(version).await?;
        let before = self.installation.images().await?;
        if order(version) <= order(before.version()) {
            return Err(NOT_NEWER);
        }
        if order(before.version()) < order(&release.updates_from) {
            return Err(STEP_BETWEEN);
        }
        let migration = self.installation.migration().await?;
        Ok(Plan {
            after: before.with(version, &release.images)?,
            before,
            migration,
            lasting_changes: release.migrations.iter().any(|new| i64::from(new.number) > migration && !new.recoverable),
        })
    }

    async fn start(&self) -> Result<OwnedMutexGuard<()>, Problem> {
        // An update shows its end a moment before it is over.
        timeout(END_LIMIT, self.busy.clone().lock_owned()).await.map_err(|_| BUSY)
    }

    /// Checks the release and starts the update. The same request again gives the same update.
    async fn apply(self: &Arc<Self>, id: Uuid, version: String, accept_lasting_changes: bool, by: Option<String>) -> Result<Run, Problem> {
        if let Some(run) = self.history().await?.into_iter().find(|run| run.id == id) {
            return Ok(run);
        }
        let busy = self.start().await?;
        let plan = self.plan(&version).await?;
        if plan.lasting_changes && !accept_lasting_changes {
            return Err(NOT_RECOVERABLE);
        }
        let mut run = Run {
            id,
            version,
            before: plan.before,
            migration: plan.migration,
            step: Step::CheckSpace,
            outcome: None,
            reason: None,
            by,
            recovered_by: None,
            started_at: OffsetDateTime::now_utc(),
            ended_at: None,
        };
        self.keep(&run).await?;
        let (helper, started) = (Arc::clone(self), run.clone());
        tokio::spawn(async move {
            let _busy = busy;
            if let Err(error) = helper.carry_out(&mut run, &plan.after).await {
                tracing::error!("cannot write the state of the update {}: {error:#}", run.id);
            }
        });
        Ok(started)
    }

    /// Goes back to what ran before the last update.
    async fn recover(self: &Arc<Self>, id: Uuid, accept_old_backup: bool, by: Option<String>) -> Result<Run, Problem> {
        let busy = self.start().await?;
        let last = self.history().await?.pop();
        let mut run = last.filter(|run| run.id == id && run.outcome != Some(Outcome::Failed)).ok_or(NO_BACKUP)?;
        if run.outcome == Some(Outcome::Recovered) {
            return Ok(run);
        }
        // An old backup would bring back accounts and rights that were taken away since then.
        if OffsetDateTime::now_utc() - run.started_at > RECOVERABLE_FOR && !accept_old_backup {
            return Err(TOO_OLD);
        }
        (run.step, run.outcome, run.ended_at, run.recovered_by) = (Step::GoBack, None, None, by);
        self.keep(&run).await?;
        let (helper, started) = (Arc::clone(self), run.clone());
        tokio::spawn(async move {
            let _busy = busy;
            if let Err(error) = helper.end(&mut run, "An administrator went back").await {
                tracing::error!("cannot write the state of the update {}: {error:#}", run.id);
            }
        });
        Ok(started)
    }

    async fn carry_out(&self, run: &mut Run, images: &Images) -> anyhow::Result<()> {
        match self.steps(run, images).await {
            Ok(()) => self.finish(run, Outcome::Installed).await,
            Err(error) => {
                tracing::error!("the update {} to {} failed at {:?}: {error:#}", run.id, run.version, run.step);
                let reason = format!("{error}");
                self.end(run, &reason).await
            }
        }
    }

    async fn steps(&self, run: &mut Run, images: &Images) -> anyhow::Result<()> {
        let backup = self.backup(run);
        fs::create_dir_all(&backup).await.context("cannot write the backup")?;
        self.installation.check_space(&backup).await?;
        self.enter(run, Step::Fetch).await?;
        self.installation.fetch(images).await?;
        self.enter(run, Step::BackUp).await?;
        self.installation.back_up(&backup).await?;
        self.enter(run, Step::TestBackup).await?;
        anyhow::ensure!(self.installation.test_backup(&backup).await? == run.migration, "the backup is not complete");
        self.enter(run, Step::Replace).await?;
        self.installation.replace(images).await?;
        self.enter(run, Step::CheckHealth).await?;
        self.installation.check_health().await
    }

    /// Ends an update that did not work. From the backup on, the version from before has to start again.
    async fn end(&self, run: &mut Run, reason: &str) -> anyhow::Result<()> {
        run.reason = Some(reason.to_owned());
        if run.step < Step::BackUp {
            return self.finish(run, Outcome::Failed).await;
        }
        self.enter(run, Step::GoBack).await?;
        let outcome = match self.go_back(run).await {
            Ok(()) => Outcome::Recovered,
            Err(error) => {
                tracing::error!("cannot go back to {}: {error:#}", run.before.version());
                Outcome::NotRecovered
            }
        };
        self.finish(run, outcome).await
    }

    async fn go_back(&self, run: &Run) -> anyhow::Result<()> {
        // The old service does not know a newer database. Without a migration the newest data stays.
        if self.installation.migration().await? != run.migration {
            self.installation.restore(&self.backup(run)).await?;
        }
        self.installation.replace(&run.before).await?;
        self.installation.check_health().await
    }

    fn backup(&self, run: &Run) -> PathBuf {
        self.folder.join(BACKUPS).join(run.id.to_string())
    }

    async fn enter(&self, run: &mut Run, step: Step) -> anyhow::Result<()> {
        run.step = step;
        self.keep(run).await
    }

    async fn finish(&self, run: &mut Run, outcome: Outcome) -> anyhow::Result<()> {
        (run.outcome, run.ended_at) = (Some(outcome), Some(OffsetDateTime::now_utc()));
        self.keep(run).await
    }

    async fn history(&self) -> anyhow::Result<Vec<Run>> {
        match fs::read(self.folder.join(HISTORY)).await {
            Ok(content) => serde_json::from_slice(&content).context("the history of the updates is damaged"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error).context("cannot read the history of the updates"),
        }
    }

    /// Writes the state of this update. A loss of power leaves the old or the new state, never half of one.
    async fn keep(&self, run: &Run) -> anyhow::Result<()> {
        let mut history = self.history().await?;
        match history.iter_mut().find(|known| known.id == run.id) {
            Some(known) => known.clone_from(run),
            None => history.push(run.clone()),
        }
        write(&self.folder, HISTORY, &serde_json::to_vec_pretty(&history)?).await
    }
}

/// Replaces a file in one step.
pub(crate) async fn write(folder: &Path, name: &str, content: &[u8]) -> anyhow::Result<()> {
    let draft = folder.join(format!(".{name}.draft"));
    let write = async {
        let mut file = fs::File::create(&draft).await?;
        file.write_all(content).await?;
        file.sync_all().await?;
        fs::rename(&draft, folder.join(name)).await?;
        fs::File::open(folder).await?.sync_all().await
    };
    write.await.with_context(|| format!("cannot write {name}"))
}
