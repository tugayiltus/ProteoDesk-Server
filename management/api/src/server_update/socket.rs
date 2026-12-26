//! The way to the helper: a Unix socket with one request and one answer for each connection, both as JSON.

use std::os::unix::fs::{PermissionsExt, chown};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use super::{Helper, Installation};

const ROOT: u32 = 0;
const MAX_REQUEST_BYTES: u64 = 4096;
const REQUEST_LIMIT: Duration = Duration::from_secs(5);
const ONLY_OWNER: u32 = 0o600;

/// Answers root and one other user, by the user that the system names for the connection.
pub async fn serve<I: Installation>(helper: Arc<Helper<I>>, path: &Path, caller: u32) -> anyhow::Result<()> {
    // A helper that was stopped leaves its socket.
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error).context("cannot replace the socket"),
        _ => {}
    }
    let listener = UnixListener::bind(path).context("cannot open the socket")?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(ONLY_OWNER)).context("cannot protect the socket")?;
    chown(path, Some(caller), None).context("cannot give the socket to its caller")?;
    loop {
        let (stream, _) = listener.accept().await.context("the socket is closed")?;
        let user = stream.peer_cred().map(|peer| peer.uid());
        let is_root = matches!(user, Ok(ROOT));
        if !is_root && !matches!(user, Ok(user) if user == caller) {
            tracing::warn!("a request of another user was refused: {user:?}");
            continue;
        }
        let helper = Arc::clone(&helper);
        tokio::spawn(async move {
            if let Err(error) = answer(&helper, stream, is_root).await {
                tracing::warn!("a request has no answer: {error:#}");
            }
        });
    }
}

async fn answer<I: Installation>(helper: &Arc<Helper<I>>, mut stream: UnixStream, is_root: bool) -> anyhow::Result<()> {
    let mut text = Vec::new();
    let mut limited = (&mut stream).take(MAX_REQUEST_BYTES);
    tokio::time::timeout(REQUEST_LIMIT, limited.read_to_end(&mut text))
        .await
        .context("the request did not end in time")??;
    let answer = match serde_json::from_slice(&text) {
        Err(_) => json!({ "refused": "The request is not valid" }),
        Ok(request) => match helper.answer(request, is_root).await {
            Ok(answer) => serde_json::to_value(answer)?,
            Err(error) => {
                tracing::error!("{error:#}");
                json!({ "refused": "The helper failed. Its log on the host has the reason" })
            }
        },
    };
    stream.write_all(answer.to_string().as_bytes()).await?;
    stream.shutdown().await?;
    Ok(())
}

/// Sends one request to the helper.
pub async fn ask(path: &Path, request: &Value) -> anyhow::Result<Value> {
    let mut stream = UnixStream::connect(path).await.context("cannot reach the helper")?;
    stream.write_all(request.to_string().as_bytes()).await?;
    stream.shutdown().await?;
    let mut text = Vec::new();
    stream.read_to_end(&mut text).await?;
    serde_json::from_slice(&text).context("the helper gave no answer")
}
