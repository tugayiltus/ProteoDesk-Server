//! File transfers and alarms as devices report them (ADR-0015). The reports have no proof, so they count
//! only for a known session or device. A transfer is reported when it starts, and nothing tells how it ended.

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::{Json, body::Bytes};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::devices::{self, MAX_ID_BYTES, MAX_UUID_BYTES, clean, usable};
use crate::http::{ApiError, Page};
use crate::logs::{self, Log, Wanted};
use crate::sessions::Staff;

const INVALID: ApiError = ApiError::BadRequest("The request body is not valid");
const MAX_PATH_CHARS: usize = 1024;
const MAX_NAME_CHARS: usize = 255;
/// As many as the client reports.
const MAX_FILES: usize = 10;
/// Keeps a forged device from filling the log.
const MAX_EVENTS_PER_SESSION: i64 = 10_000;
/// The client repeats a report for less than this time.
const LATE_MINUTES: i32 = 5;
const JOINED_MINUTES: i32 = 10;
const KEPT_NONCES: i32 = 100;

#[derive(Deserialize)]
struct FileReport {
    id: String,
    uuid: String,
    conn_id: i32,
    r#type: i16,
    path: String,
    is_file: bool,
    /// JSON inside of JSON.
    info: String,
    #[serde(default = "Uuid::new_v4")]
    nonce: Uuid,
}

#[derive(Deserialize)]
struct FileInfo {
    num: i32,
    files: Vec<(String, i64)>,
}

pub async fn store_file(pool: &PgPool, body: &Bytes) -> Result<(), ApiError> {
    let report: FileReport = serde_json::from_slice(body).map_err(|_| INVALID)?;
    let info: FileInfo = serde_json::from_str(&report.info).map_err(|_| INVALID)?;
    // The client names the direction from the side of the device.
    let direction = match report.r#type {
        0 => "from_device",
        1 => "to_device",
        _ => return Err(INVALID),
    };
    if !usable(&report.id, MAX_ID_BYTES) || !usable(&report.uuid, MAX_UUID_BYTES) {
        return Err(INVALID);
    }
    let files: Vec<(String, i64)> = info
        .files
        .iter()
        .take(MAX_FILES)
        .map(|(name, size)| (clean(name, MAX_PATH_CHARS), *size))
        .collect();
    // The device numbers its connections from the start again after a restart. The newest is meant.
    sqlx::query(
        "INSERT INTO file_events (nonce, session_id, direction, path, is_file, file_count, files) SELECT $4, s.id, $5, $6, $7, $8, $9 \
         FROM (SELECT s.id, s.ended_at FROM connection_sessions s JOIN connections c ON c.id = s.connection_id JOIN devices d ON d.id = c.device_id \
         WHERE d.rustdesk_id = $1 AND d.uuid = $2 AND s.conn_id = $3 ORDER BY s.id DESC LIMIT 1) s \
         WHERE (s.ended_at IS NULL OR s.ended_at > now() - make_interval(mins => $10)) \
         AND (SELECT count(*) FROM file_events WHERE session_id = s.id) < $11 ON CONFLICT DO NOTHING",
    )
    .bind(&report.id)
    .bind(&report.uuid)
    .bind(report.conn_id)
    .bind(report.nonce)
    .bind(direction)
    .bind(clean(&report.path, MAX_PATH_CHARS))
    .bind(report.is_file)
    .bind(info.num)
    .bind(sqlx::types::Json(files))
    .bind(LATE_MINUTES)
    .bind(MAX_EVENTS_PER_SESSION)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Deserialize)]
struct AlarmReport {
    id: String,
    uuid: String,
    typ: i16,
    info: String,
    #[serde(default = "Uuid::new_v4")]
    nonce: Uuid,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AlarmInfo {
    id: String,
    name: String,
    ip: String,
    message: String,
}

/// The numbers of the client.
fn alarm_kind(number: i16) -> &'static str {
    match number {
        0 => "address_not_allowed",
        1 => "thirty_attempts",
        2 => "six_attempts_in_a_minute",
        6 => "attempts_from_one_network",
        7 => "terminal_sign_in_attempts",
        8 => "parallel_terminal_sign_ins",
        9 => "outside_the_session",
        10 => "id_not_allowed",
        _ => "unknown",
    }
}

/// Stores an alarm or counts it with one of the same kind from the same device.
pub async fn store_alarm(pool: &PgPool, body: &Bytes) -> Result<(), ApiError> {
    let report: AlarmReport = serde_json::from_slice(body).map_err(|_| INVALID)?;
    let info: AlarmInfo = serde_json::from_str(&report.info).map_err(|_| INVALID)?;
    if !usable(&report.id, MAX_ID_BYTES) || !usable(&report.uuid, MAX_UUID_BYTES) {
        return Err(INVALID);
    }
    let kind = alarm_kind(report.typ);
    let mut transaction = pool.begin().await?;
    // Orders parallel alarms of one device.
    let device: Option<Uuid> = sqlx::query_scalar("SELECT id FROM devices WHERE rustdesk_id = $1 AND uuid = $2 FOR NO KEY UPDATE")
        .bind(&report.id)
        .bind(&report.uuid)
        .fetch_optional(&mut *transaction)
        .await?;
    let Some(device) = device else { return Ok(()) };
    let known: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM alarms WHERE device_id = $1 AND $2 = ANY (nonces))")
        .bind(device)
        .bind(report.nonce)
        .fetch_one(&mut *transaction)
        .await?;
    if known {
        return Ok(());
    }
    let texts = [&info.id, &info.name, &info.ip, &info.message].map(|text| clean(text, MAX_NAME_CHARS));
    let counted = sqlx::query(
        "UPDATE alarms SET count = count + 1, last_at = now(), peer_id = $3, peer_name = $4, address = $5, message = $6, \
         nonces = (nonces || $7)[greatest(1, cardinality(nonces) + 2 - $8):] \
         WHERE id = (SELECT id FROM alarms WHERE device_id = $1 AND kind = $2 AND first_at > now() - make_interval(mins => $9) \
         ORDER BY first_at DESC LIMIT 1)",
    )
    .bind(device)
    .bind(kind)
    .bind(&texts[0])
    .bind(&texts[1])
    .bind(&texts[2])
    .bind(&texts[3])
    .bind(report.nonce)
    .bind(KEPT_NONCES)
    .bind(JOINED_MINUTES)
    .execute(&mut *transaction)
    .await?;
    if counted.rows_affected() == 0 {
        sqlx::query(
            "INSERT INTO alarms (device_id, rustdesk_id, kind, peer_id, peer_name, address, message, nonces) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, ARRAY[$8])",
        )
        .bind(device)
        .bind(&report.id)
        .bind(kind)
        .bind(&texts[0])
        .bind(&texts[1])
        .bind(&texts[2])
        .bind(&texts[3])
        .bind(report.nonce)
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(())
}

#[derive(FromRow, Serialize)]
pub struct FileRow {
    id: i64,
    #[serde(with = "time::serde::rfc3339")]
    at: OffsetDateTime,
    device: String,
    user: Option<String>,
    direction: String,
    path: String,
    is_file: bool,
    file_count: i32,
    files: Value,
    connection: Uuid,
    /// A transfer that was running at this time was broken off.
    #[serde(with = "time::serde::rfc3339::option")]
    session_ended_at: Option<OffsetDateTime>,
}

impl Log for FileRow {
    const NAME: &'static str = "files";
    const COLUMNS: &'static [&'static str] = &[
        "at",
        "device",
        "user",
        "direction",
        "path",
        "is_file",
        "file_count",
        "files",
        "connection",
        "session_ended_at",
    ];

    fn statement() -> String {
        format!(
            "SELECT f.id, f.at, c.rustdesk_id AS device, c.username AS user, f.direction, f.path, f.is_file, f.file_count, f.files, \
             c.id AS connection, s.ended_at AS session_ended_at FROM file_events f JOIN connection_sessions s ON s.id = f.session_id \
             JOIN connections c ON c.id = s.connection_id WHERE {} AND ($2::text IS NULL OR c.rustdesk_id = $2) ORDER BY f.at DESC, f.id DESC",
            devices::in_scope("c.device_id")
        )
    }
}

#[derive(FromRow, Serialize)]
pub struct AlarmRow {
    id: i64,
    #[serde(with = "time::serde::rfc3339")]
    first_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    last_at: OffsetDateTime,
    count: i32,
    device: String,
    kind: String,
    peer_id: String,
    peer_name: String,
    address: String,
    message: String,
}

impl Log for AlarmRow {
    const NAME: &'static str = "alarms";
    const COLUMNS: &'static [&'static str] = &["first_at", "last_at", "count", "device", "kind", "peer_id", "peer_name", "address", "message"];

    fn statement() -> String {
        format!(
            "SELECT a.id, a.first_at, a.last_at, a.count, a.rustdesk_id AS device, a.kind, a.peer_id, a.peer_name, a.address, a.message \
             FROM alarms a WHERE {} AND ($2::text IS NULL OR a.rustdesk_id = $2) ORDER BY a.last_at DESC, a.id DESC",
            devices::in_scope("a.device_id")
        )
    }
}

/// One page of a log of devices.
pub async fn list<L: Log>(staff: Staff, State(pool): State<PgPool>, page: Page, filter: Wanted) -> Result<Json<Value>, ApiError> {
    logs::page::<L>(&pool, staff.limit(), &filter, &page).await
}

/// All rows of a log of devices as a file.
pub async fn file<L: Log>(staff: Staff, State(pool): State<PgPool>, filter: Wanted) -> Response {
    logs::csv::<L>(pool, staff.limit(), filter.0).into_response()
}
