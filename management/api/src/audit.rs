//! Append-only record of administrative actions. Callers must pass `REDACTED`
//! in place of any password, code or token.

use axum::Json;
use axum::extract::State;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::http::{ApiError, Page};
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
struct Row {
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

pub async fn list(_: Admin, State(pool): State<PgPool>, page: Page) -> Result<Json<Value>, ApiError> {
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_events").fetch_one(&pool).await?;
    let items: Vec<Row> =
        sqlx::query_as("SELECT id, at, actor_id, actor_name AS actor, action, scope, target, changes FROM audit_events ORDER BY id DESC LIMIT $1 OFFSET $2")
            .bind(page.limit)
            .bind(page.offset)
            .fetch_all(&pool)
            .await?;
    Ok(Json(json!({ "total": total, "items": items })))
}
