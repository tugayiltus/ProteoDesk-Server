//! Strategies: named client options with revisions, one effective profile for each device (ADR-0013),
//! handed out to proven devices only (ADR-0012).

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::types::Json as Stored;
use sqlx::{AssertSqlSafe, FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts;
use crate::audit::{self, Event};
use crate::device_ids;
use crate::device_proof::DeviceRequest;
use crate::disconnects;
use crate::http::{ApiError, Input, Page};
use crate::sessions::Admin;

type Options = BTreeMap<String, String>;

const NAME_TAKEN: ApiError = ApiError::Conflict("This strategy name already exists");
const IN_USE: ApiError = ApiError::Conflict("The strategy is still assigned");
const OUTDATED: ApiError = ApiError::Conflict("This is not the newest revision for the device");
const INVALID_REPORT: ApiError = ApiError::BadRequest("The report is not valid");
const MAX_TEXT_CHARACTERS: usize = 2000;
const FIRST_REVISION: i32 = 1;

/// The client reads an unknown value as its default, so a wrong one would quietly switch something on.
enum Kind {
    Switch,
    OneOf(&'static [&'static str]),
    Number(u32, u32),
    Text,
}

const MINUTES_PER_DAY: u32 = 24 * 60;
const MAX_PORT: u32 = 65535;

/// The options that a strategy may set. All others are refused, above all those that the client blocks
/// itself (`BLOCKED_CONFIG_OPTIONS`): server addresses, transport security, credentials and the service state.
const OPTIONS: [(&str, Kind); 32] = [
    ("access-mode", Kind::OneOf(&["custom", "full", "view"])),
    ("allow-always-software-render", Kind::Switch),
    ("allow-auto-disconnect", Kind::Switch),
    ("allow-auto-record-incoming", Kind::Switch),
    ("allow-only-conn-window-open", Kind::Switch),
    ("allow-remote-config-modification", Kind::Switch),
    ("allow-remove-wallpaper", Kind::Switch),
    ("approve-mode", Kind::OneOf(&["click", "password"])),
    ("auto-disconnect-timeout", Kind::Number(1, MINUTES_PER_DAY)),
    ("direct-access-port", Kind::Number(1, MAX_PORT)),
    ("direct-server", Kind::Switch),
    ("enable-abr", Kind::Switch),
    ("enable-audio", Kind::Switch),
    ("enable-block-input", Kind::Switch),
    ("enable-camera", Kind::Switch),
    ("enable-clipboard", Kind::Switch),
    ("enable-file-transfer", Kind::Switch),
    ("enable-hwcodec", Kind::Switch),
    ("enable-keyboard", Kind::Switch),
    ("enable-lan-discovery", Kind::Switch),
    ("enable-privacy-mode", Kind::Switch),
    ("enable-record-session", Kind::Switch),
    ("enable-remote-printer", Kind::Switch),
    ("enable-remote-restart", Kind::Switch),
    ("enable-terminal", Kind::Switch),
    ("enable-tunnel", Kind::Switch),
    ("id-whitelist", Kind::Text),
    ("keep-awake-during-incoming-sessions", Kind::Switch),
    ("temporary-password-length", Kind::OneOf(&["6", "8", "10"])),
    (
        "verification-method",
        Kind::OneOf(&["use-both-passwords", "use-permanent-password", "use-temporary-password"]),
    ),
    ("allow-scope-violation-close", Kind::Switch),
    ("whitelist", Kind::Text),
];

const SWITCH: [&str; 2] = ["Y", "N"];

/// The options with what each takes: one of the values, a number between two limits, or any text.
pub async fn options(_: Admin) -> Json<Value> {
    let items = OPTIONS.iter().map(|(name, kind)| match kind {
        Kind::Switch => json!({ "name": name, "values": SWITCH }),
        Kind::OneOf(values) => json!({ "name": name, "values": values }),
        Kind::Number(min, max) => json!({ "name": name, "min": min, "max": max }),
        Kind::Text => json!({ "name": name }),
    });
    Json(json!({ "items": items.collect::<Vec<_>>() }))
}

fn allowed(name: &str, value: &str) -> bool {
    match OPTIONS.iter().find(|(known, _)| *known == name) {
        None => false,
        Some((_, Kind::Switch)) => SWITCH.contains(&value),
        Some((_, Kind::OneOf(values))) => values.contains(&value),
        Some((_, Kind::Number(min, max))) => value.parse().is_ok_and(|number| (min..=max).contains(&&number)),
        Some((_, Kind::Text)) => !value.is_empty() && value.chars().count() <= MAX_TEXT_CHARACTERS && !value.chars().any(char::is_control),
    }
}

#[derive(FromRow, Serialize)]
struct Strategy {
    id: Uuid,
    name: String,
    revision: i32,
    options: Stored<Options>,
}

const STRATEGY: &str = "SELECT s.id, s.name, s.revision, r.options FROM strategies s \
     JOIN strategy_revisions r ON r.strategy_id = s.id AND r.revision = s.revision";

pub async fn list(_: Admin, State(pool): State<PgPool>, page: Page) -> Result<Json<Value>, ApiError> {
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM strategies").fetch_one(&pool).await?;
    let items: Vec<Strategy> = sqlx::query_as(AssertSqlSafe(format!("{STRATEGY} ORDER BY lower(s.name) LIMIT $1 OFFSET $2")))
        .bind(page.limit)
        .bind(page.offset)
        .fetch_all(&pool)
        .await?;
    Ok(Json(json!({ "total": total, "items": items })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyInput {
    name: String,
    options: Options,
}

impl StrategyInput {
    fn valid(&self) -> Result<&str, ApiError> {
        if !self.options.iter().all(|(name, value)| allowed(name, value)) {
            return Err(ApiError::BadRequest("The strategy has an unknown option or a value that it does not take"));
        }
        accounts::printable_name(&self.name).ok_or(ApiError::BadRequest("The strategy name must have 1 to 128 characters"))
    }
}

async fn record(connection: &mut PgConnection, admin: &Admin, action: &'static str, target: &str, changes: Value) -> sqlx::Result<()> {
    let event = Event {
        actor: admin.actor(),
        action,
        scope: "strategies",
        target,
        changes,
    };
    audit::record(connection, event).await
}

async fn add_revision(connection: &mut PgConnection, admin: &Admin, id: Uuid, revision: i32, options: &Options, copied_from: Option<i32>) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO strategy_revisions (strategy_id, revision, options, copied_from, created_by) VALUES ($1, $2, $3, $4, $5)")
        .bind(id)
        .bind(revision)
        .bind(Stored(options))
        .bind(copied_from)
        .bind(admin.actor().map(|(_, name)| name))
        .execute(connection)
        .await?;
    Ok(())
}

pub async fn create(admin: Admin, State(pool): State<PgPool>, Input(input): Input<StrategyInput>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let name = input.valid()?;
    let id = Uuid::new_v4();
    let mut transaction = pool.begin().await?;
    let added = sqlx::query("INSERT INTO strategies (id, name, revision) VALUES ($1, $2, $3) ON CONFLICT (lower(name)) DO NOTHING")
        .bind(id)
        .bind(name)
        .bind(FIRST_REVISION)
        .execute(&mut *transaction)
        .await?;
    if added.rows_affected() == 0 {
        return Err(NAME_TAKEN);
    }
    add_revision(&mut transaction, &admin, id, FIRST_REVISION, &input.options, None).await?;
    record(&mut transaction, &admin, "strategy.create", name, json!({ "options": input.options })).await?;
    transaction.commit().await?;
    let created = json!({ "id": id, "name": name, "revision": FIRST_REVISION, "options": input.options });
    Ok((StatusCode::CREATED, Json(created)))
}

/// The newest revision of a strategy, which stays the newest until the transaction ends.
async fn lock(connection: &mut PgConnection, id: Uuid) -> Result<Strategy, ApiError> {
    // Alone first: joined, a parallel change would leave this with the revision from before it.
    sqlx::query("SELECT FROM strategies WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *connection)
        .await?;
    let strategy = sqlx::query_as(AssertSqlSafe(format!("{STRATEGY} WHERE s.id = $1")))
        .bind(id)
        .fetch_optional(connection)
        .await?;
    strategy.ok_or(ApiError::NotFound)
}

pub async fn update(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>, Input(input): Input<StrategyInput>) -> Result<Json<Value>, ApiError> {
    let name = input.valid()?;
    let mut transaction = pool.begin().await?;
    let before = lock(&mut transaction, id).await?;
    let mut changes = Map::new();
    let mut revision = before.revision;
    if before.name != name {
        changes.insert("name".into(), json!({ "from": before.name, "to": name }));
    }
    if before.options.0 != input.options {
        revision += 1;
        add_revision(&mut transaction, &admin, id, revision, &input.options, None).await?;
        changes.insert("revision".into(), json!({ "from": before.revision, "to": revision }));
        changes.insert("options".into(), json!({ "from": before.options, "to": input.options }));
    }
    if !changes.is_empty() {
        let changed = sqlx::query("UPDATE strategies SET name = $2, revision = $3 WHERE id = $1")
            .bind(id)
            .bind(name)
            .bind(revision)
            .execute(&mut *transaction)
            .await;
        match changed {
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => return Err(NAME_TAKEN),
            result => result?,
        };
        record(&mut transaction, &admin, "strategy.update", name, changes.into()).await?;
        transaction.commit().await?;
    }
    Ok(Json(json!({ "id": id, "name": name, "revision": revision, "options": input.options })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rollback {
    revision: i32,
}

/// Makes an old revision the newest again, as a copy with a higher number.
pub async fn roll_back(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>, Input(input): Input<Rollback>) -> Result<Json<Value>, ApiError> {
    let mut transaction = pool.begin().await?;
    let before = lock(&mut transaction, id).await?;
    let options: Option<Stored<Options>> = sqlx::query_scalar("SELECT options FROM strategy_revisions WHERE strategy_id = $1 AND revision = $2")
        .bind(id)
        .bind(input.revision)
        .fetch_optional(&mut *transaction)
        .await?;
    let Stored(options) = options.ok_or(ApiError::NotFound)?;
    let revision = before.revision + 1;
    add_revision(&mut transaction, &admin, id, revision, &options, Some(input.revision)).await?;
    sqlx::query("UPDATE strategies SET revision = $2 WHERE id = $1")
        .bind(id)
        .bind(revision)
        .execute(&mut *transaction)
        .await?;
    let changes = json!({ "revision": { "from": before.revision, "to": revision }, "copied_from": input.revision });
    record(&mut transaction, &admin, "strategy.rollback", &before.name, changes).await?;
    transaction.commit().await?;
    Ok(Json(json!({ "id": id, "name": before.name, "revision": revision, "options": options })))
}

pub async fn remove(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let deleted = sqlx::query_scalar("DELETE FROM strategies WHERE id = $1 RETURNING name")
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await;
    let name: String = match deleted {
        Err(sqlx::Error::Database(error)) if error.is_foreign_key_violation() => return Err(IN_USE),
        result => result?.ok_or(ApiError::NotFound)?,
    };
    record(&mut transaction, &admin, "strategy.delete", &name, json!({})).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(FromRow, Serialize)]
struct Revision {
    revision: i32,
    options: Stored<Options>,
    copied_from: Option<i32>,
    created_by: String,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
}

pub async fn revisions(_: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>, page: Page) -> Result<Json<Value>, ApiError> {
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM strategy_revisions WHERE strategy_id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await?;
    if total == 0 {
        return Err(ApiError::NotFound);
    }
    let items: Vec<Revision> = sqlx::query_as(
        "SELECT revision, options, copied_from, created_by, created_at FROM strategy_revisions \
         WHERE strategy_id = $1 ORDER BY revision DESC LIMIT $2 OFFSET $3",
    )
    .bind(id)
    .bind(page.limit)
    .bind(page.offset)
    .fetch_all(&pool)
    .await?;
    Ok(Json(json!({ "total": total, "items": items })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    /// Null takes the strategy away.
    #[serde(deserialize_with = "Option::deserialize")]
    strategy_id: Option<Uuid>,
}

/// What a strategy can be assigned to: the table, the column with its name and the scope in the audit log.
struct Target {
    table: &'static str,
    name: &'static str,
}

const DEVICE: Target = Target {
    table: "devices",
    name: "rustdesk_id",
};
const USER: Target = Target {
    table: "users",
    name: "username",
};
const DEVICE_GROUP: Target = Target {
    table: "device_groups",
    name: "name",
};

pub async fn assign_to_device(admin: Admin, pool: State<PgPool>, id: Path<Uuid>, input: Input<Assignment>) -> Result<StatusCode, ApiError> {
    assign(admin, pool, id, input, DEVICE).await
}

pub async fn assign_to_user(admin: Admin, pool: State<PgPool>, id: Path<Uuid>, input: Input<Assignment>) -> Result<StatusCode, ApiError> {
    assign(admin, pool, id, input, USER).await
}

pub async fn assign_to_device_group(admin: Admin, pool: State<PgPool>, id: Path<Uuid>, input: Input<Assignment>) -> Result<StatusCode, ApiError> {
    assign(admin, pool, id, input, DEVICE_GROUP).await
}

pub async fn of_user(_: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    assigned(&pool, id, USER).await
}

pub async fn of_device_group(_: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    assigned(&pool, id, DEVICE_GROUP).await
}

/// The strategy that was assigned to the target itself.
async fn assigned(pool: &PgPool, id: Uuid, Target { table, .. }: Target) -> Result<Json<Value>, ApiError> {
    let strategy: Option<(Option<Uuid>, Option<String>)> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT s.id, s.name FROM {table} t LEFT JOIN strategies s ON s.id = t.strategy_id WHERE t.id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let (id, name) = strategy.ok_or(ApiError::NotFound)?;
    Ok(Json(json!({ "strategy": id.map(|id| json!({ "id": id, "name": name })) })))
}

async fn assign(
    admin: Admin,
    State(pool): State<PgPool>,
    Path(id): Path<Uuid>,
    Input(input): Input<Assignment>,
    Target { table, name }: Target,
) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let strategy: Option<String> = match input.strategy_id {
        None => None,
        // Kept until the end, so that nobody deletes it in between.
        Some(strategy) => {
            let name = sqlx::query_scalar("SELECT name FROM strategies WHERE id = $1 FOR SHARE")
                .bind(strategy)
                .fetch_optional(&mut *transaction)
                .await?;
            Some(name.ok_or(ApiError::Unknown("The strategy does not exist"))?)
        }
    };
    let (target, before): (String, Option<Uuid>) = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {name}, strategy_id FROM {table} WHERE id = $1 FOR NO KEY UPDATE"
    )))
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or(ApiError::NotFound)?;
    if before == input.strategy_id {
        return Ok(StatusCode::NO_CONTENT);
    }
    let before: Option<String> = sqlx::query_scalar("SELECT name FROM strategies WHERE id = $1")
        .bind(before)
        .fetch_optional(&mut *transaction)
        .await?;
    sqlx::query(AssertSqlSafe(format!("UPDATE {table} SET strategy_id = $2 WHERE id = $1")))
        .bind(id)
        .bind(input.strategy_id)
        .execute(&mut *transaction)
        .await?;
    let event = Event {
        actor: admin.actor(),
        action: "strategy.assign",
        scope: table,
        target: &target,
        changes: json!({ "strategy": { "from": before, "to": strategy } }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The first strategy of the device, its owner and its device group. All columns but `device_id` are null without one.
const EFFECTIVE: &str = "SELECT d.id AS device_id, s.id AS strategy_id, s.name, s.revision AS strategy_revision, r.options, \
     CASE WHEN d.strategy_id IS NOT NULL THEN 'device' WHEN u.strategy_id IS NOT NULL THEN 'user' \
          WHEN g.strategy_id IS NOT NULL THEN 'device_group' END AS source \
     FROM devices d JOIN users u ON u.id = d.owner_id LEFT JOIN device_groups g ON g.id = d.device_group_id \
     LEFT JOIN strategies s ON s.id = COALESCE(d.strategy_id, u.strategy_id, g.strategy_id) \
     LEFT JOIN strategy_revisions r ON r.strategy_id = s.id AND r.revision = s.revision";

#[derive(FromRow)]
struct Effective {
    strategy_id: Option<Uuid>,
    name: Option<String>,
    strategy_revision: Option<i32>,
    options: Option<Stored<Options>>,
    source: Option<String>,
}

#[derive(FromRow, Serialize)]
struct Delivery {
    revision: i64,
    #[serde(skip)]
    strategy_id: Option<Uuid>,
    #[serde(skip)]
    strategy_revision: Option<i32>,
    options: Stored<Options>,
    #[serde(with = "time::serde::rfc3339")]
    offered_at: OffsetDateTime,
    applied_revision: Option<i64>,
    #[serde(with = "time::serde::rfc3339::option")]
    applied_at: Option<OffsetDateTime>,
    rejected: Vec<String>,
}

const DELIVERY: &str = "SELECT revision, strategy_id, strategy_revision, options, offered_at, applied_revision, applied_at, rejected \
     FROM device_policies WHERE device_id = $1";

async fn effective(connection: &mut PgConnection, device: Uuid) -> Result<Effective, ApiError> {
    let effective = sqlx::query_as(AssertSqlSafe(format!("{EFFECTIVE} WHERE d.id = $1")))
        .bind(device)
        .fetch_optional(connection)
        .await?;
    effective.ok_or(ApiError::NotFound)
}

async fn delivery(connection: &mut PgConnection, device: Uuid) -> sqlx::Result<Option<Delivery>> {
    sqlx::query_as(DELIVERY).bind(device).fetch_optional(connection).await
}

/// What applies to a device, where it comes from and how far the device got.
pub async fn of_device(_: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let mut connection = pool.acquire().await?;
    let effective = effective(&mut connection, id).await?;
    let strategy = effective
        .strategy_id
        .map(|id| json!({ "id": id, "name": effective.name, "revision": effective.strategy_revision, "options": effective.options }));
    let delivery = delivery(&mut connection, id).await?;
    let offered = delivery.as_ref().and_then(|last| last.strategy_id.zip(last.strategy_revision));
    // False when the delivery is about an older state and the device has to ask again.
    let current = offered == effective.strategy_id.zip(effective.strategy_revision);
    Ok(Json(
        json!({ "source": effective.source, "strategy": strategy, "delivery": delivery, "current": current }),
    ))
}

/// Tells whether a verified device should ask. The answer goes to anyone who knows its ID and uuid.
pub async fn waiting(pool: &PgPool, rustdesk_id: &str, uuid: &str) -> sqlx::Result<bool> {
    let waiting = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT CASE WHEN p.device_id IS NULL THEN e.strategy_id IS NOT NULL \
         ELSE p.applied_revision IS DISTINCT FROM p.revision OR (p.strategy_id, p.strategy_revision) IS DISTINCT FROM (e.strategy_id, e.strategy_revision) END \
         FROM ({EFFECTIVE} WHERE d.rustdesk_id = $1 AND d.uuid = $2 AND d.verified_at IS NOT NULL AND d.disabled_at IS NULL) e \
         LEFT JOIN device_policies p ON p.device_id = e.device_id"
    )))
    .bind(rustdesk_id)
    .bind(uuid)
    .fetch_optional(pool)
    .await?;
    Ok(waiting.unwrap_or(false))
}

/// The options for the next offer. What the device may still have from the last one goes back to the default.
fn next_options(wanted: Options, last: Option<&Delivery>) -> Options {
    let mut options = wanted;
    if let Some(last) = last {
        let reported = last.applied_revision == Some(last.revision);
        for (name, value) in &last.options.0 {
            if !(reported && value.is_empty()) {
                options.entry(name.clone()).or_default();
            }
        }
    }
    options
}

/// Gives a proven device the options and the change of its ID that it has not reported yet.
pub async fn pending(State(pool): State<PgPool>, request: DeviceRequest) -> Result<Json<Value>, ApiError> {
    let device = request.prove(&pool, "pending").await?;
    let mut transaction = pool.begin().await?;
    // Orders parallel questions of one device.
    sqlx::query("SELECT FROM devices WHERE id = $1 FOR NO KEY UPDATE")
        .bind(device)
        .execute(&mut *transaction)
        .await?;
    let id_change = device_ids::offer(&mut transaction, device, request.named_id()).await?;
    let disconnects = disconnects::offer(&mut transaction, device).await?;
    let effective = effective(&mut transaction, device).await?;
    let last = delivery(&mut transaction, device).await?;
    let known = last.as_ref().map_or((None, None), |last| (last.strategy_id, last.strategy_revision));
    if known == (effective.strategy_id, effective.strategy_revision) {
        let waiting = last.filter(|last| last.applied_revision != Some(last.revision));
        return Ok(answer(waiting.map(|last| (last.revision, last.options.0)), id_change, &disconnects));
    }
    let options = next_options(effective.options.map(|options| options.0).unwrap_or_default(), last.as_ref());
    let revision: i64 = sqlx::query_scalar(
        "INSERT INTO device_policies (device_id, revision, strategy_id, strategy_revision, options) VALUES ($1, 1, $2, $3, $4) \
         ON CONFLICT (device_id) DO UPDATE SET revision = device_policies.revision + 1, strategy_id = EXCLUDED.strategy_id, \
         strategy_revision = EXCLUDED.strategy_revision, options = EXCLUDED.options, offered_at = now() RETURNING revision",
    )
    .bind(device)
    .bind(effective.strategy_id)
    .bind(effective.strategy_revision)
    .bind(Stored(&options))
    .fetch_one(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(answer(Some((revision, options)), id_change, &disconnects))
}

fn answer(strategy: Option<(i64, Options)>, id_change: Option<Value>, disconnects: &[Value]) -> Json<Value> {
    let strategy = strategy.map(|(revision, options)| json!({ "revision": revision, "options": options }));
    Json(json!({ "strategy": strategy, "id_change": id_change, "disconnects": disconnects }))
}

/// Exactly one of the two.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    strategy: Option<StrategyReport>,
    id_change: Option<device_ids::Report>,
    disconnect: Option<disconnects::Report>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StrategyReport {
    revision: i64,
    rejected: Vec<String>,
}

/// Stores what a proven device did with an offer.
pub async fn result(State(pool): State<PgPool>, request: DeviceRequest) -> Result<StatusCode, ApiError> {
    let device = request.prove(&pool, "result").await?;
    match serde_json::from_slice(&request.body) {
        Ok(Report {
            strategy: Some(report),
            id_change: None,
            disconnect: None,
        }) => store(&pool, device, &report).await,
        Ok(Report {
            strategy: None,
            id_change: Some(report),
            disconnect: None,
        }) => device_ids::finish(&pool, device, &report).await,
        Ok(Report {
            strategy: None,
            id_change: None,
            disconnect: Some(report),
        }) => disconnects::confirm(&pool, device, &report).await,
        _ => Err(INVALID_REPORT),
    }
}

async fn store(pool: &PgPool, device: Uuid, report: &StrategyReport) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let target: String = sqlx::query_scalar("SELECT rustdesk_id FROM devices WHERE id = $1 FOR NO KEY UPDATE")
        .bind(device)
        .fetch_one(&mut *transaction)
        .await?;
    let last = delivery(&mut transaction, device).await?;
    let last = last.filter(|last| last.revision == report.revision).ok_or(OUTDATED)?;
    if !report.rejected.iter().all(|name| last.options.contains_key(name)) {
        return Err(INVALID_REPORT);
    }
    if last.applied_revision == Some(last.revision) {
        return Ok(StatusCode::NO_CONTENT);
    }
    sqlx::query("UPDATE device_policies SET applied_revision = revision, applied_at = now(), rejected = $2 WHERE device_id = $1")
        .bind(device)
        .bind(&report.rejected)
        .execute(&mut *transaction)
        .await?;
    let strategy: Option<String> = sqlx::query_scalar("SELECT name FROM strategies WHERE id = $1")
        .bind(last.strategy_id)
        .fetch_optional(&mut *transaction)
        .await?;
    let event = Event {
        actor: None,
        action: "strategy.apply",
        scope: "devices",
        target: &target,
        changes: json!({
            "revision": last.revision,
            "strategy": strategy,
            "strategy_revision": last.strategy_revision,
            "rejected": report.rejected,
        }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
