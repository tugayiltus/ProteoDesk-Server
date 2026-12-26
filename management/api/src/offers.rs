//! Which update a device is offered, its files and its result (ADR-0024). The device verifies everything itself.

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use crate::audit::{self, Event};
use crate::device_proof::DeviceRequest;
use crate::devices;
use crate::http::{ApiError, Input, Page};
use crate::releases::{Folder, Part};
use crate::sessions::{Admin, Staff};
use crate::updates::{self, Channel, Policy, Rule};

const INVALID_REQUEST: ApiError = ApiError::BadRequest("The request body is not valid");
const UNKNOWN_RELEASE: ApiError = ApiError::Unknown("This release does not exist");
/// One or two devices alone cannot stop the rollout for all others.
const MIN_FAILURES: i64 = 3;
const MAX_REASON: usize = 200;
/// Enough for a bad connection. A device that takes the package more often without a result never ends.
const MAX_DOWNLOADS: i32 = 10;
const MINUTES_PER_HOUR: u16 = 60;

/// What the device says about itself. The proof covers it.
#[derive(Deserialize)]
struct Machine {
    version: String,
    platform: String,
    architecture: String,
    /// The type of package that it was installed with.
    kind: String,
}

/// The channels whose releases a device of this channel gets.
fn channels(channel: &Channel) -> &'static [&'static str] {
    match channel {
        Channel::Stable => &["stable"],
        Channel::Beta => &["stable", "beta"],
        Channel::Preview => &["stable", "beta", "preview"],
    }
}

/// Minutes after midnight of a time like `22:30`. The policy was checked when it was stored.
fn minutes(time: &str) -> Option<u16> {
    let (hour, minute) = time.split_once(':')?;
    Some(hour.parse::<u16>().ok()? * MINUTES_PER_HOUR + minute.parse::<u16>().ok()?)
}

/// Whether the window is open. The part after midnight belongs to the day on which the window started.
pub fn is_open(days: &[u8], from: &str, to: &str, now: OffsetDateTime) -> bool {
    let (Some(from), Some(to)) = (minutes(from), minutes(to)) else {
        return false;
    };
    let time = u16::from(now.hour()) * MINUTES_PER_HOUR + u16::from(now.minute());
    let today = days.contains(&now.weekday().number_from_monday());
    let yesterday = days.contains(&now.weekday().previous().number_from_monday());
    if from < to {
        today && (from..to).contains(&time)
    } else {
        (today && time >= from) || (yesterday && time < to)
    }
}

/// The condition of a rule in SQL, with its values for `$6` to `$8`.
#[derive(Default)]
struct Filter<'a> {
    condition: &'static str,
    version: Option<&'a str>,
    group: Option<Uuid>,
    percent: Option<i32>,
}

/// None when nothing may be offered now.
fn filter(rule: &Rule) -> Option<Filter<'_>> {
    let simple = |condition| Filter {
        condition,
        ..Filter::default()
    };
    Some(match rule {
        Rule::Automatic => simple("true"),
        Rule::Approval => simple("r.approved_at IS NOT NULL"),
        Rule::Manual => simple("r.version = d.started_update"),
        Rule::SecurityOnly => simple("(r.manifest->>'security')::boolean"),
        Rule::Scheduled { days, from, to } if is_open(days, from, to, OffsetDateTime::now_utc()) => simple("true"),
        // The hash gives each device a fixed place from 0 to 99 for each version.
        Rule::Staged { pilot_group_id, percent, .. } => Filter {
            condition: "(d.device_group_id IS NOT DISTINCT FROM $7 OR ('x' || left(md5(d.id::text || r.version), 7))::bit(28)::integer % 100 < $8)",
            group: Some(*pilot_group_id),
            percent: Some(i32::from(*percent)),
            ..Filter::default()
        },
        Rule::Pinned { version } => Filter {
            condition: "r.version = $6",
            version: Some(version),
            ..Filter::default()
        },
        Rule::Scheduled { .. } | Rule::Disabled => return None,
    })
}

/// The newest release for this device and its package.
async fn find(pool: &PgPool, device: Uuid, policy: &Policy, machine: &Machine) -> sqlx::Result<Option<(String, String)>> {
    let Some(filter) = filter(&policy.rule) else {
        return Ok(None);
    };
    // Most rules use only some of the values, and the casts give the others a type.
    sqlx::query_as(AssertSqlSafe(format!(
        "SELECT r.version, p.file FROM devices d CROSS JOIN update_releases r CROSS JOIN LATERAL (\
             SELECT package->>'file' AS file FROM jsonb_array_elements(r.manifest->'packages') package \
             WHERE package->>'platform' = $3 AND package->>'architecture' = $4 AND package->>'kind' = $5 LIMIT 1) p \
         WHERE d.id = $1 AND version_key(r.version) > version_key($2) AND version_key($2) >= version_key(r.manifest->>'updates_from') \
         AND r.channel = ANY($9) AND r.paused_at IS NULL AND NOT r.withdrawn \
         AND NOT EXISTS (SELECT FROM update_results o WHERE o.device_id = d.id AND o.version = r.version AND o.failed) \
         AND (true OR ($6::text, $7::uuid, $8::integer) IS NULL) \
         AND {} ORDER BY version_key(r.version) DESC LIMIT 1",
        filter.condition
    )))
    .bind(device)
    .bind(&machine.version)
    .bind(&machine.platform)
    .bind(&machine.architecture)
    .bind(&machine.kind)
    .bind(filter.version)
    .bind(filter.group)
    .bind(filter.percent)
    .bind(channels(&policy.channel))
    .fetch_optional(pool)
    .await
}

/// Turns a reported installation into a failure when the device still has an older version. Otherwise it would get the
/// same release again and again.
async fn correct(pool: &PgPool, device: Uuid, policy: &Policy, version: &str) -> Result<(), ApiError> {
    let wrong: Vec<String> = sqlx::query_scalar(
        "SELECT version FROM update_results JOIN update_offers USING (device_id, version) \
         WHERE device_id = $1 AND NOT failed AND version_key(version) > version_key($2)",
    )
    .bind(device)
    .bind(version)
    .fetch_all(pool)
    .await?;
    for release in wrong {
        keep(pool, device, policy, &release, true, &format!("The device still has version {version}")).await?;
    }
    Ok(())
}

/// Answers an authorized device from its update policy.
pub async fn check(State(pool): State<PgPool>, request: DeviceRequest) -> Result<Json<Value>, ApiError> {
    let device = request.prove(&pool, "update-check").await?;
    let policy = updates::policy_of(&pool, device).await?;
    let mode = serde_json::to_value(&policy.rule).map_err(anyhow::Error::from)?["mode"].take();
    if matches!(policy.rule, Rule::Disabled) {
        return Ok(Json(json!({ "updates": "disabled", "mode": mode })));
    }
    // Clients before this feature say nothing about themselves.
    let found = match serde_json::from_slice::<Machine>(&request.body) {
        Ok(machine) => {
            correct(&pool, device, &policy, &machine.version).await?;
            find(&pool, device, &policy, &machine).await?
        }
        Err(_) => None,
    };
    if let Some((version, _)) = &found {
        sqlx::query(
            "INSERT INTO update_offers (device_id, version, staged) VALUES ($1, $2, $3) \
             ON CONFLICT (device_id, version) DO UPDATE SET staged = $3 WHERE update_offers.staged <> $3",
        )
        .bind(device)
        .bind(version)
        .bind(matches!(policy.rule, Rule::Staged { .. }))
        .execute(&pool)
        .await?;
    }
    Ok(Json(match found {
        Some((version, file)) => json!({ "updates": "available", "mode": mode, "version": version, "file": file }),
        None => json!({ "updates": "none", "mode": mode }),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wish {
    version: String,
    part: Part,
    name: String,
}

/// Sends a file of a release, or of the newest signed metadata, to a proven device.
pub async fn file(folder: Folder, State(pool): State<PgPool>, request: DeviceRequest) -> Result<Response, ApiError> {
    let device = request.prove(&pool, "update-file").await?;
    let Wish { version, part, name } = serde_json::from_slice(&request.body).map_err(|_| INVALID_REQUEST)?;
    let Some(Extension(source)) = folder else {
        return Err(ApiError::NotFound);
    };
    // Every proven device may read the signed list. A package needs an offer that still counts and did not fail.
    let allowed = matches!(part, Part::Metadata)
        || sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM update_offers o JOIN update_releases r USING (version) \
             WHERE o.device_id = $1 AND r.version = $2 AND r.paused_at IS NULL AND NOT r.withdrawn \
             AND NOT EXISTS (SELECT FROM update_results f WHERE f.device_id = o.device_id AND f.version = o.version AND f.failed))",
        )
        .bind(device)
        .bind(&version)
        .fetch_one(&pool)
        .await?;
    if !allowed {
        return Err(ApiError::NotFound);
    }
    let file = source.file(&version, part, &name).await?.ok_or(ApiError::NotFound)?;
    if matches!(part, Part::Targets) && count_download(&pool, device, &version, &name).await? > MAX_DOWNLOADS {
        let policy = updates::policy_of(&pool, device).await?;
        let reason = format!("No result after {MAX_DOWNLOADS} downloads");
        keep(&pool, device, &policy, &version, true, &reason).await?;
        return Err(ApiError::NotFound);
    }
    Ok(([(CONTENT_TYPE, "application/octet-stream")], Body::from_stream(ReaderStream::new(file))).into_response())
}

/// How often the device took a package of this release since the last decision of an administrator. The manifest is no package, because a
/// device that waits for the end of a session reads it again and again.
async fn count_download(pool: &PgPool, device: Uuid, version: &str, name: &str) -> sqlx::Result<i32> {
    // The name can have the hash and a dot in front.
    let downloads: Option<i32> = sqlx::query_scalar(
        "UPDATE update_offers o SET downloads = downloads + 1 FROM update_releases r \
         WHERE r.version = o.version AND o.device_id = $1 AND o.version = $2 AND EXISTS (\
             SELECT FROM jsonb_array_elements(r.manifest->'packages') package WHERE right($3, length(package->>'file')) = package->>'file') \
         RETURNING o.downloads",
    )
    .bind(device)
    .bind(version)
    .bind(name)
    .fetch_optional(pool)
    .await?;
    Ok(downloads.unwrap_or_default())
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Installed,
    Failed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    version: String,
    result: Outcome,
    #[serde(default)]
    reason: String,
}

/// Keeps how an installation went.
pub async fn result(State(pool): State<PgPool>, request: DeviceRequest) -> Result<StatusCode, ApiError> {
    let device = request.prove(&pool, "update-result").await?;
    let report: Report = serde_json::from_slice(&request.body).map_err(|_| INVALID_REQUEST)?;
    let policy = updates::policy_of(&pool, device).await?;
    let reason = devices::clean(&report.reason, MAX_REASON);
    keep(&pool, device, &policy, &report.version, matches!(report.result, Outcome::Failed), &reason).await
}

/// Keeps a result that the device reported or that the service saw itself. Both count for a staged rollout. A failure
/// stays until an administrator decides, or a device could give itself another turn with a new report.
async fn keep(pool: &PgPool, device: Uuid, policy: &Policy, version: &str, failed: bool, reason: &str) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    // The lock lets the reports of a release count one after the other. A device reports only what it was offered.
    sqlx::query(
        "SELECT FROM update_releases r WHERE version = $1 AND EXISTS (SELECT FROM update_offers o WHERE o.version = r.version AND o.device_id = $2) FOR UPDATE",
    )
    .bind(version)
    .bind(device)
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or(UNKNOWN_RELEASE)?;
    let changed = sqlx::query(
        "INSERT INTO update_results (device_id, version, failed, reason) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (device_id, version) DO UPDATE SET failed = $3, reason = $4, at = now() \
         WHERE (update_results.failed, update_results.reason) IS DISTINCT FROM ($3, $4) AND ($3 OR NOT update_results.failed)",
    )
    .bind(device)
    .bind(version)
    .bind(failed)
    .bind(reason)
    .execute(&mut *transaction)
    .await?;
    if changed.rows_affected() == 0 {
        return Ok(StatusCode::NO_CONTENT);
    }
    let target: String = sqlx::query_scalar("UPDATE devices SET started_update = NULLIF(started_update, $2) WHERE id = $1 RETURNING rustdesk_id")
        .bind(device)
        .bind(version)
        .fetch_one(&mut *transaction)
        .await?;
    let event = Event {
        actor: None,
        action: if failed { "update.failed" } else { "update.installed" },
        scope: "devices",
        target: &target,
        changes: json!({ "version": version, "reason": reason }),
    };
    audit::record(&mut transaction, event).await?;
    if let Rule::Staged { max_failures, .. } = policy.rule {
        pause_after_failures(&mut transaction, version, max_failures).await?;
    }
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Pauses a release when more than this percentage of its staged installations failed, on enough devices.
async fn pause_after_failures(connection: &mut PgConnection, version: &str, max_failures: u8) -> sqlx::Result<()> {
    let paused = sqlx::query(
        "UPDATE update_releases SET paused_at = now() WHERE version = $1 AND paused_at IS NULL \
         AND (SELECT count(*) FILTER (WHERE failed) >= $3 AND count(*) FILTER (WHERE failed) * 100 > count(*) * $2 \
              FROM update_results JOIN update_offers USING (device_id, version) WHERE version = $1 AND staged)",
    )
    .bind(version)
    .bind(i64::from(max_failures))
    .bind(MIN_FAILURES)
    .execute(&mut *connection)
    .await?;
    if paused.rows_affected() == 0 {
        return Ok(());
    }
    let event = Event {
        actor: None,
        action: "update_release.paused",
        scope: "updates",
        target: version,
        changes: json!({ "max_failures": max_failures }),
    };
    audit::record(connection, event).await
}

/// The parts that are given change.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseChange {
    approved: Option<bool>,
    /// False also forgets the failures, so that these devices try again.
    paused: Option<bool>,
}

pub async fn change(admin: Admin, State(pool): State<PgPool>, Path(version): Path<String>, Input(input): Input<ReleaseChange>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let (approved, paused): (bool, bool) =
        sqlx::query_as("SELECT approved_at IS NOT NULL, paused_at IS NOT NULL FROM update_releases WHERE version = $1 FOR UPDATE")
            .bind(&version)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(UNKNOWN_RELEASE)?;
    let mut changes = serde_json::Map::new();
    for (name, column, before, after) in [
        ("approved", "approved_at", approved, input.approved),
        ("paused", "paused_at", paused, input.paused),
    ] {
        let Some(after) = after.filter(|after| *after != before) else {
            continue;
        };
        sqlx::query(AssertSqlSafe(format!(
            "UPDATE update_releases SET {column} = CASE WHEN $2 THEN now() END WHERE version = $1"
        )))
        .bind(&version)
        .bind(after)
        .execute(&mut *transaction)
        .await?;
        changes.insert(name.to_owned(), json!({ "from": before, "to": after }));
    }
    if changes.is_empty() {
        return Ok(StatusCode::NO_CONTENT);
    }
    if paused && input.paused == Some(false) {
        sqlx::query("DELETE FROM update_results WHERE version = $1 AND failed")
            .bind(&version)
            .execute(&mut *transaction)
            .await?;
        sqlx::query("UPDATE update_offers SET downloads = 0 WHERE version = $1")
            .bind(&version)
            .execute(&mut *transaction)
            .await?;
    }
    let event = Event {
        actor: admin.actor(),
        action: "update_release.changed",
        scope: "updates",
        target: &version,
        changes: changes.into(),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    version: String,
}

/// Lets one device take this release now, also after it failed there.
pub async fn start(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>, Input(input): Input<Start>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM update_releases WHERE version = $1)")
        .bind(&input.version)
        .fetch_one(&mut *transaction)
        .await?;
    if !exists {
        return Err(UNKNOWN_RELEASE);
    }
    let target: String = sqlx::query_scalar("UPDATE devices SET started_update = $2 WHERE id = $1 RETURNING rustdesk_id")
        .bind(id)
        .bind(&input.version)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ApiError::NotFound)?;
    sqlx::query("DELETE FROM update_results WHERE device_id = $1 AND version = $2 AND failed")
        .bind(id)
        .bind(&input.version)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE update_offers SET downloads = 0 WHERE device_id = $1 AND version = $2")
        .bind(id)
        .bind(&input.version)
        .execute(&mut *transaction)
        .await?;
    let event = Event {
        actor: admin.actor(),
        action: "update.started",
        scope: "devices",
        target: &target,
        changes: json!({ "version": input.version }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct Wanted {
    version: Option<String>,
    failed: Option<bool>,
}

#[derive(FromRow, Serialize)]
struct ResultRow {
    rustdesk_id: String,
    version: String,
    failed: bool,
    reason: String,
    #[serde(with = "time::serde::rfc3339")]
    at: OffsetDateTime,
}

/// The results on the devices of the administrator, the newest first.
pub async fn results(staff: Staff, State(pool): State<PgPool>, page: Page, Query(wanted): Query<Wanted>) -> Result<Json<Value>, ApiError> {
    let statement = format!(
        "SELECT d.rustdesk_id, o.version, o.failed, o.reason, o.at FROM update_results o JOIN devices d ON d.id = o.device_id \
         WHERE {} AND ($2::text IS NULL OR o.version = $2) AND ($3::boolean IS NULL OR o.failed = $3)",
        devices::in_scope("o.device_id")
    );
    let total: i64 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM ({statement}) results")))
        .bind(staff.limit())
        .bind(&wanted.version)
        .bind(wanted.failed)
        .fetch_one(&pool)
        .await?;
    let items: Vec<ResultRow> = sqlx::query_as(AssertSqlSafe(format!("{statement} ORDER BY o.at DESC, d.rustdesk_id LIMIT $4 OFFSET $5")))
        .bind(staff.limit())
        .bind(&wanted.version)
        .bind(wanted.failed)
        .bind(page.limit)
        .bind(page.offset)
        .fetch_all(&pool)
        .await?;
    Ok(Json(json!({ "total": total, "items": items })))
}
