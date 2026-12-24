//! Changes of a RustDesk ID: the service reserves the new ID, the device registers it, and only its
//! reported success moves the ID (ADR-0014).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, Event};
use crate::http::{ApiError, Input};
use crate::sessions::Admin;

const NOT_AVAILABLE: ApiError = ApiError::Conflict("This ID is in use, reserved or was given up by another device");
const INVALID_ID: ApiError = ApiError::BadRequest("An ID starts with a letter and has 6 to 16 letters, digits, hyphens and underscores");
const OUTDATED: ApiError = ApiError::Conflict("This change of the ID is not waiting any more");
const RESERVED_HOURS: i32 = 24;
/// How many changes of one device the console shows.
const SHOWN_CHANGES: i64 = 50;

/// What the client accepts, without the letters of other scripts that it allows.
fn is_valid(id: &str) -> bool {
    (6..=16).contains(&id.len()) && id.starts_with(|c: char| c.is_ascii_alphabetic()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Orders everything that gives out this ID until the transaction ends. Take it before locking a device.
async fn lock(connection: &mut PgConnection, id: &str) -> sqlx::Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(id)
        .execute(connection)
        .await?;
    Ok(())
}

/// Locks an ID for a new device and tells whether the ID is kept for another one.
pub async fn is_kept(connection: &mut PgConnection, id: &str) -> sqlx::Result<bool> {
    lock(connection, id).await?;
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM former_device_ids WHERE rustdesk_id = $1) \
         OR EXISTS (SELECT FROM device_id_changes WHERE new_id = $1 AND state = 'waiting' AND expires_at > now())",
    )
    .bind(id)
    .fetch_one(connection)
    .await
}

#[derive(FromRow, Serialize)]
struct Change {
    number: i64,
    old_id: String,
    new_id: String,
    state: String,
    requested_by: String,
    #[serde(with = "time::serde::rfc3339")]
    requested_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    finished_at: Option<OffsetDateTime>,
}

/// The waiting change, the IDs the device gave up and its latest changes, newest first.
pub async fn list(_: Admin, State(pool): State<PgPool>, Path(device): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    sqlx::query("SELECT FROM devices WHERE id = $1")
        .bind(device)
        .fetch_optional(&pool)
        .await?
        .ok_or(ApiError::NotFound)?;
    let changes: Vec<Change> = sqlx::query_as(
        "SELECT number, old_id, new_id, CASE WHEN state = 'waiting' AND expires_at <= now() THEN 'expired' ELSE state END AS state, \
         requested_by, requested_at, expires_at, finished_at FROM device_id_changes WHERE device_id = $1 ORDER BY number DESC LIMIT $2",
    )
    .bind(device)
    .bind(SHOWN_CHANGES)
    .fetch_all(&pool)
    .await?;
    let former: Vec<String> = sqlx::query_scalar("SELECT rustdesk_id FROM former_device_ids WHERE device_id = $1 ORDER BY rustdesk_id")
        .bind(device)
        .fetch_all(&pool)
        .await?;
    let waiting = changes.iter().find(|change| change.state == "waiting");
    Ok(Json(json!({ "waiting": waiting, "former": former, "changes": changes })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    id: String,
}

/// Reserves the new ID and leaves the change for the device to fetch.
pub async fn request(
    admin: Admin,
    State(pool): State<PgPool>,
    Path(device): Path<Uuid>,
    Input(Wanted { id: new_id }): Input<Wanted>,
) -> Result<StatusCode, ApiError> {
    if !is_valid(&new_id) {
        return Err(INVALID_ID);
    }
    let mut transaction = pool.begin().await?;
    lock(&mut transaction, &new_id).await?;
    let (old_id, usable): (String, bool) =
        sqlx::query_as("SELECT rustdesk_id, verified_at IS NOT NULL AND disabled_at IS NULL FROM devices WHERE id = $1 FOR NO KEY UPDATE")
            .bind(device)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(ApiError::NotFound)?;
    if !usable {
        return Err(ApiError::Conflict("Only a verified and enabled device can change its ID"));
    }
    sqlx::query(
        "UPDATE device_id_changes SET state = 'expired', finished_at = expires_at \
         WHERE state = 'waiting' AND expires_at <= now() AND (device_id = $1 OR new_id = $2)",
    )
    .bind(device)
    .bind(&new_id)
    .execute(&mut *transaction)
    .await?;
    let busy: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM device_id_changes WHERE device_id = $1 AND state = 'waiting')")
        .bind(device)
        .fetch_one(&mut *transaction)
        .await?;
    if busy {
        return Err(ApiError::Conflict("Another change of this ID is still waiting"));
    }
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM devices WHERE rustdesk_id = $2) \
         OR EXISTS (SELECT FROM former_device_ids WHERE rustdesk_id = $2 AND device_id <> $1) \
         OR EXISTS (SELECT FROM device_id_changes WHERE new_id = $2 AND state = 'waiting')",
    )
    .bind(device)
    .bind(&new_id)
    .fetch_one(&mut *transaction)
    .await?;
    if taken {
        return Err(NOT_AVAILABLE);
    }
    let requested_by = admin.actor().map(|(_, name)| name);
    sqlx::query(
        "INSERT INTO device_id_changes (device_id, old_id, new_id, requested_by, expires_at) \
         VALUES ($1, $2, $3, $4, now() + make_interval(hours => $5))",
    )
    .bind(device)
    .bind(&old_id)
    .bind(&new_id)
    .bind(requested_by)
    .bind(RESERVED_HOURS)
    .execute(&mut *transaction)
    .await?;
    let event = Event {
        actor: admin.actor(),
        action: "device.request_id",
        scope: "devices",
        target: &old_id,
        changes: json!({ "id": { "from": old_id, "to": new_id } }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::CREATED)
}

/// Lets other devices have an ID that this one gave up, once the device proved its key under its present ID.
/// Before that it may still need the old one to learn about the change.
pub async fn free(admin: Admin, State(pool): State<PgPool>, Path((device, id)): Path<(Uuid, String)>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let (current, moved): (String, bool) = sqlx::query_as(
        "SELECT d.rustdesk_id, \
         coalesce(d.last_proven_at > (SELECT max(finished_at) FROM device_id_changes WHERE device_id = d.id AND state = 'done'), false) \
         FROM former_device_ids f JOIN devices d ON d.id = f.device_id WHERE f.rustdesk_id = $2 AND d.id = $1 FOR UPDATE OF f",
    )
    .bind(device)
    .bind(&id)
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or(ApiError::NotFound)?;
    if !moved {
        return Err(ApiError::Conflict("The device was not seen under its new ID yet"));
    }
    sqlx::query("DELETE FROM former_device_ids WHERE rustdesk_id = $1")
        .bind(&id)
        .execute(&mut *transaction)
        .await?;
    let event = Event {
        actor: admin.actor(),
        action: "device.free_id",
        scope: "devices",
        target: &current,
        changes: json!({ "id": id }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Tells whether a verified device should ask for its ID: a change waits, or it still uses an ID it gave up.
pub async fn waiting(pool: &PgPool, rustdesk_id: &str, uuid: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM devices d WHERE d.uuid = $2 AND d.verified_at IS NOT NULL AND d.disabled_at IS NULL AND (\
         d.rustdesk_id = $1 AND EXISTS (SELECT FROM device_id_changes c WHERE c.device_id = d.id AND c.state = 'waiting' AND c.expires_at > now()) \
         OR EXISTS (SELECT FROM former_device_ids f WHERE f.device_id = d.id AND f.rustdesk_id = $1)))",
    )
    .bind(rustdesk_id)
    .bind(uuid)
    .fetch_one(pool)
    .await
}

/// The change that a proven device should carry out. A device that still uses an ID it gave up did not get
/// the answer to its report, so it is offered the finished change again.
pub async fn offer(connection: &mut PgConnection, device: Uuid, used_id: &str) -> sqlx::Result<Option<Value>> {
    let change: Option<(i64, String)> = sqlx::query_as(
        "SELECT c.number, c.new_id FROM device_id_changes c JOIN devices d ON d.id = c.device_id WHERE d.id = $1 \
         AND (c.state = 'waiting' AND c.expires_at > now() OR c.state = 'done' AND c.new_id = d.rustdesk_id AND d.rustdesk_id <> $2) \
         ORDER BY c.number DESC LIMIT 1",
    )
    .bind(device)
    .bind(used_id)
    .fetch_optional(connection)
    .await?;
    Ok(change.map(|(number, id)| json!({ "number": number, "id": id })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    number: i64,
    /// `hbbs` accepted the new ID. Otherwise the device keeps the old one.
    applied: bool,
}

/// Stores what became of a change. The device repeats the report until it gets an answer.
pub async fn finish(pool: &PgPool, device: Uuid, report: &Report) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let given_up: Option<String> = sqlx::query_scalar("SELECT old_id FROM device_id_changes WHERE number = $1 AND device_id = $2")
        .bind(report.number)
        .bind(device)
        .fetch_optional(&mut *transaction)
        .await?;
    // Nobody gets the old ID between the move and its entry in the former IDs.
    lock(&mut transaction, &given_up.ok_or(OUTDATED)?).await?;
    sqlx::query("SELECT FROM devices WHERE id = $1 FOR NO KEY UPDATE")
        .bind(device)
        .execute(&mut *transaction)
        .await?;
    let (old_id, new_id, state, in_time): (String, String, String, bool) =
        sqlx::query_as("SELECT old_id, new_id, state, expires_at > now() FROM device_id_changes WHERE number = $1 FOR UPDATE")
            .bind(report.number)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(OUTDATED)?;
    let reported = if report.applied { "done" } else { "refused" };
    if state == reported {
        return Ok(StatusCode::NO_CONTENT);
    }
    if state != "waiting" || !in_time {
        return Err(OUTDATED);
    }
    sqlx::query("UPDATE device_id_changes SET state = $2, finished_at = now() WHERE number = $1")
        .bind(report.number)
        .bind(reported)
        .execute(&mut *transaction)
        .await?;
    if report.applied {
        move_id(&mut transaction, device, &old_id, &new_id).await?;
    }
    let event = Event {
        actor: None,
        action: if report.applied { "device.change_id" } else { "device.change_id_refused" },
        scope: "devices",
        target: if report.applied { &new_id } else { &old_id },
        changes: json!({ "id": { "from": old_id, "to": new_id } }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The connection log keeps the ID that was used at that time.
async fn move_id(connection: &mut PgConnection, device: Uuid, old_id: &str, new_id: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE devices SET rustdesk_id = $2 WHERE id = $1")
        .bind(device)
        .bind(new_id)
        .execute(&mut *connection)
        .await?;
    sqlx::query("DELETE FROM former_device_ids WHERE rustdesk_id = $1")
        .bind(new_id)
        .execute(&mut *connection)
        .await?;
    sqlx::query("INSERT INTO former_device_ids (rustdesk_id, device_id) VALUES ($1, $2)")
        .bind(old_id)
        .bind(device)
        .execute(&mut *connection)
        .await?;
    // A book that already names the new ID keeps both entries.
    sqlx::query(
        "UPDATE address_book_peers p SET rustdesk_id = $2 WHERE rustdesk_id = $1 \
         AND NOT EXISTS (SELECT FROM address_book_peers other WHERE other.book_id = p.book_id AND other.rustdesk_id = $2)",
    )
    .bind(old_id)
    .bind(new_id)
    .execute(connection)
    .await?;
    Ok(())
}
