//! User groups, device groups and the rights of group administrators.
//!
//! Only global administrators change groups, grants and rights. Otherwise a group
//! administrator could extend their own reach.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{AssertSqlSafe, FromRow, PgConnection, PgPool};
use uuid::Uuid;

use crate::accounts::{self, User};
use crate::audit::{self, Event};
use crate::control_roles;
use crate::http::{ApiError, Input, Page};
use crate::sessions::{Admin, Staff};

const NAME_TAKEN: ApiError = ApiError::Conflict("This group name already exists");

/// What a group administrator may do in one user group.
#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Right {
    ViewMembers,
    ManageMembers,
    AssignDevices,
}

impl Right {
    pub fn name(self) -> &'static str {
        match self {
            Self::ViewMembers => "view_members",
            Self::ManageMembers => "manage_members",
            Self::AssignDevices => "assign_devices",
        }
    }
}

/// The rights that show the members of a group.
pub fn member_rights() -> [&'static str; 2] {
    [Right::ViewMembers.name(), Right::ManageMembers.name()]
}

/// The two kinds of groups. They share their names and life cycle, nothing else.
#[derive(Clone, Copy)]
enum Kind {
    User,
    Device,
}

impl Kind {
    fn table(self) -> &'static str {
        match self {
            Self::User => "user_groups",
            Self::Device => "device_groups",
        }
    }

    /// Locks a group and returns its name. `strength` is a row lock such as `FOR UPDATE`.
    async fn lock(self, connection: &mut PgConnection, id: Uuid, strength: &'static str) -> Result<String, ApiError> {
        let query = format!("SELECT name FROM {} WHERE id = $1 {strength}", self.table());
        sqlx::query_scalar(AssertSqlSafe(query))
            .bind(id)
            .fetch_optional(connection)
            .await?
            .ok_or(ApiError::NotFound)
    }

    async fn insert(self, connection: &mut PgConnection, name: &str) -> Result<Uuid, ApiError> {
        let query = format!(
            "INSERT INTO {} (id, name) VALUES ($1, $2) ON CONFLICT (lower(name)) DO NOTHING RETURNING id",
            self.table()
        );
        sqlx::query_scalar(AssertSqlSafe(query))
            .bind(Uuid::new_v4())
            .bind(name)
            .fetch_optional(connection)
            .await?
            .ok_or(NAME_TAKEN)
    }

    async fn rename(self, connection: &mut PgConnection, id: Uuid, name: &str) -> Result<(), ApiError> {
        let query = format!("UPDATE {} SET name = $2 WHERE id = $1", self.table());
        match sqlx::query(AssertSqlSafe(query)).bind(id).bind(name).execute(connection).await {
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => Err(NAME_TAKEN),
            result => Ok(result.map(drop)?),
        }
    }

    async fn delete(self, admin: &Admin, pool: &PgPool, id: Uuid, action: &'static str) -> Result<StatusCode, ApiError> {
        let mut transaction = pool.begin().await?;
        let name = self.lock(&mut transaction, id, "FOR UPDATE").await?;
        let query = format!("DELETE FROM {} WHERE id = $1", self.table());
        sqlx::query(AssertSqlSafe(query)).bind(id).execute(&mut *transaction).await?;
        self.record(&mut transaction, admin, action, &name, json!({})).await?;
        transaction.commit().await?;
        Ok(StatusCode::NO_CONTENT)
    }

    async fn record(self, connection: &mut PgConnection, admin: &Admin, action: &'static str, target: &str, changes: Value) -> sqlx::Result<()> {
        let event = Event {
            actor: admin.actor(),
            action,
            scope: self.table(),
            target,
            changes,
        };
        audit::record(connection, event).await
    }
}

fn valid_name(input: &str) -> Result<&str, ApiError> {
    accounts::printable_name(input).ok_or(ApiError::BadRequest("The group name must have 1 to 128 characters"))
}

// User groups

#[derive(FromRow)]
struct UserGroup {
    id: Uuid,
    name: String,
    members_visible: bool,
    members: i64,
    /// Whether the caller may add accounts to it.
    manageable: bool,
}

impl UserGroup {
    fn view(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "members_visible": self.members_visible, "members": self.members, "manageable": self.manageable })
    }
}

/// User groups where administrator `$1` has one of the rights `$2`. NULL stands for a global administrator.
pub const IN_SCOPE: &str = "($1 IS NULL OR g.id IN (SELECT user_group_id FROM admin_rights WHERE user_id = $1 AND name = ANY($2)))";

/// Group administrators see the groups where they may see or manage members.
pub async fn user_groups(staff: Staff, State(pool): State<PgPool>, page: Page) -> Result<Json<Value>, ApiError> {
    let total: i64 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM user_groups g WHERE {IN_SCOPE}")))
        .bind(staff.limit())
        .bind(member_rights())
        .fetch_one(&pool)
        .await?;
    let groups: Vec<UserGroup> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT g.*, (SELECT count(*) FROM user_group_members WHERE user_group_id = g.id) AS members, \
         $1 IS NULL OR EXISTS (SELECT FROM admin_rights WHERE user_id = $1 AND user_group_id = g.id AND name = $5) AS manageable \
         FROM user_groups g WHERE {IN_SCOPE} ORDER BY lower(g.name) LIMIT $3 OFFSET $4"
    )))
    .bind(staff.limit())
    .bind(member_rights())
    .bind(page.limit)
    .bind(page.offset)
    .bind(Right::ManageMembers.name())
    .fetch_all(&pool)
    .await?;
    Ok(Json(json!({ "total": total, "items": groups.iter().map(UserGroup::view).collect::<Vec<_>>() })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewGroup {
    name: String,
}

pub async fn create_user_group(admin: Admin, State(pool): State<PgPool>, Input(input): Input<NewGroup>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let name = valid_name(&input.name)?;
    let mut transaction = pool.begin().await?;
    let id = Kind::User.insert(&mut transaction, name).await?;
    Kind::User.record(&mut transaction, &admin, "user_group.create", name, json!({})).await?;
    transaction.commit().await?;
    let group = UserGroup {
        id,
        name: name.to_owned(),
        members_visible: false,
        members: 0,
        manageable: true,
    };
    Ok((StatusCode::CREATED, Json(group.view())))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserGroupChange {
    name: Option<String>,
    members_visible: Option<bool>,
}

pub async fn update_user_group(
    admin: Admin,
    State(pool): State<PgPool>,
    Path(id): Path<Uuid>,
    Input(input): Input<UserGroupChange>,
) -> Result<Json<Value>, ApiError> {
    let mut transaction = pool.begin().await?;
    Kind::User.lock(&mut transaction, id, "FOR UPDATE").await?;
    let mut group: UserGroup = sqlx::query_as(
        "SELECT g.*, (SELECT count(*) FROM user_group_members WHERE user_group_id = g.id) AS members, true AS manageable FROM user_groups g WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&mut *transaction)
    .await?;
    let mut changes = Map::new();
    if let Some(name) = &input.name {
        let name = valid_name(name)?;
        if name != group.name {
            Kind::User.rename(&mut transaction, id, name).await?;
            changes.insert("name".into(), json!({ "from": group.name, "to": name }));
            group.name = name.to_owned();
        }
    }
    if let Some(visible) = input.members_visible
        && visible != group.members_visible
    {
        sqlx::query("UPDATE user_groups SET members_visible = $2 WHERE id = $1")
            .bind(id)
            .bind(visible)
            .execute(&mut *transaction)
            .await?;
        changes.insert("members_visible".into(), json!({ "from": group.members_visible, "to": visible }));
        group.members_visible = visible;
    }
    if !changes.is_empty() {
        Kind::User
            .record(&mut transaction, &admin, "user_group.update", &group.name, changes.into())
            .await?;
    }
    transaction.commit().await?;
    Ok(Json(group.view()))
}

pub async fn delete_user_group(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    Kind::User.delete(&admin, &pool, id, "user_group.delete").await
}

// Members

pub async fn members(staff: Staff, State(pool): State<PgPool>, Path(id): Path<Uuid>, page: Page) -> Result<Json<Value>, ApiError> {
    let mut connection = pool.acquire().await?;
    if !staff.has(&mut connection, id, &member_rights()).await? {
        return Err(ApiError::NotFound);
    }
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM user_group_members WHERE user_group_id = $1")
        .bind(id)
        .fetch_one(&mut *connection)
        .await?;
    let users: Vec<User> = sqlx::query_as(
        "SELECT u.* FROM user_group_members m JOIN users u ON u.id = m.user_id WHERE m.user_group_id = $1 ORDER BY u.username LIMIT $2 OFFSET $3",
    )
    .bind(id)
    .bind(page.limit)
    .bind(page.offset)
    .fetch_all(&mut *connection)
    .await?;
    Ok(Json(json!({ "total": total, "items": users.iter().map(accounts::view).collect::<Vec<_>>() })))
}

pub async fn add_member(admin: Admin, State(pool): State<PgPool>, Path((id, user)): Path<(Uuid, Uuid)>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let user = accounts::lock_user(&mut transaction, user).await?;
    join(&mut transaction, admin.actor(), id, &user).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Adds a locked account to a group and records it, unless it is already a member.
pub async fn join(connection: &mut PgConnection, actor: Option<(Uuid, &str)>, id: Uuid, user: &User) -> Result<(), ApiError> {
    let name = Kind::User.lock(connection, id, "FOR SHARE").await?;
    let added = sqlx::query("INSERT INTO user_group_members (user_group_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(id)
        .bind(user.id)
        .execute(&mut *connection)
        .await?;
    if added.rows_affected() > 0 {
        let event = Event {
            actor,
            action: "user_group.add_member",
            scope: Kind::User.table(),
            target: &name,
            changes: json!({ "member": user.username }),
        };
        audit::record(connection, event).await?;
    }
    Ok(())
}

/// Takes a locked user out of a group and tells whether they were in it.
pub async fn leave(connection: &mut PgConnection, actor: Option<(Uuid, &str)>, id: Uuid, user: &User) -> Result<bool, ApiError> {
    let name = Kind::User.lock(connection, id, "FOR SHARE").await?;
    let removed = sqlx::query("DELETE FROM user_group_members WHERE user_group_id = $1 AND user_id = $2")
        .bind(id)
        .bind(user.id)
        .execute(&mut *connection)
        .await?;
    if removed.rows_affected() == 0 {
        return Ok(false);
    }
    let event = Event {
        actor,
        action: "user_group.remove_member",
        scope: Kind::User.table(),
        target: &name,
        changes: json!({ "member": user.username }),
    };
    audit::record(connection, event).await?;
    Ok(true)
}

pub async fn remove_member(admin: Admin, State(pool): State<PgPool>, Path((id, user)): Path<(Uuid, Uuid)>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let user = accounts::lock_user(&mut transaction, user).await?;
    if !leave(&mut transaction, admin.actor(), id, &user).await? {
        return Err(ApiError::NotFound);
    }
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// Rights

/// Everyone with a right in this group.
pub async fn rights(_: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let holders: Vec<(Uuid, String, Vec<String>)> = sqlx::query_as(
        "SELECT u.id, u.username, array_agg(r.name ORDER BY r.name) FROM admin_rights r JOIN users u ON u.id = r.user_id \
         WHERE r.user_group_id = $1 GROUP BY u.id ORDER BY u.username",
    )
    .bind(id)
    .fetch_all(&pool)
    .await?;
    let items: Vec<Value> = holders
        .iter()
        .map(|(id, username, rights)| json!({ "user_id": id, "username": username, "rights": rights }))
        .collect();
    Ok(Json(json!({ "items": items })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewRights {
    rights: Vec<Right>,
}

/// Replaces the rights of one account in one group. An empty list removes them.
pub async fn set_rights(
    admin: Admin,
    State(pool): State<PgPool>,
    Path((id, user)): Path<(Uuid, Uuid)>,
    Input(input): Input<NewRights>,
) -> Result<StatusCode, ApiError> {
    let mut wanted: Vec<_> = input.rights.iter().map(|right| right.name()).collect();
    wanted.sort_unstable();
    wanted.dedup();

    let mut transaction = pool.begin().await?;
    let user = accounts::lock_user(&mut transaction, user).await?;
    let group = Kind::User.lock(&mut transaction, id, "FOR SHARE").await?;
    let mut before: Vec<String> = sqlx::query_scalar("DELETE FROM admin_rights WHERE user_id = $1 AND user_group_id = $2 RETURNING name")
        .bind(user.id)
        .bind(id)
        .fetch_all(&mut *transaction)
        .await?;
    before.sort_unstable();
    sqlx::query("INSERT INTO admin_rights (user_id, user_group_id, name) SELECT $1, $2, unnest($3::text[])")
        .bind(user.id)
        .bind(id)
        .bind(&wanted)
        .execute(&mut *transaction)
        .await?;
    if before != wanted {
        let changes = json!({ "user_group": group, "rights": { "from": before, "to": wanted } });
        Kind::User.record(&mut transaction, &admin, "user.rights", &user.username, changes).await?;
    }
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// Device groups

/// Device groups that an administrator may put a device into. `$1` is the group
/// administrator, or NULL for a global one. A group administrator gets only groups whose
/// every granted user group is theirs, so an assignment never shows a device to others.
const ASSIGNABLE_GROUPS: &str = "($1 IS NULL OR (EXISTS (SELECT FROM device_group_access a WHERE a.device_group_id = g.id) \
     AND NOT EXISTS (SELECT FROM device_group_access a WHERE a.device_group_id = g.id AND NOT EXISTS (\
     SELECT FROM admin_rights r WHERE r.user_id = $1 AND r.user_group_id = a.user_group_id AND r.name = 'assign_devices'))))";

/// The name of a group this administrator may assign devices to. The group and its grants
/// stay as they are until the transaction ends.
pub async fn assignable(connection: &mut PgConnection, staff: &Staff, id: Uuid) -> Result<String, ApiError> {
    let name = Kind::Device.lock(connection, id, "FOR SHARE").await?;
    if is_assignable(connection, staff, id).await? {
        Ok(name)
    } else {
        Err(ApiError::NotFound)
    }
}

/// Whether this administrator may assign devices to a group. Takes no lock.
pub async fn is_assignable(connection: &mut PgConnection, staff: &Staff, id: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT EXISTS (SELECT FROM device_groups g WHERE g.id = $2 AND {ASSIGNABLE_GROUPS})"
    )))
    .bind(staff.limit())
    .bind(id)
    .fetch_one(connection)
    .await
}

pub async fn device_groups(staff: Staff, State(pool): State<PgPool>, page: Page) -> Result<Json<Value>, ApiError> {
    let total: i64 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM device_groups g WHERE {ASSIGNABLE_GROUPS}")))
        .bind(staff.limit())
        .fetch_one(&pool)
        .await?;
    let groups: Vec<(Uuid, String, i64, Value)> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT g.id, g.name, (SELECT count(*) FROM devices WHERE device_group_id = g.id), \
         (SELECT coalesce(jsonb_agg(jsonb_build_object('id', u.id, 'name', u.name, 'control_role', \
          CASE WHEN r.id IS NOT NULL THEN jsonb_build_object('id', r.id, 'name', r.name) END) ORDER BY lower(u.name)), '[]') \
          FROM device_group_access a JOIN user_groups u ON u.id = a.user_group_id \
          LEFT JOIN control_roles r ON r.id = a.control_role_id WHERE a.device_group_id = g.id) \
         FROM device_groups g WHERE {ASSIGNABLE_GROUPS} ORDER BY lower(g.name) LIMIT $2 OFFSET $3"
    )))
    .bind(staff.limit())
    .bind(page.limit)
    .bind(page.offset)
    .fetch_all(&pool)
    .await?;
    let items: Vec<Value> = groups
        .iter()
        .map(|(id, name, devices, user_groups)| json!({ "id": id, "name": name, "devices": devices, "user_groups": user_groups }))
        .collect();
    Ok(Json(json!({ "total": total, "items": items })))
}

pub async fn create_device_group(admin: Admin, State(pool): State<PgPool>, Input(input): Input<NewGroup>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let name = valid_name(&input.name)?;
    let mut transaction = pool.begin().await?;
    let id = Kind::Device.insert(&mut transaction, name).await?;
    Kind::Device.record(&mut transaction, &admin, "device_group.create", name, json!({})).await?;
    transaction.commit().await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id, "name": name, "devices": 0, "user_groups": [] }))))
}

pub async fn rename_device_group(
    admin: Admin,
    State(pool): State<PgPool>,
    Path(id): Path<Uuid>,
    Input(input): Input<NewGroup>,
) -> Result<Json<Value>, ApiError> {
    let name = valid_name(&input.name)?;
    let mut transaction = pool.begin().await?;
    let before = Kind::Device.lock(&mut transaction, id, "FOR UPDATE").await?;
    if name != before {
        Kind::Device.rename(&mut transaction, id, name).await?;
        let changes = json!({ "name": { "from": before, "to": name } });
        Kind::Device.record(&mut transaction, &admin, "device_group.update", name, changes).await?;
    }
    transaction.commit().await?;
    Ok(Json(json!({ "id": id, "name": name })))
}

/// The devices stay and are seen by their owners only.
pub async fn delete_device_group(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    Kind::Device.delete(&admin, &pool, id, "device_group.delete").await
}

pub async fn grant(admin: Admin, State(pool): State<PgPool>, Path((id, user_group)): Path<(Uuid, Uuid)>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    // Waits for assignments that were checked against the present grants.
    let name = Kind::Device.lock(&mut transaction, id, "FOR UPDATE").await?;
    let user_group_name = Kind::User.lock(&mut transaction, user_group, "FOR SHARE").await?;
    let added = sqlx::query("INSERT INTO device_group_access (device_group_id, user_group_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(id)
        .bind(user_group)
        .execute(&mut *transaction)
        .await?;
    if added.rows_affected() > 0 {
        let changes = json!({ "user_group": user_group_name });
        Kind::Device.record(&mut transaction, &admin, "device_group.grant", &name, changes).await?;
    }
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleChange {
    /// Null lets the members see the devices without connecting. The field is required.
    #[serde(deserialize_with = "Option::deserialize")]
    control_role_id: Option<Uuid>,
}

/// Decides whether and how the members of a granted user group may connect to the devices.
pub async fn set_control_role(
    admin: Admin,
    State(pool): State<PgPool>,
    Path((id, user_group)): Path<(Uuid, Uuid)>,
    Input(input): Input<RoleChange>,
) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let name = Kind::Device.lock(&mut transaction, id, "FOR UPDATE").await?;
    let user_group_name = Kind::User.lock(&mut transaction, user_group, "FOR SHARE").await?;
    let role = match input.control_role_id {
        Some(role) => Some(control_roles::lock(&mut transaction, role).await?),
        None => None,
    };
    let (before_id, before): (Option<Uuid>, Option<String>) = sqlx::query_as(
        "SELECT r.id, r.name FROM device_group_access a LEFT JOIN control_roles r ON r.id = a.control_role_id \
         WHERE a.device_group_id = $1 AND a.user_group_id = $2",
    )
    .bind(id)
    .bind(user_group)
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or(ApiError::NotFound)?;
    if before_id != input.control_role_id {
        sqlx::query("UPDATE device_group_access SET control_role_id = $3 WHERE device_group_id = $1 AND user_group_id = $2")
            .bind(id)
            .bind(user_group)
            .bind(input.control_role_id)
            .execute(&mut *transaction)
            .await?;
        let changes = json!({ "user_group": user_group_name, "control_role": { "from": before, "to": role } });
        Kind::Device
            .record(&mut transaction, &admin, "device_group.control_role", &name, changes)
            .await?;
        transaction.commit().await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn withdraw(admin: Admin, State(pool): State<PgPool>, Path((id, user_group)): Path<(Uuid, Uuid)>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let name = Kind::Device.lock(&mut transaction, id, "FOR UPDATE").await?;
    let user_group_name = Kind::User.lock(&mut transaction, user_group, "FOR SHARE").await?;
    let removed = sqlx::query("DELETE FROM device_group_access WHERE device_group_id = $1 AND user_group_id = $2")
        .bind(id)
        .bind(user_group)
        .execute(&mut *transaction)
        .await?;
    if removed.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    let changes = json!({ "user_group": user_group_name });
    Kind::Device.record(&mut transaction, &admin, "device_group.withdraw", &name, changes).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
