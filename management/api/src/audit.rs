//! Append-only record of administrative actions. Callers must pass `REDACTED`
//! in place of any password, code or token.

use axum::Json;
use axum::extract::State;
use axum::response::Response;
use serde::Serialize;
use serde_json::Value;
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::http::{ApiError, Page};
use crate::logs::{self, Log, Wanted};
use crate::sessions::Admin;

pub const REDACTED: &str = "[redacted]";

pub struct Event<'a> {
    pub actor: Option<(Uuid, &'a str)>,
    pub action: &'static str,
    pub scope: &'static str,
    pub target: &'a str,
    pub changes: Value,
}

pub async fn record(connection: &mut PgConnection, event: Event<'_>) -> sqlx::Result<()> {
    let (actor_id, actor_name) = event.actor.map_or((None, "anonymous"), |(id, name)| (Some(id), name));
    insert(connection, actor_id, actor_name, event).await
}

/// Records what the service did on its own.
pub async fn record_own(connection: &mut PgConnection, event: Event<'_>) -> sqlx::Result<()> {
    insert(connection, None, "service", event).await
}

async fn insert(connection: &mut PgConnection, actor_id: Option<Uuid>, actor_name: &str, event: Event<'_>) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO audit_events (actor_id, actor_name, action, scope, target, changes) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(actor_id)
        .bind(actor_name)
        .bind(event.action)
        .bind(event.scope)
        .bind(event.target)
        .bind(event.changes)
        .execute(connection)
        .await?;
    Ok(())
}

#[derive(FromRow, Serialize)]
pub struct Row {
    id: i64,
    #[serde(with = "time::serde::rfc3339")]
    at: OffsetDateTime,
    actor_id: Option<Uuid>,
    actor: String,
    action: String,
    scope: String,
    target: String,
    changes: Value,
}

impl Log for Row {
    const NAME: &'static str = "administration";
    const COLUMNS: &'static [&'static str] = &["at", "actor", "action", "scope", "target", "changes"];

    fn statement() -> String {
        // Only global administrators read this log, so $1 is always NULL.
        "SELECT id, at, actor_id, actor_name AS actor, action, scope, target, changes FROM audit_events \
         WHERE $1::uuid IS NULL AND ($2::text IS NULL OR target = $2) ORDER BY id DESC"
            .to_owned()
    }
}

pub async fn list(_: Admin, State(pool): State<PgPool>, page: Page, filter: Wanted) -> Result<Json<Value>, ApiError> {
    logs::page::<Row>(&pool, None, &filter, &page).await
}

pub async fn file(_: Admin, State(pool): State<PgPool>, filter: Wanted) -> Result<Response, ApiError> {
    logs::csv::<Row>(pool, None, filter.0).await
}
