//! An installation with Docker Compose. Every command is fixed here. Only images and folders of the helper go into them.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context;
use tokio::fs;
use tokio::process::Command;

use super::{Images, Installation, write};

const COMPOSE_FILE: &str = "compose.yaml";
const SETTINGS_FILE: &str = ".env";
const IMAGES_FILE: &str = "images.env";
/// The files of the installation that belong to a backup, when they are there.
const SAVED: [&str; 5] = [COMPOSE_FILE, SETTINGS_FILE, IMAGES_FILE, "keys", "data"];
const DUMP: &str = "database.dump";
/// The parts of the installation that the helper needs by name.
const DATABASE: &str = "database";
const MANAGEMENT: &str = "management";
const RENDEZVOUS: &str = "hbbs";

const COMMAND_LIMIT: Duration = Duration::from_secs(30 * 60);
const HEALTHY_WITHIN_SECONDS: &str = "300";
/// Room for the images, next to two copies of the database.
const FREE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const COPIES: u64 = 2;

// These run in the container of the database, which knows its own user and name.
const MIGRATION_OF: &str =
    r#"psql -XAtq -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "${1:-$POSTGRES_DB}" -c 'SELECT coalesce(max(version), 0) FROM _sqlx_migrations WHERE success'"#;
const SIZE: &str = r#"psql -XAtq -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" -c 'SELECT pg_database_size(current_database())'"#;
const BACK_UP: &str = r#"pg_dump --format=custom -U "$POSTGRES_USER" "$POSTGRES_DB""#;
const LOAD: &str = r#"set -e
dropdb --if-exists -U "$POSTGRES_USER" proteodesk_restored
createdb -U "$POSTGRES_USER" --template=template0 proteodesk_restored
pg_restore --exit-on-error -U "$POSTGRES_USER" -d proteodesk_restored"#;
/// What was ended or used up after the backup must not come back. When the changed database cannot tell which API
/// tokens and recovery codes still work, none of them does. The lists are streamed, because they can be too long for
/// an argument.
const END_ACCESS: &str = r#"set -e
present() { psql -Xqc "COPY ($1) TO STDOUT" -U "$POSTGRES_USER" -d "$POSTGRES_DB" || true; }
{
    cat <<'SQL'
CREATE TEMP TABLE present_tokens (id uuid);
CREATE TEMP TABLE present_codes (user_id uuid, code_hash bytea);
COPY present_tokens FROM STDIN;
SQL
    present 'SELECT id FROM api_tokens WHERE revoked_at IS NULL'
    cat <<'SQL'
\.
COPY present_codes FROM STDIN;
SQL
    present 'SELECT user_id, code_hash FROM recovery_codes'
    cat <<'SQL'
\.
DELETE FROM sessions;
DELETE FROM sign_in_steps;
DELETE FROM sign_in_flows;
DELETE FROM one_time_codes;
DELETE FROM recovery_codes WHERE (user_id, code_hash) NOT IN (SELECT user_id, code_hash FROM present_codes);
UPDATE api_tokens SET revoked_at = now() WHERE revoked_at IS NULL AND id NOT IN (SELECT id FROM present_tokens);
SQL
} | psql -Xq -v ON_ERROR_STOP=1 --single-transaction -U "$POSTGRES_USER" -d proteodesk_restored -f -"#;
const RESTORED: &str = "proteodesk_restored";
const DROP: &str = r#"dropdb --if-exists -U "$POSTGRES_USER" proteodesk_restored"#;
/// The changed database stays under another name until the next time.
const SWAP: &str = r#"set -e
dropdb --if-exists --force -U "$POSTGRES_USER" proteodesk_replaced
psql -Xq -v ON_ERROR_STOP=1 -v name="$POSTGRES_DB" --single-transaction -U "$POSTGRES_USER" -d template1 <<'SQL'
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = :'name';
ALTER DATABASE :"name" RENAME TO proteodesk_replaced;
ALTER DATABASE proteodesk_restored RENAME TO :"name";
SQL"#;

pub struct Compose {
    folder: PathBuf,
}

/// Runs a command to its end and gives what it wrote.
async fn run(command: &mut Command) -> anyhow::Result<String> {
    let program = command.as_std().get_program().to_string_lossy().into_owned();
    let ended = tokio::time::timeout(COMMAND_LIMIT, command.kill_on_drop(true).output())
        .await
        .with_context(|| format!("{program} did not end in time"))?
        .with_context(|| format!("cannot start {program}"))?;
    if !ended.status.success() {
        tracing::error!("{program}: {}", String::from_utf8_lossy(&ended.stderr).trim());
        anyhow::bail!("{program} ended with {}", ended.status);
    }
    Ok(String::from_utf8_lossy(&ended.stdout).trim().to_owned())
}

impl Compose {
    pub fn new(folder: PathBuf) -> anyhow::Result<Self> {
        for name in [COMPOSE_FILE, IMAGES_FILE] {
            anyhow::ensure!(folder.join(name).is_file(), "the installation has no {name}");
        }
        Ok(Self { folder })
    }

    fn compose(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new("docker");
        command.arg("compose").arg("--project-directory").arg(&self.folder);
        command.arg("--file").arg(self.folder.join(COMPOSE_FILE));
        for name in [SETTINGS_FILE, IMAGES_FILE] {
            let file = self.folder.join(name);
            if file.exists() {
                command.arg("--env-file").arg(file);
            }
        }
        command.args(arguments).stdin(Stdio::null());
        command
    }

    fn in_database(&self, script: &str, argument: &str) -> Command {
        self.compose(&["exec", "--no-TTY", DATABASE, "sh", "-c", script, "sh", argument])
    }

    async fn number(&self, script: &str, argument: &str) -> anyhow::Result<i64> {
        let text = run(&mut self.in_database(script, argument)).await?;
        text.parse().context("the database gave no number")
    }

    async fn load(&self, folder: &Path) -> anyhow::Result<()> {
        let dump = std::fs::File::open(folder.join(DUMP)).context("cannot read the backup of the database")?;
        run(self.in_database(LOAD, "").stdin(dump)).await?;
        Ok(())
    }
}

impl Installation for Compose {
    async fn images(&self) -> anyhow::Result<Images> {
        let text = fs::read_to_string(self.folder.join(IMAGES_FILE))
            .await
            .context("cannot read the images of the installation")?;
        Images::parse(&text)
    }

    async fn migration(&self) -> anyhow::Result<i64> {
        self.number(MIGRATION_OF, "").await
    }

    async fn check_space(&self, backups: &Path) -> anyhow::Result<()> {
        let table = run(Command::new("df").args(["-P", "-k"]).arg(backups)).await?;
        let free = table
            .lines()
            .last()
            .and_then(|line| line.split_whitespace().nth(3))
            .and_then(|free| free.parse::<u64>().ok());
        let free = free.context("cannot read the free space")?.saturating_mul(1024);
        let database = u64::try_from(self.number(SIZE, "").await?)?;
        anyhow::ensure!(
            free >= database.saturating_mul(COPIES).saturating_add(FREE_BYTES),
            "there is not enough free space"
        );
        Ok(())
    }

    async fn back_up(&self, folder: &Path) -> anyhow::Result<()> {
        // What is written after the backup would be lost on the way back.
        run(&mut self.compose(&["stop", MANAGEMENT, RENDEZVOUS])).await?;
        for name in SAVED {
            let file = self.folder.join(name);
            if file.exists() {
                run(Command::new("cp").arg("-a").arg(file).arg(folder)).await?;
            }
        }
        let dump = std::fs::File::create(folder.join(DUMP)).context("cannot write the backup of the database")?;
        let written = dump.try_clone()?;
        let mut command = self.in_database(BACK_UP, "");
        // `output` would take the content into memory.
        let ended = tokio::time::timeout(COMMAND_LIMIT, command.stdout(dump).kill_on_drop(true).status())
            .await
            .context("the backup of the database did not end in time")??;
        anyhow::ensure!(ended.success(), "the backup of the database ended with {ended}");
        written.sync_all().context("cannot write the backup of the database")
    }

    async fn test_backup(&self, folder: &Path) -> anyhow::Result<i64> {
        self.load(folder).await?;
        let migration = self.number(MIGRATION_OF, RESTORED).await?;
        run(&mut self.in_database(DROP, "")).await?;
        Ok(migration)
    }

    async fn fetch(&self, images: &Images) -> anyhow::Result<()> {
        for image in images.references() {
            run(Command::new("docker").args(["pull", "--quiet", "--"]).arg(image)).await?;
        }
        Ok(())
    }

    async fn replace(&self, images: &Images) -> anyhow::Result<()> {
        write(&self.folder, IMAGES_FILE, images.text().as_bytes()).await?;
        let arguments = [
            "up",
            "--detach",
            "--no-build",
            "--pull",
            "never",
            "--wait",
            "--wait-timeout",
            HEALTHY_WITHIN_SECONDS,
        ];
        run(&mut self.compose(&arguments)).await?;
        Ok(())
    }

    async fn check_health(&self) -> anyhow::Result<()> {
        let running = run(&mut self.compose(&["ps", "--services", "--status", "running"])).await?;
        let running: Vec<_> = running.lines().collect();
        for part in run(&mut self.compose(&["config", "--services"])).await?.lines() {
            anyhow::ensure!(running.contains(&part), "{part} does not run");
        }
        Ok(())
    }

    async fn restore(&self, folder: &Path) -> anyhow::Result<()> {
        run(&mut self.compose(&["stop", MANAGEMENT])).await?;
        self.load(folder).await?;
        run(&mut self.in_database(END_ACCESS, "")).await?;
        run(&mut self.in_database(SWAP, "")).await?;
        Ok(())
    }
}
