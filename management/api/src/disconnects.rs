//! Orders to end a session. A device gets them only after a proof, and only its own report confirms the end (ADR-0012).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::audit::{self, Event};
use crate::http::ApiError;
use crate::sessions::Admin;

const ORDER_SECONDS: i32 = 60;

/// Orders the end of all sessions of a connection. Only a confirmed order proves an end: anyone who knows
/// the ID and the UUID of the device can report one, and a session that runs on must stay within reach.
pub async fn order(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let (device, verified): (String, bool) = sqlx::query_as(
        "SELECT c.rustdesk_id, coalesce(d.verified_at IS NOT NULL AND d.disabled_at IS NULL, false) \
         FROM connections c LEFT JOIN devices d ON d.id = c.device_id WHERE c.id = $1 FOR KEY SHARE OF c",
    )
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or(ApiError::NotFound)?;
    if !verified {
        return Err(ApiError::Conflict("Not supported by this client"));
    }
    let open: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM connection_sessions WHERE connection_id = $1 \
         AND NOT EXISTS (SELECT FROM disconnect_orders WHERE session_id = id AND confirmed_at IS NOT NULL) FOR UPDATE",
    )
    .bind(id)
    .fetch_all(&mut *transaction)
    .await?;
    if open.is_empty() {
        return Err(ApiError::Conflict("The session has already ended"));
    }
    let ordered = sqlx::query(
        "INSERT INTO disconnect_orders (session_id, expires_at) SELECT session, now() + make_interval(secs => $2) FROM unnest($1) session \
         ON CONFLICT (session_id) DO UPDATE SET expires_at = EXCLUDED.expires_at \
         WHERE disconnect_orders.confirmed_at IS NULL AND disconnect_orders.expires_at <= now()",
    )
    .bind(&open)
    .bind(ORDER_SECONDS)
    .execute(&mut *transaction)
    .await?;
    if ordered.rows_affected() == 0 {
        return Err(ApiError::Conflict("The device was already asked to end the session"));
    }
    let event = Event {
        actor: admin.actor(),
        action: "connection.disconnect",
        scope: "connections",
        target: &device,
        changes: json!({ "connection": id }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

/// Whether the device should ask. A reported end has no proof, so it does not cancel an order.
pub async fn waiting(pool: &PgPool, rustdesk_id: &str, uuid: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM disconnect_orders o JOIN connection_sessions s ON s.id = o.session_id \
         JOIN connections c ON c.id = s.connection_id JOIN devices d ON d.id = c.device_id WHERE d.rustdesk_id = $1 AND d.uuid = $2 \
         AND d.verified_at IS NOT NULL AND d.disabled_at IS NULL AND o.confirmed_at IS NULL AND o.expires_at > now())",
    )
    .bind(rustdesk_id)
    .bind(uuid)
    .fetch_one(pool)
    .await
}

/// The orders for a proven device. The device numbers its connections from the start again after a restart,
/// so the reference of the connection says which one is meant.
pub async fn offer(connection: &mut PgConnection, device: Uuid) -> sqlx::Result<Vec<Value>> {
    let orders: Vec<(i64, Uuid, i32)> = sqlx::query_as(
        "SELECT s.id, c.id, s.conn_id FROM disconnect_orders o JOIN connection_sessions s ON s.id = o.session_id \
         JOIN connections c ON c.id = s.connection_id WHERE c.device_id = $1 AND o.confirmed_at IS NULL AND o.expires_at > now() ORDER BY s.id",
    )
    .bind(device)
    .fetch_all(connection)
    .await?;
    let orders = orders.into_iter();
    Ok(orders
        .map(|(number, reference, conn_id)| json!({ "number": number, "conn_audit_ref": reference, "conn_id": conn_id }))
        .collect())
}

/// The device sends this once the session has ended.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    number: i64,
}

pub async fn confirm(pool: &PgPool, device: Uuid, report: &Report) -> Result<StatusCode, ApiError> {
    let confirmed = sqlx::query(
        "WITH ordered AS (UPDATE disconnect_orders o SET confirmed_at = coalesce(o.confirmed_at, now()) \
         FROM connection_sessions s JOIN connections c ON c.id = s.connection_id \
         WHERE o.session_id = $2 AND s.id = o.session_id AND c.device_id = $1 RETURNING o.session_id) \
         UPDATE connection_sessions SET ended_at = coalesce(ended_at, now()) WHERE id IN (SELECT session_id FROM ordered)",
    )
    .bind(device)
    .bind(report.number)
    .execute(pool)
    .await?;
    if confirmed.rows_affected() == 0 {
        return Err(ApiError::Conflict("This disconnect was not ordered"));
    }
    Ok(StatusCode::NO_CONTENT)
}
