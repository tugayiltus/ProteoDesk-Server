//! Deletes connections, file events and alarms after a set time. The administration log stays (ADR-0015).

use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::audit::{self, Event};
use crate::http::ApiError;
use crate::sessions::Admin;

const EVERY: Duration = Duration::from_secs(60 * 60);
const BATCH: i64 = 1000;
/// A session of some days is not deleted while it runs.
const DAYS: std::ops::RangeInclusive<i32> = 7..=3650;

/// A connection goes with its sessions, files and notes, so it stays as long as one of these is young enough.
const OLD: [(&str, &str); 3] = [
    (
        "files",
        "DELETE FROM file_events WHERE id IN (SELECT id FROM file_events WHERE at < now() - make_interval(days => $1) LIMIT $2)",
    ),
    (
        "connections",
        "DELETE FROM connections WHERE id IN (SELECT c.id FROM connections c WHERE c.decided_at < now() - make_interval(days => $1) \
         AND NOT EXISTS (SELECT FROM connection_sessions s LEFT JOIN file_events f ON f.session_id = s.id WHERE s.connection_id = c.id \
         AND greatest(s.reached_at, s.authorized_at, s.ended_at, f.at) >= now() - make_interval(days => $1)) LIMIT $2)",
    ),
    (
        "alarms",
        "DELETE FROM alarms WHERE id IN (SELECT id FROM alarms WHERE last_at < now() - make_interval(days => $1) LIMIT $2)",
    ),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retention {
    days: i32,
}

async fn days(pool: &PgPool) -> sqlx::Result<i32> {
    sqlx::query_scalar("SELECT days FROM log_retention").fetch_one(pool).await
}

pub async fn show(_: Admin, State(pool): State<PgPool>) -> Result<Json<Value>, ApiError> {
    Ok(Json(json!({ "days": days(&pool).await? })))
}

pub async fn set(admin: Admin, State(pool): State<PgPool>, Json(wanted): Json<Retention>) -> Result<StatusCode, ApiError> {
    if !DAYS.contains(&wanted.days) {
        return Err(ApiError::BadRequest("The number of days must be between 7 and 3650"));
    }
    let mut transaction = pool.begin().await?;
    let before: i32 = sqlx::query_scalar("SELECT days FROM log_retention FOR UPDATE")
        .fetch_one(&mut *transaction)
        .await?;
    sqlx::query("UPDATE log_retention SET days = $1")
        .bind(wanted.days)
        .execute(&mut *transaction)
        .await?;
    let event = Event {
        actor: admin.actor(),
        action: "logs.retention",
        scope: "logs",
        target: "retention",
        changes: json!({ "before": before, "after": wanted.days }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes what is too old, now and every hour.
pub async fn keep_clean(pool: PgPool) {
    let mut timer = tokio::time::interval(EVERY);
    loop {
        timer.tick().await;
        if let Err(error) = clean_up(&pool).await {
            tracing::error!(%error, "old logs were not deleted");
        }
    }
}

pub async fn clean_up(pool: &PgPool) -> sqlx::Result<()> {
    let days = days(pool).await?;
    let mut deleted = Map::new();
    let outcome = delete_old(pool, days, &mut deleted).await;
    // What is gone is recorded, also when a later batch failed.
    if !deleted.is_empty() {
        let event = Event {
            actor: None,
            action: "logs.clean_up",
            scope: "logs",
            target: "retention",
            changes: json!({ "days": days, "deleted": deleted }),
        };
        audit::record_own(&mut *pool.acquire().await?, event).await?;
    }
    outcome
}

/// Small batches keep the locks short.
async fn delete_old(pool: &PgPool, days: i32, deleted: &mut Map<String, Value>) -> sqlx::Result<()> {
    for (log, statement) in OLD {
        let mut count = 0;
        loop {
            let rows = sqlx::query(statement).bind(days).bind(BATCH).execute(pool).await?.rows_affected();
            if rows == 0 {
                break;
            }
            count += rows;
            deleted.insert(log.to_owned(), json!(count));
        }
    }
    Ok(())
}
