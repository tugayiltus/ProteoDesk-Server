//! The maintenance window of the server: when an administrator starts an update without a reason (ADR-0027).

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::types::Json as Stored;
use time::{OffsetDateTime, PrimitiveDateTime};

use crate::audit::{self, Event};
use crate::http::{ApiError, Input};
use crate::offers;
use crate::sessions::Admin;
use crate::updates;

/// The days count from Monday as 1 and belong to the start of the window. A window that ends before it starts ends on
/// the next day.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub days: Vec<u8>,
    pub from: String,
    pub to: String,
    /// A name of the time zone database, like `Europe/Berlin`.
    pub time_zone: String,
}

/// Whether a clock on the wall in the time zone shows a time in the window. So an hour that a change to summer time
/// skips never opens it, and an hour that comes twice opens it twice. PostgreSQL knows the rules of the time zones.
pub async fn is_open(pool: &PgPool, window: &Window, now: OffsetDateTime) -> sqlx::Result<bool> {
    let clock: PrimitiveDateTime = sqlx::query_scalar("SELECT $1::timestamptz AT TIME ZONE $2")
        .bind(now)
        .bind(&window.time_zone)
        .fetch_one(pool)
        .await?;
    Ok(offers::is_open(&window.days, &window.from, &window.to, clock.assume_utc()))
}

async fn stored(pool: &PgPool) -> sqlx::Result<Option<Window>> {
    let window: Option<Stored<Window>> = sqlx::query_scalar("SELECT server_window FROM update_settings").fetch_one(pool).await?;
    Ok(window.map(|Stored(window)| window))
}

/// Why an update has to wait, or nothing when it can start now.
pub async fn refusal(pool: &PgPool) -> sqlx::Result<Option<String>> {
    let Some(window) = stored(pool).await? else {
        return Ok(None);
    };
    if is_open(pool, &window, OffsetDateTime::now_utc()).await? {
        return Ok(None);
    }
    let Window { from, to, time_zone, .. } = window;
    Ok(Some(format!(
        "The maintenance window is closed. It is open from {from} to {to} in {time_zone} on the chosen days"
    )))
}

pub async fn window(_: Admin, State(pool): State<PgPool>) -> Result<Json<Value>, ApiError> {
    let window = stored(&pool).await?;
    let open = match &window {
        Some(window) => is_open(&pool, window, OffsetDateTime::now_utc()).await?,
        None => true,
    };
    Ok(Json(json!({ "window": window, "open": open })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowChange {
    /// Null lets the server be updated at any time.
    #[serde(deserialize_with = "Option::deserialize")]
    window: Option<Window>,
}

pub async fn set_window(admin: Admin, State(pool): State<PgPool>, Input(input): Input<WindowChange>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    if let Some(Window { days, from, to, time_zone }) = &input.window {
        updates::check_window(days, from, to)?;
        let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_timezone_names WHERE name = $1)")
            .bind(time_zone)
            .fetch_one(&mut *transaction)
            .await?;
        if !exists {
            return Err(ApiError::BadRequest("The time zone needs a name like Europe/Berlin"));
        }
    }
    let before: Option<Value> = sqlx::query_scalar("SELECT server_window FROM update_settings FOR UPDATE")
        .fetch_one(&mut *transaction)
        .await?;
    let after = input.window.map(serde_json::to_value).transpose().map_err(anyhow::Error::from)?;
    if before == after {
        return Ok(StatusCode::NO_CONTENT);
    }
    sqlx::query("UPDATE update_settings SET server_window = $1")
        .bind(&after)
        .execute(&mut *transaction)
        .await?;
    let event = Event {
        actor: admin.actor(),
        action: "server_update.window_set",
        scope: "updates",
        target: "server",
        changes: json!({ "window": { "from": before, "to": after } }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
