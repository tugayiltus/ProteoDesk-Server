//! Updates the server on its host (ADR-0021). Without arguments it waits for requests, with arguments it sends one.

#![deny(clippy::unwrap_used, clippy::expect_used)]

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail, ensure};
use proteodesk_management::releases::Source;
use proteodesk_management::server_update::Helper;
use proteodesk_management::server_update::compose::Compose;
use proteodesk_management::server_update::socket;
use serde_json::{Value, json};
use uuid::Uuid;

const USAGE: &str = "\
usage: proteodesk-helper
       proteodesk-helper status | history
       proteodesk-helper check <version>
       proteodesk-helper apply <version> [--accept-lasting-changes]
       proteodesk-helper recover <update> [--accept-old-backup]

Without a request it runs as the helper and needs these settings:
  PROTEODESK_INSTALLATION        folder with compose.yaml and images.env
  PROTEODESK_HELPER_FOLDER       folder for bundles, backups and history, closed for other users
  PROTEODESK_UPDATE_ROOT_FILE    root of trust for releases
  PROTEODESK_HELPER_CALLER       user ID of the management service";
const DEFAULT_SOCKET: &str = "/run/proteodesk-helper/helper.sock";
const RIGHTS_OF_OTHERS: u32 = 0o077;
const WRONG_USE: u8 = 2;

fn setting(name: &str) -> anyhow::Result<PathBuf> {
    env::var_os(name).map(PathBuf::from).with_context(|| format!("{name} is not set"))
}

async fn serve(socket: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let folder = setting("PROTEODESK_HELPER_FOLDER")?;
    let rights = std::fs::metadata(&folder).context("cannot read PROTEODESK_HELPER_FOLDER")?.permissions().mode();
    ensure!(rights & RIGHTS_OF_OTHERS == 0, "other users can open PROTEODESK_HELPER_FOLDER");
    let root = std::fs::read(setting("PROTEODESK_UPDATE_ROOT_FILE")?).context("cannot read PROTEODESK_UPDATE_ROOT_FILE")?;
    let source = Source::new(root, folder.join("updates"))?;
    let caller = env::var("PROTEODESK_HELPER_CALLER").context("PROTEODESK_HELPER_CALLER is not set")?;
    let caller = caller.parse().context("PROTEODESK_HELPER_CALLER is not a user ID")?;
    let helper = Helper::new(Compose::new(setting("PROTEODESK_INSTALLATION")?)?, source, folder);
    helper.resume().await?;
    socket::serve(helper, socket, caller).await
}

fn request(arguments: &[&str]) -> Option<Value> {
    Some(match arguments {
        ["status"] => json!({ "request": "status" }),
        ["history"] => json!({ "request": "history" }),
        ["check", version] => json!({ "request": "check", "version": version }),
        ["apply", version] => json!({ "request": "apply", "id": Uuid::new_v4(), "version": version }),
        ["apply", version, "--accept-lasting-changes"] => {
            json!({ "request": "apply", "id": Uuid::new_v4(), "version": version, "accept_lasting_changes": true })
        }
        ["recover", id] => json!({ "request": "recover", "id": id }),
        ["recover", id, "--accept-old-backup"] => json!({ "request": "recover", "id": id, "accept_old_backup": true }),
        _ => return None,
    })
}

async fn send(socket: &Path, request: &Value) -> anyhow::Result<()> {
    let answer = socket::ask(socket, request).await?;
    if let Some(reason) = answer["refused"].as_str() {
        bail!("{reason}");
    }
    println!("{answer:#}");
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt().with_writer(std::io::stderr).init();
    let socket = env::var_os("PROTEODESK_HELPER_SOCKET").map_or_else(|| DEFAULT_SOCKET.into(), PathBuf::from);
    let arguments: Vec<_> = env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let ended = if arguments.is_empty() {
        serve(&socket).await
    } else if let Some(request) = request(&arguments) {
        send(&socket, &request).await
    } else {
        eprintln!("{USAGE}");
        return ExitCode::from(WRONG_USE);
    };
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}
