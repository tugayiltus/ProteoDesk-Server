//! Named sets of actions that a user group may not use on the devices of a device group.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::{FromRow, PgConnection, PgPool};
use uuid::Uuid;

use crate::accounts;
use crate::audit::{self, Event};
use crate::http::{ApiError, Input, Page};
use crate::sessions::Admin;

/// The actions in the order of `ControlPermissions.Permission` in rendezvous.proto.
const ACTIONS: [&str; 13] = [
    "keyboard",
    "remote_printer",
    "clipboard",
    "file",
    "audio",
    "camera",
    "terminal",
    "tunnel",
    "restart",
    "recording",
    "block_input",
    "settings",
    "privacy_mode",
];
/// The client reads two bits for each action. 1 switches it off, 0 keeps the setting of the device.
const BITS_PER_ACTION: usize = 2;
const SWITCHED_OFF: u64 = 1;

const NAME_TAKEN: ApiError = ApiError::Conflict("This role name already exists");
const IN_USE: ApiError = ApiError::Conflict("A device group still uses this role");

/// The value for `ControlPermissions.permissions`. It can only take away, never add.
pub fn permissions(forbidden: &[String]) -> u64 {
    let off = ACTIONS.iter().enumerate().filter(|(_, action)| forbidden.iter().any(|name| name == *action));
    off.fold(0, |bits, (index, _)| bits | SWITCHED_OFF << (index * BITS_PER_ACTION))
}

#[derive(FromRow, Serialize)]
struct Role {
    id: Uuid,
    name: String,
    forbidden: Vec<String>,
}

pub async fn list(_: Admin, State(pool): State<PgPool>, page: Page) -> Result<Json<Value>, ApiError> {
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM control_roles").fetch_one(&pool).await?;
    let items: Vec<Role> = sqlx::query_as("SELECT id, name, forbidden FROM control_roles ORDER BY lower(name) LIMIT $1 OFFSET $2")
        .bind(page.limit)
        .bind(page.offset)
        .fetch_all(&pool)
        .await?;
    Ok(Json(json!({ "total": total, "items": items })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleInput {
    name: String,
    forbidden: Vec<String>,
}

impl RoleInput {
    /// Checks the input and puts the actions in one order without repeats.
    fn valid(&self) -> Result<(&str, Vec<&'static str>), ApiError> {
        let name = accounts::printable_name(&self.name).ok_or(ApiError::BadRequest("The role name must have 1 to 128 characters"))?;
        if self.forbidden.iter().any(|action| !ACTIONS.contains(&action.as_str())) {
            return Err(ApiError::BadRequest("The role names an unknown action"));
        }
        Ok((
            name,
            ACTIONS.into_iter().filter(|action| self.forbidden.iter().any(|name| name == action)).collect(),
        ))
    }
}

async fn record(connection: &mut PgConnection, admin: &Admin, action: &'static str, target: &str, changes: Value) -> sqlx::Result<()> {
    let event = Event {
        actor: admin.actor(),
        action,
        scope: "control_roles",
        target,
        changes,
    };
    audit::record(connection, event).await
}

pub async fn create(admin: Admin, State(pool): State<PgPool>, Input(input): Input<RoleInput>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (name, forbidden) = input.valid()?;
    let id = Uuid::new_v4();
    let mut transaction = pool.begin().await?;
    let added = sqlx::query("INSERT INTO control_roles (id, name, forbidden) VALUES ($1, $2, $3) ON CONFLICT (lower(name)) DO NOTHING")
        .bind(id)
        .bind(name)
        .bind(&forbidden)
        .execute(&mut *transaction)
        .await?;
    if added.rows_affected() == 0 {
        return Err(NAME_TAKEN);
    }
    record(&mut transaction, &admin, "control_role.create", name, json!({ "forbidden": forbidden })).await?;
    transaction.commit().await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id, "name": name, "forbidden": forbidden }))))
}

/// Returns the name of a role and keeps it until the transaction ends.
pub async fn lock(connection: &mut PgConnection, id: Uuid) -> Result<String, ApiError> {
    sqlx::query_scalar("SELECT name FROM control_roles WHERE id = $1 FOR SHARE")
        .bind(id)
        .fetch_optional(connection)
        .await?
        .ok_or(ApiError::NotFound)
}

pub async fn update(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>, Input(input): Input<RoleInput>) -> Result<Json<Value>, ApiError> {
    let (name, forbidden) = input.valid()?;
    let mut transaction = pool.begin().await?;
    let before: Role = sqlx::query_as("SELECT id, name, forbidden FROM control_roles WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ApiError::NotFound)?;
    let mut changes = Map::new();
    if before.name != name {
        changes.insert("name".into(), json!({ "from": before.name, "to": name }));
    }
    if before.forbidden != forbidden {
        changes.insert("forbidden".into(), json!({ "from": before.forbidden, "to": forbidden }));
    }
    if !changes.is_empty() {
        let changed = sqlx::query("UPDATE control_roles SET name = $2, forbidden = $3 WHERE id = $1")
            .bind(id)
            .bind(name)
            .bind(&forbidden)
            .execute(&mut *transaction)
            .await;
        match changed {
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => return Err(NAME_TAKEN),
            result => result?,
        };
        record(&mut transaction, &admin, "control_role.update", name, changes.into()).await?;
        transaction.commit().await?;
    }
    Ok(Json(json!({ "id": id, "name": name, "forbidden": forbidden })))
}

pub async fn remove(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let deleted = sqlx::query_scalar("DELETE FROM control_roles WHERE id = $1 RETURNING name")
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await;
    let name: String = match deleted {
        Err(sqlx::Error::Database(error)) if error.is_foreign_key_violation() => return Err(IN_USE),
        result => result?.ok_or(ApiError::NotFound)?,
    };
    record(&mut transaction, &admin, "control_role.delete", &name, json!({})).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
