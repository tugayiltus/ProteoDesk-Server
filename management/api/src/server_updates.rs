//! Passes the wishes of an administrator to the helper on the host, which alone updates the server (ADR-0021).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, State};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::audit::{self, Event};
use crate::devices;
use crate::http::{ApiError, Input};
use crate::maintenance;
use crate::server_update::socket;
use crate::sessions::Admin;

const NO_HELPER: ApiError = ApiError::BadRequest("No update helper is configured");
const NO_ANSWER: ApiError = ApiError::Unavailable("The update helper does not answer");
/// The check of a release reads files and asks the database, but starts nothing that takes longer.
const ANSWER_LIMIT: Duration = Duration::from_secs(30);
const MAX_REASON: usize = 200;

/// The socket of the helper.
pub struct Host(PathBuf);

impl Host {
    pub fn new(socket: PathBuf) -> Self {
        Self(socket)
    }

    /// The answer to one request, without its name.
    async fn ask(&self, request: Value, answer: &str) -> Result<Value, ApiError> {
        let reply = tokio::time::timeout(ANSWER_LIMIT, socket::ask(&self.0, &request)).await;
        let mut reply = match reply {
            Ok(Ok(reply)) => reply,
            Ok(Err(error)) => {
                tracing::warn!("update helper: {error:#}");
                return Err(NO_ANSWER);
            }
            Err(_) => return Err(NO_ANSWER),
        };
        if let Some(reason) = reply["refused"].as_str() {
            return Err(ApiError::Refused(reason.to_owned()));
        }
        Ok(reply[answer].take())
    }
}

type Helper = Option<Extension<Arc<Host>>>;

/// The installed version and the last update.
pub async fn status(_: Admin, helper: Helper) -> Result<Json<Value>, ApiError> {
    let Some(Extension(host)) = helper else {
        return Ok(Json(json!({ "helper": false })));
    };
    let mut status = host.ask(json!({ "request": "status" }), "status").await?;
    status["helper"] = json!(true);
    Ok(Json(status))
}

pub async fn history(_: Admin, helper: Helper) -> Result<Json<Value>, ApiError> {
    let Extension(host) = helper.ok_or(NO_HELPER)?;
    Ok(Json(host.ask(json!({ "request": "history" }), "history").await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wish {
    version: String,
    #[serde(default)]
    accept_lasting_changes: bool,
    /// Why this update does not wait for the maintenance window.
    #[serde(default)]
    outside_window: String,
}

/// What an update to this version means.
pub async fn check(_: Admin, helper: Helper, Input(wish): Input<Wish>) -> Result<Json<Value>, ApiError> {
    let Extension(host) = helper.ok_or(NO_HELPER)?;
    let request = json!({ "request": "check", "version": wish.version });
    Ok(Json(host.ask(request, "check").await?))
}

pub async fn start(admin: Admin, State(pool): State<PgPool>, helper: Helper, Input(wish): Input<Wish>) -> Result<Json<Value>, ApiError> {
    let Wish {
        version,
        accept_lasting_changes: accepted,
        outside_window,
    } = wish;
    if helper.is_none() {
        return Err(NO_HELPER);
    }
    let mut changes = json!({ "accept_lasting_changes": accepted });
    if let Some(refusal) = maintenance::refusal(&pool).await? {
        let reason = devices::clean(&outside_window, MAX_REASON);
        if reason.trim().is_empty() {
            refused(&pool, admin.actor(), &version, &refusal).await?;
            return Err(ApiError::Refused(refusal));
        }
        changes["outside_window"] = json!(reason);
    }
    let request = json!({ "request": "apply", "id": Uuid::new_v4(), "version": version, "accept_lasting_changes": accepted, "by": admin.user().username });
    let event = Event {
        actor: admin.actor(),
        action: "server_update.ordered",
        scope: "updates",
        target: &version,
        changes,
    };
    order(&pool, helper, request, event).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Way {
    id: Uuid,
}

/// Goes back to what ran before this update.
pub async fn recover(admin: Admin, State(pool): State<PgPool>, helper: Helper, Input(way): Input<Way>) -> Result<Json<Value>, ApiError> {
    let event = Event {
        actor: admin.actor(),
        action: "server_update.recovery_ordered",
        scope: "updates",
        target: &way.id.to_string(),
        changes: json!({}),
    };
    order(&pool, helper, json!({ "request": "recover", "id": way.id, "by": admin.user().username }), event).await
}

/// The order is on record before the helper knows it, so an answer that gets lost hides nothing. The helper keeps the
/// name as well, because going back can replace the database with these records.
async fn order(pool: &PgPool, helper: Helper, request: Value, event: Event<'_>) -> Result<Json<Value>, ApiError> {
    let Extension(host) = helper.ok_or(NO_HELPER)?;
    let (actor, target) = (event.actor, event.target);
    audit::record(&mut *pool.acquire().await?, event).await?;
    let run = host.ask(request, "run").await;
    if let Err(ApiError::Refused(reason)) = &run {
        refused(pool, actor, target, reason).await?;
    }
    run.map(Json)
}

async fn refused(pool: &PgPool, actor: Option<(Uuid, &str)>, target: &str, reason: &str) -> sqlx::Result<()> {
    let refused = Event {
        actor,
        action: "server_update.refused",
        scope: "updates",
        target,
        changes: json!({ "reason": reason }),
    };
    audit::record(&mut *pool.acquire().await?, refused).await
}
