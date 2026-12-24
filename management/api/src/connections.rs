//! The connection log: decisions from `admission`, with the start and end that the device reports.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::devices::{self, MAX_ID_BYTES, MAX_UUID_BYTES, usable};
use crate::events;
use crate::http::ApiError;
use crate::logs::Log;

#[derive(Deserialize)]
struct Report {
    id: String,
    uuid: String,
    conn_id: i32,
    #[serde(default)]
    action: String,
    #[serde(default)]
    conn_audit_ref: String,
    /// Sent when the person passed the checks of the device.
    peer: Option<Value>,
}

/// A report from a device. The client sends no proof of its identity, so a report counts only
/// after one that carried the random reference of an allowed connection to that device.
/// Every report gets the same empty reply and changes nothing when it is repeated. The client takes
/// a reply with a body as a failure.
pub async fn report(State(pool): State<PgPool>, Path(kind): Path<String>, body: Bytes) -> Result<StatusCode, ApiError> {
    match kind.as_str() {
        "conn" => {}
        "file" => return events::store_file(&pool, &body).await.map(|()| StatusCode::OK),
        "alarm" => return events::store_alarm(&pool, &body).await.map(|()| StatusCode::OK),
        _ => return Err(ApiError::NotFound),
    }
    let report: Report = serde_json::from_slice(&body).map_err(|_| ApiError::BadRequest("The request body is not valid"))?;
    if usable(&report.id, MAX_ID_BYTES) && usable(&report.uuid, MAX_UUID_BYTES) {
        store(&pool, &report).await?;
    }
    Ok(StatusCode::OK)
}

async fn store(pool: &PgPool, report: &Report) -> sqlx::Result<()> {
    if report.action == "new" {
        let Ok(reference) = report.conn_audit_ref.parse::<Uuid>() else {
            return Ok(());
        };
        sqlx::query(
            "INSERT INTO connection_sessions (connection_id, conn_id) SELECT c.id, $4 FROM connections c JOIN devices d ON d.id = c.device_id \
             WHERE c.id = $3 AND c.allowed AND d.rustdesk_id = $1 AND d.uuid = $2 ON CONFLICT DO NOTHING",
        )
        .bind(&report.id)
        .bind(&report.uuid)
        .bind(reference)
        .bind(report.conn_id)
        .execute(pool)
        .await?;
        return Ok(());
    }
    let column = match (report.action.as_str(), &report.peer) {
        ("close", _) => "ended_at",
        ("", Some(_)) => "authorized_at",
        _ => return Ok(()),
    };
    // The device numbers its connections from the start again after a restart. The newest is meant.
    let change = format!(
        "UPDATE connection_sessions SET {column} = now() WHERE {column} IS NULL AND ended_at IS NULL AND id = (SELECT s.id FROM connection_sessions s \
         JOIN connections c ON c.id = s.connection_id JOIN devices d ON d.id = c.device_id \
         WHERE d.rustdesk_id = $1 AND d.uuid = $2 AND s.conn_id = $3 ORDER BY s.id DESC LIMIT 1)"
    );
    sqlx::query(sqlx::AssertSqlSafe(change))
        .bind(&report.id)
        .bind(&report.uuid)
        .bind(report.conn_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(FromRow, Serialize)]
pub struct Row {
    id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    decided_at: OffsetDateTime,
    user: Option<String>,
    device: String,
    address: String,
    connection_type: Option<String>,
    transport: String,
    allowed: bool,
    reason: String,
    roles: Vec<String>,
    forbidden: Vec<String>,
    attempts: i32,
    state: String,
    #[serde(with = "time::serde::rfc3339::option")]
    started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    ended_at: Option<OffsetDateTime>,
    /// The latest order to end the session: waiting, confirmed or expired.
    disconnect: Option<String>,
    /// As author, text and time.
    notes: Value,
}

impl Log for Row {
    const NAME: &'static str = "connections";
    const COLUMNS: &'static [&'static str] = &[
        "decided_at",
        "user",
        "device",
        "address",
        "connection_type",
        "transport",
        "state",
        "reason",
        "roles",
        "forbidden",
        "attempts",
        "started_at",
        "ended_at",
        "disconnect",
        "notes",
        "id",
    ];

    fn statement() -> String {
        format!(
            "SELECT c.id, c.decided_at, c.username AS user, c.rustdesk_id AS device, c.address, c.connection_type, c.transport, c.allowed, c.reason, \
             c.roles, c.forbidden, c.attempts, s.started_at, CASE WHEN s.open = 0 THEN s.ended_at END AS ended_at, \
             CASE WHEN NOT c.allowed THEN 'refused' WHEN s.sessions = 0 THEN 'allowed' \
             WHEN s.started_at IS NULL THEN CASE WHEN s.open > 0 THEN 'reached' ELSE 'not_authorized' END \
             WHEN s.running > 0 THEN 'started' ELSE 'ended' END AS state, \
             (SELECT CASE WHEN bool_or(o.confirmed_at IS NULL AND o.expires_at > now()) THEN 'waiting' \
             WHEN bool_and(o.confirmed_at IS NOT NULL) THEN 'confirmed' WHEN bool_or(o.confirmed_at IS NULL AND o.expires_at <= now()) THEN 'expired' END \
             FROM connection_sessions s LEFT JOIN disconnect_orders o ON o.session_id = s.id WHERE s.connection_id = c.id) AS disconnect, \
             (SELECT coalesce(jsonb_agg(jsonb_build_object('author', author_name, 'text', text, 'changed_at', changed_at) ORDER BY changed_at), '[]') \
             FROM connection_notes WHERE connection_id = c.id) AS notes \
             FROM connections c CROSS JOIN LATERAL (SELECT count(*) AS sessions, min(authorized_at) AS started_at, max(ended_at) AS ended_at, \
             count(*) FILTER (WHERE ended_at IS NULL) AS open, count(*) FILTER (WHERE authorized_at IS NOT NULL AND ended_at IS NULL) AS running \
             FROM connection_sessions WHERE connection_id = c.id) s \
             WHERE {} AND ($2::text IS NULL OR c.rustdesk_id = $2) ORDER BY c.decided_at DESC, c.id",
            devices::in_scope("c.device_id")
        )
    }
}
