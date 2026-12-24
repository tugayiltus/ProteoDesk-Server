//! Devices reported by stock clients.
//!
//! A stock client proves nothing about its device: anyone who knows an ID and uuid can
//! send them. These records are for display. Only a proof of the enrolled key makes a device
//! verified (ADR-0010). A device is
//! added when an account signs in on it, and later reports or sign-ins never move it.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use sqlx::{AssertSqlSafe, FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::accounts::{self, IS_STAFF, User};
use crate::api_tokens::ApiToken;
use crate::audit::{self, Event};
use crate::client::{Caller, ClientPage};
use crate::device_ids;
use crate::disconnects;
use crate::groups;
use crate::http::{ApiError, Input, Page};
use crate::sessions::Staff;
use crate::strategies;
use crate::updates;

pub const MAX_ID_BYTES: usize = 64;
pub const MAX_UUID_BYTES: usize = 256;
const MAX_INFO_CHARS: usize = 255;
/// Twice the longest idle interval of the stock client.
const STALE_SECONDS: i32 = 10 * 60;
const INVALID_REPORT: ApiError = ApiError::BadRequest("The request body is not valid");

/// An ID or uuid that can be stored and shown as it is.
pub fn usable(value: &str, max_bytes: usize) -> bool {
    !value.is_empty() && value.len() <= max_bytes && value.chars().all(|c| c.is_ascii_graphic())
}

/// Makes reported text safe to store and show.
pub fn clean(value: &str, max_chars: usize) -> String {
    value.chars().filter(|c| !c.is_control()).take(max_chars).collect()
}

/// Adds a device unless its ID is known or kept for another device, and tells whether it did.
pub async fn insert(connection: &mut PgConnection, owner: Uuid, rustdesk_id: &str, uuid: &str, hostname: &str, os: &str) -> sqlx::Result<bool> {
    if device_ids::is_kept(connection, rustdesk_id).await? {
        return Ok(false);
    }
    let added = sqlx::query(
        "INSERT INTO devices (id, rustdesk_id, uuid, owner_id, hostname, os) VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (rustdesk_id) DO NOTHING",
    )
    .bind(Uuid::new_v4())
    .bind(rustdesk_id)
    .bind(uuid)
    .bind(owner)
    .bind(clean(hostname, MAX_INFO_CHARS))
    .bind(clean(os, MAX_INFO_CHARS))
    .execute(connection)
    .await?;
    Ok(added.rows_affected() > 0)
}

/// Adds the device an account signed in on, unless its ID is already known.
pub async fn add(connection: &mut PgConnection, user: &User, rustdesk_id: &str, uuid: &str, hostname: &str, os: &str) -> sqlx::Result<()> {
    if !usable(rustdesk_id, MAX_ID_BYTES) || !usable(uuid, MAX_UUID_BYTES) {
        return Ok(());
    }
    if !insert(connection, user.id, rustdesk_id, uuid, hostname, os).await? {
        return Ok(());
    }
    let event = Event {
        actor: Some((user.id, &user.username)),
        action: "device.add",
        scope: "devices",
        target: rustdesk_id,
        changes: json!({ "verified": false }),
    };
    audit::record(connection, event).await
}

#[derive(Deserialize)]
pub struct Sysinfo {
    id: String,
    uuid: String,
    #[serde(default)]
    hostname: String,
    #[serde(default)]
    os: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    cpu: String,
    #[serde(default)]
    memory: String,
}

/// An unknown ID and a wrong uuid get the same answer, so it does not show which IDs exist.
pub async fn sysinfo(State(pool): State<PgPool>, body: Bytes) -> Result<&'static str, ApiError> {
    let info: Sysinfo = serde_json::from_slice(&body).map_err(|_| INVALID_REPORT)?;
    if !usable(&info.id, MAX_ID_BYTES) || !usable(&info.uuid, MAX_UUID_BYTES) {
        return Ok("ID_NOT_FOUND");
    }
    let version = clean(&info.version, MAX_INFO_CHARS);
    let mut transaction = pool.begin().await?;
    let device: Option<Uuid> = sqlx::query_scalar(
        "UPDATE devices SET hostname = $3, os = $4, os_user = $5, version = $6, cpu = $7, memory = $8, last_seen_at = now() \
         WHERE rustdesk_id = $1 AND uuid = $2 RETURNING id",
    )
    .bind(&info.id)
    .bind(&info.uuid)
    .bind(clean(&info.hostname, MAX_INFO_CHARS))
    .bind(clean(&info.os, MAX_INFO_CHARS))
    .bind(clean(&info.username, MAX_INFO_CHARS))
    .bind(&version)
    .bind(clean(&info.cpu, MAX_INFO_CHARS))
    .bind(clean(&info.memory, MAX_INFO_CHARS))
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(device) = device else { return Ok("ID_NOT_FOUND") };
    updates::installed_now(&mut transaction, device, &version).await?;
    transaction.commit().await?;
    Ok("SYSINFO_UPDATED")
}

#[derive(Deserialize)]
pub struct Heartbeat {
    id: String,
    uuid: String,
}

/// Always the same reply. Commands need a verified device, which a stock client is not.
pub async fn heartbeat(State(pool): State<PgPool>, body: Bytes) -> Result<Json<Value>, ApiError> {
    let beat: Heartbeat = serde_json::from_slice(&body).map_err(|_| INVALID_REPORT)?;
    if usable(&beat.id, MAX_ID_BYTES) && usable(&beat.uuid, MAX_UUID_BYTES) {
        sqlx::query("UPDATE devices SET last_seen_at = now() WHERE rustdesk_id = $1 AND uuid = $2")
            .bind(&beat.id)
            .bind(&beat.uuid)
            .execute(&pool)
            .await?;
        // Without proof this only says that something waits, never what (ADR-0012).
        if disconnects::waiting(&pool, &beat.id, &beat.uuid).await?
            || strategies::waiting(&pool, &beat.id, &beat.uuid).await?
            || device_ids::waiting(&pool, &beat.id, &beat.uuid).await?
        {
            return Ok(Json(json!({ "proteodesk_pending": true })));
        }
    }
    Ok(Json(json!({})))
}

#[derive(FromRow)]
pub struct Row {
    id: Uuid,
    rustdesk_id: String,
    pub uuid: String,
    enrolled_at: Option<OffsetDateTime>,
    verified_at: Option<OffsetDateTime>,
    hostname: String,
    os: String,
    os_user: String,
    version: String,
    last_seen_at: OffsetDateTime,
    owner: String,
    stale: bool,
    device_group: Option<String>,
    device_group_id: Option<Uuid>,
    owner_visible: bool,
    disabled_at: Option<OffsetDateTime>,
}

/// Devices an administrator may assign, with the group administrator or NULL in `$1`: their
/// own and those of ordinary members of their groups. Global administrators reach all.
fn assignable() -> String {
    format!(
        "($1 IS NULL OR ((d.owner_id = $1 OR NOT {IS_STAFF}) AND EXISTS (SELECT FROM user_group_members m \
         JOIN admin_rights r ON r.user_group_id = m.user_group_id WHERE m.user_id = d.owner_id AND r.user_id = $1 AND r.name = 'assign_devices')))"
    )
}

/// Limits rows that name a device in `column` to the devices of the group administrator or NULL in `$1`.
/// Rows of deleted devices are left to global administrators.
pub fn in_scope(column: &str) -> String {
    format!(
        "($1::uuid IS NULL OR {column} IN (SELECT d.id FROM devices d JOIN users u ON u.id = d.owner_id WHERE {}))",
        assignable()
    )
}

/// What the client of account `$1` lists.
const VISIBLE: &str = "d.id IN (SELECT device_id FROM visible_devices WHERE viewer_id = $1)";

/// Reads one page of the devices that `scope` allows for account `$1`.
async fn page(pool: &PgPool, scope: &str, account: Option<Uuid>, request: &Page) -> sqlx::Result<(i64, Vec<Row>)> {
    let total = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT count(*) FROM devices d JOIN users u ON u.id = d.owner_id WHERE {scope}"
    )))
    .bind(account)
    .fetch_one(pool)
    .await?;
    let rows = sqlx::query_as(AssertSqlSafe(format!("{ROW} WHERE {scope} ORDER BY d.rustdesk_id LIMIT $3 OFFSET $4")))
        .bind(account)
        .bind(f64::from(STALE_SECONDS))
        .bind(request.limit)
        .bind(request.offset)
        .fetch_all(pool)
        .await?;
    Ok((total, rows))
}

const ROW: &str = "SELECT d.*, u.username AS owner, g.name AS device_group, d.last_seen_at < now() - make_interval(secs => $2) AS stale, \
     $1 IS NULL OR u.id IN (SELECT user_id FROM visible_users WHERE viewer_id = $1) AS owner_visible \
     FROM devices d JOIN users u ON u.id = d.owner_id LEFT JOIN device_groups g ON g.id = d.device_group_id";

fn view(row: &Row) -> Value {
    json!({
        "id": row.id,
        "rustdesk_id": row.rustdesk_id,
        "owner": row.owner,
        "device_group": row.device_group_id.zip(row.device_group.as_ref()).map(|(id, name)| json!({ "id": id, "name": name })),
        "hostname": row.hostname,
        "os": row.os,
        "os_user": row.os_user,
        "version": row.version,
        "last_seen_at": row.last_seen_at.format(&Rfc3339).ok(),
        "stale": row.stale,
        "enrolled": row.enrolled_at.is_some(),
        "verified": row.verified_at.is_some(),
        "disabled": row.disabled_at.is_some(),
    })
}

pub async fn list(staff: Staff, State(pool): State<PgPool>, request: Page) -> Result<Json<Value>, ApiError> {
    let (total, rows) = page(&pool, &assignable(), staff.limit(), &request).await?;
    Ok(Json(json!({ "total": total, "items": rows.iter().map(view).collect::<Vec<_>>() })))
}

/// Separates a field that is missing from one that is null.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<Uuid>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceChange {
    /// Null takes the device out of its group. Then only the owner sees it.
    #[serde(default, deserialize_with = "present")]
    device_group_id: Option<Option<Uuid>>,
    owner_id: Option<Uuid>,
    /// Nobody may connect to a disabled device, not even its owner.
    disabled: Option<bool>,
}

/// The device of an ID, whoever owns it, locked until the transaction ends.
pub async fn lock_by_rustdesk_id(connection: &mut PgConnection, rustdesk_id: &str) -> Result<Option<Row>, ApiError> {
    if !usable(rustdesk_id, MAX_ID_BYTES) {
        return Err(ApiError::BadRequest("The ID is not valid"));
    }
    let device = sqlx::query_as(AssertSqlSafe(format!("{ROW} WHERE d.rustdesk_id = $3 FOR UPDATE OF d")))
        .bind(None::<Uuid>)
        .bind(f64::from(STALE_SECONDS))
        .bind(rustdesk_id)
        .fetch_optional(connection)
        .await?;
    Ok(device)
}

/// Gives a locked device another group or owner and records it. Tells whether anything changed.
pub async fn reassign(
    connection: &mut PgConnection,
    before: &Row,
    group: Option<Option<(Uuid, String)>>,
    owner: Option<&User>,
    actor: Option<(Uuid, &str)>,
    token: Option<&ApiToken>,
) -> sqlx::Result<bool> {
    let mut changes = Map::new();
    let new_group_id = group.as_ref().map_or(before.device_group_id, |group| group.as_ref().map(|(id, _)| *id));
    if new_group_id != before.device_group_id {
        let name = group.flatten().map(|(_, name)| name);
        changes.insert("device_group".into(), json!({ "from": before.device_group, "to": name }));
    }
    if let Some(owner) = owner
        && owner.username != before.owner
    {
        changes.insert("owner".into(), json!({ "from": before.owner, "to": owner.username }));
    }
    if changes.is_empty() {
        return Ok(false);
    }
    if let Some(token) = token {
        changes.insert("token".into(), json!(token.name));
        changes.insert("token_id".into(), json!(token.id));
    }
    sqlx::query("UPDATE devices SET device_group_id = $2, owner_id = coalesce($3, owner_id) WHERE id = $1")
        .bind(before.id)
        .bind(new_group_id)
        .bind(owner.map(|owner| owner.id))
        .execute(&mut *connection)
        .await?;
    let event = Event {
        actor,
        action: "device.update",
        scope: "devices",
        target: &before.rustdesk_id,
        changes: changes.into(),
    };
    audit::record(connection, event).await?;
    Ok(true)
}

/// Closes or opens a locked device and records it. Tells whether anything changed.
async fn set_disabled(connection: &mut PgConnection, before: &Row, disabled: Option<bool>, actor: Option<(Uuid, &str)>) -> sqlx::Result<bool> {
    let was = before.disabled_at.is_some();
    let Some(disabled) = disabled.filter(|disabled| *disabled != was) else {
        return Ok(false);
    };
    sqlx::query("UPDATE devices SET disabled_at = CASE WHEN $2 THEN now() END WHERE id = $1")
        .bind(before.id)
        .bind(disabled)
        .execute(&mut *connection)
        .await?;
    let event = Event {
        actor,
        action: "device.update",
        scope: "devices",
        target: &before.rustdesk_id,
        changes: json!({ "disabled": { "from": was, "to": disabled } }),
    };
    audit::record(connection, event).await?;
    Ok(true)
}

pub async fn update(staff: Staff, State(pool): State<PgPool>, Path(id): Path<Uuid>, Input(input): Input<DeviceChange>) -> Result<Json<Value>, ApiError> {
    if input.owner_id.is_some() && staff.limit().is_some() {
        return Err(ApiError::Forbidden("Only a global administrator can change the owner"));
    }
    if input.disabled.is_some() && staff.limit().is_some() {
        return Err(ApiError::Forbidden("Only a global administrator can disable a device"));
    }
    let mut transaction = pool.begin().await?;
    let new_owner = match input.owner_id {
        Some(owner) => Some(accounts::lock_user(&mut transaction, owner).await?),
        None => None,
    };
    // The group before the device, in the order that deleting a group takes these locks.
    let new_group = match input.device_group_id {
        Some(Some(group)) => Some(Some((group, groups::assignable(&mut transaction, &staff, group).await?))),
        Some(None) => Some(None),
        None => None,
    };
    let one = format!("{ROW} WHERE {} AND d.id = $3 FOR UPDATE OF d", assignable());
    let before: Row = sqlx::query_as(AssertSqlSafe(one.as_str()))
        .bind(staff.limit())
        .bind(f64::from(STALE_SECONDS))
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ApiError::NotFound)?;
    // The present group may carry a strategy or grants that this administrator does not manage.
    if let (Some(_), Some(group)) = (&new_group, before.device_group_id)
        && !groups::is_assignable(&mut transaction, &staff, group).await?
    {
        return Err(ApiError::Forbidden("You cannot move a device out of this device group"));
    }
    let reassigned = reassign(&mut transaction, &before, new_group, new_owner.as_ref(), staff.actor(), None).await?;
    let switched = set_disabled(&mut transaction, &before, input.disabled, staff.actor()).await?;
    if !reassigned && !switched {
        return Ok(Json(view(&before)));
    }
    let after: Row = sqlx::query_as(AssertSqlSafe(one.as_str()))
        .bind(staff.limit())
        .bind(f64::from(STALE_SECONDS))
        .bind(id)
        .fetch_one(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(Json(view(&after)))
}

fn note(row: &Row) -> &'static str {
    match (row.verified_at.is_some(), row.stale) {
        (false, true) => "Unverified device, no recent contact",
        (false, false) => "Unverified device",
        (true, true) => "No recent contact",
        (true, false) => "",
    }
}

/// Own devices and those of device groups granted to the caller's user groups. The owner
/// is named only to callers who may see that account.
pub async fn peers(caller: Caller, State(pool): State<PgPool>, ClientPage(request): ClientPage) -> Result<Json<Value>, ApiError> {
    let (total, rows) = page(&pool, VISIBLE, Some(caller.user.id), &request).await?;
    let data: Vec<Value> = rows
        .iter()
        .map(|row| {
            let owner = if row.owner_visible { row.owner.as_str() } else { "" };
            json!({
                "id": row.rustdesk_id,
                "info": { "username": row.os_user, "os": row.os, "device_name": row.hostname },
                "status": 1,
                "user": owner,
                "user_name": owner,
                "device_group_name": row.device_group.as_deref().unwrap_or_default(),
                "note": note(row),
            })
        })
        .collect();
    Ok(Json(json!({ "total": total, "data": data })))
}
