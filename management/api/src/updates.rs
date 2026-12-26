//! Update policies and installed versions (ADR-0013). No device is offered an update yet.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json as Stored;
use sqlx::{AssertSqlSafe, FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, Event};
use crate::devices;
use crate::http::{ApiError, Input, Page};
use crate::logs::Log;
use crate::sessions::{Admin, Staff};

/// Keeps a forged device from filling the history.
const KEPT_VERSIONS: i64 = 50;
const VERSION_PARTS: std::ops::RangeInclusive<usize> = 2..=4;
const MAX_PART_DIGITS: usize = 6;
const DAYS_PER_WEEK: u8 = 7;
pub const WRONG_VERSION: ApiError = ApiError::BadRequest("The version must have two to four numbers, for example 1.5.5");

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Stable,
    Beta,
    Preview,
}

impl Channel {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
            Self::Preview => "preview",
        }
    }
}

/// How devices get updates.
#[derive(Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum Rule {
    Automatic,
    /// Each version waits until an administrator approves it.
    Approval,
    /// Only an administrator starts an update.
    Manual,
    SecurityOnly,
    /// Installs only in this window. The days count from Monday as 1 and the times are in UTC. A window that
    /// ends before it starts ends on the next day.
    Scheduled {
        days: Vec<u8>,
        from: String,
        to: String,
    },
    /// Starts with a group and goes on with a part of the other devices.
    Staged {
        pilot_group_id: Uuid,
        percent: u8,
        /// The rollout stops when more than this percentage of the installations fails.
        max_failures: u8,
    },
    Pinned {
        version: String,
    },
    Disabled,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    channel: Channel,
    rule: Rule,
}

/// The same form as `version_key` in the database.
pub fn is_version(text: &str) -> bool {
    let parts = || text.split(['.', '-']);
    VERSION_PARTS.contains(&parts().count())
        && parts().all(|part| (1..=MAX_PART_DIGITS).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// A time like `22:30`.
fn is_time(text: &str) -> bool {
    let number = |part: &str, end: u8| part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_digit()) && part.parse::<u8>().is_ok_and(|number| number < end);
    text.split_once(':').is_some_and(|(hour, minute)| number(hour, 24) && number(minute, 60))
}

impl Policy {
    async fn check(&self, connection: &mut PgConnection) -> Result<(), ApiError> {
        match &self.rule {
            Rule::Pinned { version } if !is_version(version) => Err(WRONG_VERSION),
            Rule::Scheduled { days, from, to } => {
                let distinct = days.iter().enumerate().all(|(index, day)| !days[..index].contains(day));
                if days.is_empty() || !distinct || !days.iter().all(|day| (1..=DAYS_PER_WEEK).contains(day)) {
                    return Err(ApiError::BadRequest("The window needs different days from 1 to 7"));
                }
                if !is_time(from) || !is_time(to) || from == to {
                    return Err(ApiError::BadRequest("The window needs two different times like 22:30"));
                }
                Ok(())
            }
            Rule::Staged {
                pilot_group_id,
                percent,
                max_failures,
            } => {
                if !(1..=100).contains(percent) || *max_failures > 100 {
                    return Err(ApiError::BadRequest("The percentages are not valid"));
                }
                let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM device_groups WHERE id = $1)")
                    .bind(pilot_group_id)
                    .fetch_one(connection)
                    .await?;
                if exists {
                    Ok(())
                } else {
                    Err(ApiError::BadRequest("The pilot group does not exist"))
                }
            }
            _ => Ok(()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyChange {
    /// Null takes the policy away, so that the next level counts.
    #[serde(deserialize_with = "Option::deserialize")]
    policy: Option<Policy>,
}

/// What a policy belongs to: the table, the column with its name and the scope in the audit log.
struct Level {
    table: &'static str,
    name: &'static str,
}

const DEVICE: Level = Level {
    table: "devices",
    name: "rustdesk_id",
};
const DEVICE_GROUP: Level = Level {
    table: "device_groups",
    name: "name",
};

async fn record(
    connection: &mut PgConnection,
    admin: &Admin,
    scope: &'static str,
    target: &str,
    before: Option<Value>,
    after: Option<Value>,
) -> sqlx::Result<()> {
    let event = Event {
        actor: admin.actor(),
        action: "update_policy.set",
        scope,
        target,
        changes: json!({ "policy": { "from": before, "to": after } }),
    };
    audit::record(connection, event).await
}

pub async fn global(_: Admin, State(pool): State<PgPool>) -> Result<Json<Value>, ApiError> {
    let policy: Value = sqlx::query_scalar("SELECT policy FROM update_settings").fetch_one(&pool).await?;
    Ok(Json(json!({ "policy": policy })))
}

pub async fn set_global(admin: Admin, State(pool): State<PgPool>, Input(input): Input<PolicyChange>) -> Result<StatusCode, ApiError> {
    let policy = input.policy.ok_or(ApiError::BadRequest("The global policy cannot be taken away"))?;
    let mut transaction = pool.begin().await?;
    policy.check(&mut transaction).await?;
    let before: Value = sqlx::query_scalar("SELECT policy FROM update_settings FOR UPDATE")
        .fetch_one(&mut *transaction)
        .await?;
    let after = serde_json::to_value(policy).map_err(anyhow::Error::from)?;
    if before == after {
        return Ok(StatusCode::NO_CONTENT);
    }
    sqlx::query("UPDATE update_settings SET policy = $1")
        .bind(&after)
        .execute(&mut *transaction)
        .await?;
    record(&mut transaction, &admin, "updates", "global", Some(before), Some(after)).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn set(admin: Admin, pool: PgPool, id: Uuid, input: PolicyChange, Level { table, name }: Level) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    if let Some(policy) = &input.policy {
        policy.check(&mut transaction).await?;
    }
    let (target, before): (String, Option<Value>) = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {name}, update_policy FROM {table} WHERE id = $1 FOR NO KEY UPDATE"
    )))
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or(ApiError::NotFound)?;
    let after = input.policy.map(serde_json::to_value).transpose().map_err(anyhow::Error::from)?;
    if before == after {
        return Ok(StatusCode::NO_CONTENT);
    }
    sqlx::query(AssertSqlSafe(format!("UPDATE {table} SET update_policy = $2 WHERE id = $1")))
        .bind(id)
        .bind(&after)
        .execute(&mut *transaction)
        .await?;
    record(&mut transaction, &admin, table, &target, before, after).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn set_for_device(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>, Input(input): Input<PolicyChange>) -> Result<StatusCode, ApiError> {
    set(admin, pool, id, input, DEVICE).await
}

pub async fn set_for_group(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>, Input(input): Input<PolicyChange>) -> Result<StatusCode, ApiError> {
    set(admin, pool, id, input, DEVICE_GROUP).await
}

/// The policy that the group itself has.
pub async fn of_group(_: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let policy: Option<Option<Value>> = sqlx::query_scalar("SELECT update_policy FROM device_groups WHERE id = $1")
        .bind(id)
        .fetch_optional(&pool)
        .await?;
    Ok(Json(json!({ "policy": policy.ok_or(ApiError::NotFound)? })))
}

/// Each device with the policy that counts, where it comes from, the version it should have and its state.
const DEVICES: &str = "devices d JOIN users u ON u.id = d.owner_id LEFT JOIN device_groups g ON g.id = d.device_group_id CROSS JOIN update_settings s \
     CROSS JOIN LATERAL (SELECT COALESCE(d.update_policy, g.update_policy, s.policy) AS policy, CASE WHEN d.update_policy IS NOT NULL THEN 'device' \
         WHEN g.update_policy IS NOT NULL THEN 'device_group' ELSE 'global' END AS source) p \
     CROSS JOIN LATERAL (SELECT COALESCE(p.policy #>> '{rule,version}', s.expected_version) AS wanted) w \
     CROSS JOIN LATERAL (SELECT CASE WHEN version_key(d.version) < version_key(w.wanted) THEN 'outdated' \
         WHEN version_key(d.version) >= version_key(w.wanted) THEN 'current' ELSE 'unknown' END AS state) t";

async fn effective(pool: &PgPool, device: Uuid) -> Result<(Option<Value>, Stored<Policy>, String), ApiError> {
    let effective = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT d.update_policy, p.policy, p.source FROM {DEVICES} WHERE d.id = $1"
    )))
    .bind(device)
    .fetch_optional(pool)
    .await?;
    effective.ok_or(ApiError::NotFound)
}

pub async fn of_device(_: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let (own, policy, source) = effective(&pool, id).await?;
    Ok(Json(json!({ "policy": own, "effective": policy, "source": source })))
}

/// The answer for a proven device.
pub async fn answer(pool: &PgPool, device: Uuid) -> Result<Json<Value>, ApiError> {
    let (_, Stored(policy), _) = effective(pool, device).await?;
    let updates = if matches!(policy.rule, Rule::Disabled) { "disabled" } else { "none" };
    let rule = serde_json::to_value(policy.rule).map_err(anyhow::Error::from)?;
    Ok(Json(json!({ "updates": updates, "mode": rule["mode"] })))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expected {
    #[serde(deserialize_with = "Option::deserialize")]
    version: Option<String>,
}

pub async fn expected(_: Admin, State(pool): State<PgPool>) -> Result<Json<Expected>, ApiError> {
    let version = sqlx::query_scalar("SELECT expected_version FROM update_settings").fetch_one(&pool).await?;
    Ok(Json(Expected { version }))
}

/// Names the version that devices without a pinned one should have. A release source will know it later.
pub async fn expect(admin: Admin, State(pool): State<PgPool>, Input(input): Input<Expected>) -> Result<StatusCode, ApiError> {
    if input.version.as_deref().is_some_and(|version| !is_version(version)) {
        return Err(WRONG_VERSION);
    }
    let mut transaction = pool.begin().await?;
    let before: Option<String> = sqlx::query_scalar("SELECT expected_version FROM update_settings FOR UPDATE")
        .fetch_one(&mut *transaction)
        .await?;
    if before == input.version {
        return Ok(StatusCode::NO_CONTENT);
    }
    sqlx::query("UPDATE update_settings SET expected_version = $1")
        .bind(&input.version)
        .execute(&mut *transaction)
        .await?;
    let event = Event {
        actor: admin.actor(),
        action: "update.expected",
        scope: "updates",
        target: "global",
        changes: json!({ "version": { "from": before, "to": input.version } }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

const STATES: [&str; 3] = ["current", "outdated", "unknown"];

/// Which devices are wanted. The parts that are given all have to fit.
#[derive(Deserialize)]
pub struct Wanted {
    device: Option<String>,
    device_group_id: Option<Uuid>,
    /// A part of the name of the operating system.
    os: Option<String>,
    version: Option<String>,
    state: Option<String>,
}

#[derive(FromRow, Serialize)]
struct Installed {
    id: Uuid,
    rustdesk_id: String,
    hostname: String,
    os: String,
    device_group: Option<String>,
    version: String,
    wanted: Option<String>,
    state: String,
    mode: String,
    source: String,
    #[serde(with = "time::serde::rfc3339")]
    last_seen_at: OffsetDateTime,
}

/// The devices of the administrator with their versions.
pub async fn installed(staff: Staff, State(pool): State<PgPool>, page: Page, Query(wanted): Query<Wanted>) -> Result<Json<Value>, ApiError> {
    if wanted.state.as_deref().is_some_and(|state| !STATES.contains(&state)) {
        return Err(ApiError::BadRequest("The state must be current, outdated or unknown"));
    }
    let statement = format!(
        "SELECT d.id, d.rustdesk_id, d.hostname, d.os, g.name AS device_group, d.version, w.wanted, t.state, p.policy #>> '{{rule,mode}}' AS mode, \
         p.source, d.last_seen_at FROM {DEVICES} WHERE {} AND ($2::text IS NULL OR d.rustdesk_id = $2) AND ($3::uuid IS NULL OR d.device_group_id = $3) \
         AND ($4::text IS NULL OR strpos(lower(d.os), lower($4)) > 0) AND ($5::text IS NULL OR d.version = $5) AND ($6::text IS NULL OR t.state = $6)",
        devices::in_scope("d.id")
    );
    let total: i64 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM ({statement}) installed")))
        .bind(staff.limit())
        .bind(&wanted.device)
        .bind(wanted.device_group_id)
        .bind(&wanted.os)
        .bind(&wanted.version)
        .bind(&wanted.state)
        .fetch_one(&pool)
        .await?;
    let items: Vec<Installed> = sqlx::query_as(AssertSqlSafe(format!("{statement} ORDER BY d.rustdesk_id LIMIT $7 OFFSET $8")))
        .bind(staff.limit())
        .bind(&wanted.device)
        .bind(wanted.device_group_id)
        .bind(&wanted.os)
        .bind(&wanted.version)
        .bind(&wanted.state)
        .bind(page.limit)
        .bind(page.offset)
        .fetch_all(&pool)
        .await?;
    Ok(Json(json!({ "total": total, "items": items })))
}

#[derive(FromRow, Serialize)]
struct Share {
    version: String,
    devices: i64,
    outdated: i64,
}

/// How many devices of the administrator have each version, the newest first.
pub async fn versions(staff: Staff, State(pool): State<PgPool>, page: Page) -> Result<Json<Value>, ApiError> {
    let statement = format!(
        "SELECT d.version, count(*) AS devices, count(*) FILTER (WHERE t.state = 'outdated') AS outdated FROM {DEVICES} WHERE {} GROUP BY d.version",
        devices::in_scope("d.id")
    );
    let total: i64 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM ({statement}) versions")))
        .bind(staff.limit())
        .fetch_one(&pool)
        .await?;
    let items: Vec<Share> = sqlx::query_as(AssertSqlSafe(format!(
        "{statement} ORDER BY version_key(d.version) DESC NULLS LAST, d.version LIMIT $2 OFFSET $3"
    )))
    .bind(staff.limit())
    .bind(page.limit)
    .bind(page.offset)
    .fetch_all(&pool)
    .await?;
    Ok(Json(json!({ "total": total, "items": items })))
}

/// One change of the version that a device reported.
#[derive(FromRow, Serialize)]
pub struct VersionRow {
    id: i64,
    #[serde(with = "time::serde::rfc3339")]
    at: OffsetDateTime,
    device: String,
    version: String,
    previous: Option<String>,
}

impl Log for VersionRow {
    const NAME: &'static str = "versions";
    const COLUMNS: &'static [&'static str] = &["at", "device", "version", "previous"];

    fn statement() -> String {
        format!(
            "SELECT v.id, v.at, named.rustdesk_id AS device, v.version, v.previous FROM device_versions v JOIN devices named ON named.id = v.device_id \
             WHERE {} AND ($2::text IS NULL OR named.rustdesk_id = $2) ORDER BY v.id DESC",
            devices::in_scope("v.device_id")
        )
    }
}

/// Keeps a version that differs from the last one. The caller holds the row of the device.
pub async fn installed_now(connection: &mut PgConnection, device: Uuid, version: &str) -> sqlx::Result<()> {
    let last: Option<String> = sqlx::query_scalar("SELECT version FROM device_versions WHERE device_id = $1 ORDER BY id DESC LIMIT 1")
        .bind(device)
        .fetch_optional(&mut *connection)
        .await?;
    if version.is_empty() || last.as_deref() == Some(version) {
        return Ok(());
    }
    sqlx::query("INSERT INTO device_versions (device_id, version, previous) VALUES ($1, $2, $3)")
        .bind(device)
        .bind(version)
        .bind(last)
        .execute(&mut *connection)
        .await?;
    sqlx::query(
        "DELETE FROM device_versions WHERE device_id = $1 \
         AND id <= (SELECT id FROM device_versions WHERE device_id = $1 ORDER BY id DESC OFFSET $2 LIMIT 1)",
    )
    .bind(device)
    .bind(KEPT_VERSIONS)
    .execute(connection)
    .await?;
    Ok(())
}
