//! First administrator, invitations and account management.

use anyhow::{Context, bail};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{AssertSqlSafe, FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::audit::{self, Event, REDACTED};
use crate::groups::{self, Right, member_rights};
use crate::http::{ApiError, Input, Page};
use crate::second_factor;
use crate::secrets;
use crate::sessions::{Admin, Staff};

const SETUP_CODE_HOURS: i32 = 24;
const INVITE_HOURS: i32 = 72;
const RECOVERY_HOURS: i32 = 1;
const MAX_NAME_CHARS: usize = 128;
const MIN_PASSWORD_CHARS: usize = 12;
const MAX_PASSWORD_BYTES: usize = 1024;
pub const INVALID_CODE: ApiError = ApiError::Forbidden("The code is wrong, expired or already used");
const EXTERNAL: ApiError = ApiError::Conflict("This account signs in at a provider");
pub const LAST_LOCAL_ADMIN: ApiError = ApiError::Conflict("One active global administrator must keep a password");
const NAME_TAKEN: ApiError = ApiError::Conflict("This user name already exists");

#[derive(FromRow)]
pub struct User {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
    pub password_hash: Option<String>,
    pub is_admin: bool,
    pub disabled_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    /// When the second factor was set up. Without one the password is enough.
    pub totp_since: Option<OffsetDateTime>,
    pub totp_step: i64,
    /// The verified address.
    pub email: Option<String>,
    /// The provider where the account signs in, and its name for the person. Such an account has no password.
    pub provider_id: Option<Uuid>,
    pub subject: Option<String>,
}

/// Where the code of the further step comes from.
#[derive(Clone, Copy, PartialEq)]
pub enum Factor {
    App,
    Email,
}

impl User {
    /// The second factor that a sign-in asks for. The app comes before the email.
    pub fn factor(&self) -> Option<Factor> {
        if self.totp_since.is_some() {
            Some(Factor::App)
        } else {
            self.email.as_ref().map(|_| Factor::Email)
        }
    }
}

impl Factor {
    pub fn name(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Email => "email",
        }
    }
}

/// The public form of an account. Never includes the password hash.
pub fn view(user: &User) -> Value {
    json!({
        "id": user.id,
        "username": user.username,
        "display_name": user.display_name,
        "is_admin": user.is_admin,
        "disabled": user.disabled_at.is_some(),
        "invited": user.password_hash.is_none() && user.provider_id.is_none(),
        "external": user.provider_id.is_some(),
        "second_factor": user.factor().is_some(),
        "created_at": user.created_at.format(&Rfc3339).ok(),
    })
}

pub fn valid_username(input: &str) -> Result<String, ApiError> {
    let name = input.to_lowercase();
    let allowed = |c: char| c.is_ascii_alphanumeric() || "._@-".contains(c);
    if name.is_empty() || name.len() > MAX_NAME_CHARS || !name.chars().all(allowed) {
        return Err(ApiError::BadRequest(
            "The user name may use letters, digits and . _ @ - and at most 128 characters",
        ));
    }
    Ok(name)
}

/// A trimmed name that is not empty, not too long and has no control characters.
pub fn printable_name(input: &str) -> Option<&str> {
    let name = input.trim();
    (!name.is_empty() && name.chars().count() <= MAX_NAME_CHARS && !name.chars().any(char::is_control)).then_some(name)
}

fn valid_display_name(input: &str) -> Result<&str, ApiError> {
    printable_name(input).ok_or(ApiError::BadRequest("The display name must have 1 to 128 characters"))
}

fn valid_password(password: String) -> Result<String, ApiError> {
    if password.chars().count() < MIN_PASSWORD_CHARS || password.len() > MAX_PASSWORD_BYTES {
        return Err(ApiError::BadRequest("The password must have at least 12 characters"));
    }
    Ok(password)
}

// One-time codes

async fn admin_exists(connection: &mut PgConnection) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM users WHERE is_admin)")
        .fetch_one(connection)
        .await
}

/// Creates the code for the first administrator and makes earlier setup codes useless.
pub async fn issue_setup_code(pool: &PgPool) -> anyhow::Result<String> {
    let mut transaction = pool.begin().await?;
    if admin_exists(&mut transaction).await? {
        bail!("an administrator already exists");
    }
    let code = issue_code(&mut transaction, None, SETUP_CODE_HOURS).await?;
    transaction.commit().await?;
    Ok(code)
}

/// Creates a code that gives an existing global administrator a new password. Only
/// someone with a shell on the server can ask for it. Until it is used, nothing changes.
pub async fn issue_recovery_code(pool: &PgPool, username: &str) -> anyhow::Result<String> {
    let mut transaction = pool.begin().await?;
    let user: Option<(Uuid, String)> = sqlx::query_as("SELECT id, username FROM users WHERE username = lower($1) AND is_admin FOR UPDATE")
        .bind(username)
        .fetch_optional(&mut *transaction)
        .await?;
    let (id, username) = user.context("there is no global administrator with this user name")?;
    let code = issue_code(&mut transaction, Some(id), RECOVERY_HOURS).await?;
    sqlx::query("UPDATE one_time_codes SET recovery = true WHERE user_id = $1")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    let event = Event {
        actor: None,
        action: "user.recovery_code",
        scope: "users",
        target: &username,
        changes: json!({ "recovery_code": REDACTED }),
    };
    audit::record_own(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(code)
}

async fn issue_code(connection: &mut PgConnection, user: Option<Uuid>, hours: i32) -> anyhow::Result<String> {
    let code = secrets::new_token()?;
    sqlx::query("DELETE FROM one_time_codes WHERE user_id IS NOT DISTINCT FROM $1")
        .bind(user)
        .execute(&mut *connection)
        .await?;
    sqlx::query("INSERT INTO one_time_codes (code_hash, user_id, expires_at) VALUES ($1, $2, now() + make_interval(hours => $3))")
        .bind(secrets::digest(&code))
        .bind(user)
        .bind(hours)
        .execute(connection)
        .await?;
    Ok(code)
}

/// Rejects a bad code before the expensive password hash. `use_code` decides.
async fn check_code(pool: &PgPool, code: &str, for_setup: bool) -> Result<(), ApiError> {
    let valid: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM one_time_codes WHERE code_hash = $1 AND (user_id IS NULL) = $2 AND provider_id IS NULL AND used_at IS NULL AND expires_at > now())",
    )
    .bind(secrets::digest(code))
    .bind(for_setup)
    .fetch_one(pool)
    .await?;
    if valid { Ok(()) } else { Err(INVALID_CODE) }
}

/// Uses up a code. Returns its user, or `None` for a setup code, and whether it is for recovery.
/// The row lock lets only one of several parallel requests succeed.
async fn use_code(connection: &mut PgConnection, code: &str, for_setup: bool) -> Result<(Option<Uuid>, bool), ApiError> {
    sqlx::query_as(
        "UPDATE one_time_codes SET used_at = now() \
         WHERE code_hash = $1 AND (user_id IS NULL) = $2 AND provider_id IS NULL AND used_at IS NULL AND expires_at > now() RETURNING user_id, recovery",
    )
    .bind(secrets::digest(code))
    .bind(for_setup)
    .fetch_optional(connection)
    .await?
    .ok_or(INVALID_CODE)
}

// First administrator

pub async fn setup_status(State(pool): State<PgPool>) -> Result<Json<Value>, ApiError> {
    let mut connection = pool.acquire().await?;
    Ok(Json(json!({ "required": !admin_exists(&mut connection).await? })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    code: String,
    username: String,
    password: String,
}

pub async fn set_up(State(pool): State<PgPool>, Input(input): Input<Setup>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let username = valid_username(&input.username)?;
    let password = valid_password(input.password)?;
    check_code(&pool, &input.code, true).await?;
    let hash = secrets::hash_password(password).await?;

    let mut transaction = pool.begin().await?;
    use_code(&mut transaction, &input.code, true).await?;
    if admin_exists(&mut transaction).await? {
        return Err(INVALID_CODE);
    }
    let user = insert_user(&mut transaction, &username, &username, Some(hash), true).await?;
    let event = Event {
        actor: Some((user.id, &user.username)),
        action: "setup.complete",
        scope: "setup",
        target: &user.username,
        changes: json!({ "is_admin": true, "password": REDACTED }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok((StatusCode::CREATED, Json(view(&user))))
}

async fn insert_user(connection: &mut PgConnection, username: &str, display_name: &str, hash: Option<String>, is_admin: bool) -> Result<User, ApiError> {
    sqlx::query_as(
        "INSERT INTO users (id, username, display_name, password_hash, is_admin) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (username) DO NOTHING RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(username)
    .bind(display_name)
    .bind(hash)
    .bind(is_admin)
    .fetch_optional(connection)
    .await?
    .ok_or(NAME_TAKEN)
}

// Account management

/// Members of the user groups where administrator `$1` has one of the rights `$2`.
/// NULL stands for a global administrator, who reaches every account.
const IN_SCOPE: &str = "($1 IS NULL OR u.id IN (SELECT m.user_id FROM user_group_members m \
     JOIN admin_rights r ON r.user_group_id = m.user_group_id WHERE r.user_id = $1 AND r.name = ANY($2)))";

/// Accounts with a group whose members the administrator $1 does not manage. `right` is the parameter with the name of that right.
fn in_other_group(right: &str) -> String {
    format!(
        "EXISTS (SELECT FROM user_group_members m WHERE m.user_id = u.id AND NOT EXISTS (\
         SELECT FROM admin_rights r WHERE r.user_id = $1 AND r.user_group_id = m.user_group_id AND r.name = {right}))"
    )
}

/// Accounts whose name the viewer `$1` may know, with the rights `$2` of `member_rights`. NULL stands for a global administrator.
pub fn in_view() -> String {
    format!("({IN_SCOPE} OR u.id IN (SELECT user_id FROM visible_users WHERE viewer_id = $1))")
}

/// Finds an account by its exact user name, if `viewer` can see it. NULL stands for a global administrator.
pub async fn visible(connection: &mut PgConnection, viewer: Option<Uuid>, username: &str) -> sqlx::Result<Option<(Uuid, String)>> {
    sqlx::query_as(AssertSqlSafe(format!(
        "SELECT u.id, u.username FROM users u WHERE u.username = $3 AND {} FOR KEY SHARE OF u",
        in_view()
    )))
    .bind(viewer)
    .bind(member_rights())
    .bind(username.trim().to_lowercase())
    .fetch_optional(connection)
    .await
}

/// Accounts with any administrative power. Only global administrators manage them.
pub const IS_STAFF: &str = "(u.is_admin OR EXISTS (SELECT FROM admin_rights WHERE user_id = u.id))";

#[derive(FromRow)]
struct ListedUser {
    #[sqlx(flatten)]
    user: User,
    manageable: bool,
}

#[derive(Deserialize)]
pub struct UserFilter {
    username: Option<String>,
}

pub async fn list(staff: Staff, State(pool): State<PgPool>, page: Page, Query(filter): Query<UserFilter>) -> Result<Json<Value>, ApiError> {
    let username = filter.username.map(|name| name.trim().to_lowercase());
    let total: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT count(*) FROM users u WHERE {IN_SCOPE} AND ($3 IS NULL OR u.username = $3)"
    )))
    .bind(staff.limit())
    .bind(member_rights())
    .bind(&username)
    .fetch_one(&pool)
    .await?;
    let users: Vec<ListedUser> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT u.*, $1 IS NULL OR (NOT {IS_STAFF} AND EXISTS (SELECT FROM user_group_members m \
         JOIN admin_rights r ON r.user_group_id = m.user_group_id WHERE m.user_id = u.id AND r.user_id = $1 AND r.name = $5) AND NOT {}) AS manageable \
         FROM users u WHERE {IN_SCOPE} AND ($6 IS NULL OR u.username = $6) ORDER BY u.username LIMIT $3 OFFSET $4",
        in_other_group("$5")
    )))
    .bind(staff.limit())
    .bind(member_rights())
    .bind(page.limit)
    .bind(page.offset)
    .bind(Right::ManageMembers.name())
    .bind(&username)
    .fetch_all(&pool)
    .await?;
    let items: Vec<Value> = users
        .iter()
        .map(|listed| {
            let mut item = view(&listed.user);
            item["manageable"] = listed.manageable.into();
            item
        })
        .collect();
    Ok(Json(json!({ "total": total, "items": items })))
}

/// Locks an account that this administrator may manage. An account outside their groups
/// looks like one that does not exist, and one that is also in another group is not theirs to change.
async fn lock_managed(connection: &mut PgConnection, staff: &Staff, id: Uuid) -> Result<User, ApiError> {
    let user = lock_user(connection, id).await?;
    let (in_scope, is_staff, is_shared): (bool, bool, bool) = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {IN_SCOPE}, {IS_STAFF}, {} FROM users u WHERE u.id = $3",
        in_other_group("ANY($2)")
    )))
    .bind(staff.limit())
    .bind([Right::ManageMembers.name()])
    .bind(id)
    .fetch_one(connection)
    .await?;
    if !in_scope {
        return Err(ApiError::NotFound);
    }
    if staff.limit().is_some() && is_staff {
        return Err(ApiError::Forbidden("Only a global administrator can change an administrator"));
    }
    if staff.limit().is_some() && is_shared {
        return Err(ApiError::Forbidden("This account is also in a group that you do not manage"));
    }
    Ok(user)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewUser {
    username: String,
    display_name: Option<String>,
    /// Without a password the account is invited and the reply has a one-time code.
    password: Option<String>,
    #[serde(default)]
    is_admin: bool,
    /// Group administrators must name a group whose members they manage.
    user_group_id: Option<Uuid>,
}

pub async fn create(staff: Staff, State(pool): State<PgPool>, Input(input): Input<NewUser>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let username = valid_username(&input.username)?;
    let display_name = input.display_name.as_deref().map_or(Ok(username.as_str()), valid_display_name)?;
    let hash = match input.password {
        Some(password) => Some(secrets::hash_password(valid_password(password)?).await?),
        None => None,
    };

    let mut transaction = pool.begin().await?;
    if staff.limit().is_some() {
        let in_scope = match input.user_group_id {
            Some(group) => staff.has(&mut transaction, group, &[Right::ManageMembers.name()]).await?,
            None => false,
        };
        if input.is_admin || !in_scope {
            return Err(ApiError::Forbidden("You can only add ordinary accounts to a group you manage"));
        }
    }
    let user = insert_user(&mut transaction, &username, display_name, hash, input.is_admin).await?;
    let mut reply = view(&user);
    let mut changes = json!({ "display_name": user.display_name, "is_admin": user.is_admin });
    if user.password_hash.is_some() {
        changes["password"] = REDACTED.into();
    } else {
        changes["invite_code"] = REDACTED.into();
        reply["invite_code"] = issue_code(&mut transaction, Some(user.id), INVITE_HOURS).await?.into();
    }
    audit::record(
        &mut transaction,
        Event {
            actor: staff.actor(),
            action: "user.create",
            scope: "users",
            target: &user.username,
            changes,
        },
    )
    .await?;
    if let Some(group) = input.user_group_id {
        groups::join(&mut transaction, staff.actor(), group, &user).await?;
    }
    transaction.commit().await?;
    Ok((StatusCode::CREATED, Json(reply)))
}

/// Replaces the invitation of an account that has no password yet.
pub async fn invite_again(staff: Staff, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let mut transaction = pool.begin().await?;
    let user = lock_managed(&mut transaction, &staff, id).await?;
    if user.password_hash.is_some() {
        return Err(ApiError::Conflict("This account already has a password"));
    }
    if user.provider_id.is_some() {
        return Err(EXTERNAL);
    }
    // Whoever holds the code can become this account and use its devices and address books.
    let covered: bool = sqlx::query_scalar(
        "SELECT $1 IS NULL OR NOT EXISTS (SELECT FROM devices WHERE owner_id = $2) \
         AND NOT EXISTS (SELECT FROM address_books WHERE owner_id = $2) \
         AND NOT EXISTS (SELECT FROM address_book_shares WHERE user_id = $2)",
    )
    .bind(staff.limit())
    .bind(user.id)
    .fetch_one(&mut *transaction)
    .await?;
    if !covered {
        return Err(ApiError::Forbidden("This account already has access that you do not manage"));
    }
    let code = issue_code(&mut transaction, Some(user.id), INVITE_HOURS).await?;
    let event = Event {
        actor: staff.actor(),
        action: "user.invite",
        scope: "users",
        target: &user.username,
        changes: json!({ "invite_code": REDACTED }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(Json(json!({ "invite_code": code })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    provider_id: Uuid,
}

/// Invites the owner of an account to sign in at a provider from now on. Until then nothing changes.
pub async fn invite_to_provider(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>, Input(input): Input<Binding>) -> Result<Json<Value>, ApiError> {
    let mut transaction = pool.begin().await?;
    lock_admins(&mut transaction).await?;
    let user = lock_user(&mut transaction, id).await?;
    if user.provider_id.is_some() {
        return Err(EXTERNAL);
    }
    if user.is_admin && !local_admin_left(&mut transaction, id).await? {
        return Err(LAST_LOCAL_ADMIN);
    }
    let provider: String = sqlx::query_scalar("SELECT name FROM identity_providers WHERE id = $1 FOR KEY SHARE")
        .bind(input.provider_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ApiError::NotFound)?;
    let code = issue_code(&mut transaction, Some(id), INVITE_HOURS).await?;
    sqlx::query("UPDATE one_time_codes SET provider_id = $2 WHERE user_id = $1")
        .bind(id)
        .bind(input.provider_id)
        .execute(&mut *transaction)
        .await?;
    let event = Event {
        actor: admin.actor(),
        action: "user.invite",
        scope: "users",
        target: &user.username,
        changes: json!({ "provider": provider, "invite_code": REDACTED }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(Json(json!({ "invite_code": code })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InviteCode {
    code: String,
}

/// Where an invitation leads: to a provider, or to a new password.
pub async fn look_at_invite(State(pool): State<PgPool>, Input(input): Input<InviteCode>) -> Result<Json<Value>, ApiError> {
    let (provider, directory): (Option<String>, bool) = sqlx::query_as(
        "SELECT p.name, p.id IS NOT NULL AND p.issuer IS NULL FROM one_time_codes c LEFT JOIN identity_providers p ON p.id = c.provider_id \
         WHERE c.code_hash = $1 AND c.user_id IS NOT NULL AND c.used_at IS NULL AND c.expires_at > now()",
    )
    .bind(secrets::digest(&input.code))
    .fetch_optional(&pool)
    .await?
    .ok_or(INVALID_CODE)?;
    Ok(Json(json!({ "provider": provider, "directory": directory })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invite {
    code: String,
    password: String,
}

pub async fn accept_invite(State(pool): State<PgPool>, Input(input): Input<Invite>) -> Result<StatusCode, ApiError> {
    let password = valid_password(input.password)?;
    check_code(&pool, &input.code, false).await?;
    let hash = secrets::hash_password(password).await?;

    let mut transaction = pool.begin().await?;
    let (id, recovery) = use_code(&mut transaction, &input.code, false).await?;
    let user: User = sqlx::query_as(
        "UPDATE users SET password_hash = $2, disabled_at = NULL, provider_id = NULL, subject = NULL, absent_since = NULL \
         WHERE id = $1 AND ($3 OR password_hash IS NULL AND provider_id IS NULL AND disabled_at IS NULL) RETURNING *",
    )
    .bind(id)
    .bind(hash)
    .bind(recovery)
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or(INVALID_CODE)?;
    if recovery {
        second_factor::clear(&mut transaction, user.id).await?;
        revoke_sessions(&mut transaction, user.id, None).await?;
    }
    let event = Event {
        actor: Some((user.id, &user.username)),
        action: if recovery { "user.recover" } else { "user.activate" },
        scope: "users",
        target: &user.username,
        changes: json!({ "password": REDACTED }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Locks all global administrators in one order, so two of them cannot disable each other.
pub async fn lock_admins(connection: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query("SELECT id FROM users WHERE is_admin ORDER BY id FOR UPDATE")
        .execute(connection)
        .await?;
    Ok(())
}

/// Every change to an account, its groups or its rights takes this lock first.
pub async fn lock_user(connection: &mut PgConnection, id: Uuid) -> Result<User, ApiError> {
    sqlx::query_as("SELECT * FROM users WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(connection)
        .await?
        .ok_or(ApiError::NotFound)
}

/// Whether another global administrator can sign in without any provider. The caller has locked the administrators.
pub async fn local_admin_left(connection: &mut PgConnection, without: Uuid) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM users WHERE is_admin AND disabled_at IS NULL AND password_hash IS NOT NULL AND id <> $1)")
        .bind(without)
        .fetch_one(connection)
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserChange {
    display_name: Option<String>,
    disabled: Option<bool>,
}

pub async fn update(staff: Staff, State(pool): State<PgPool>, Path(id): Path<Uuid>, Input(input): Input<UserChange>) -> Result<Json<Value>, ApiError> {
    let mut transaction = pool.begin().await?;
    lock_admins(&mut transaction).await?;
    let before = lock_managed(&mut transaction, &staff, id).await?;
    let display_name = input.display_name.as_deref().map_or(Ok(before.display_name.as_str()), valid_display_name)?;
    let was_disabled = before.disabled_at.is_some();
    let disabled = input.disabled.unwrap_or(was_disabled);

    let after: User =
        sqlx::query_as("UPDATE users SET display_name = $2, disabled_at = CASE WHEN $3 THEN coalesce(disabled_at, now()) END WHERE id = $1 RETURNING *")
            .bind(id)
            .bind(display_name)
            .bind(disabled)
            .fetch_one(&mut *transaction)
            .await?;
    let mut changes = Map::new();
    if after.display_name != before.display_name {
        changes.insert("display_name".into(), json!({ "from": before.display_name, "to": after.display_name }));
    }
    if disabled != was_disabled {
        changes.insert("disabled".into(), json!({ "from": was_disabled, "to": disabled }));
    }
    if disabled && !was_disabled {
        if !local_admin_left(&mut transaction, id).await? {
            return Err(ApiError::Conflict("The last active administrator with a password cannot be disabled"));
        }
        revoke_sessions(&mut transaction, id, None).await?;
    }
    if !changes.is_empty() {
        let event = Event {
            actor: staff.actor(),
            action: "user.update",
            scope: "users",
            target: &after.username,
            changes: changes.into(),
        };
        audit::record(&mut transaction, event).await?;
    }
    transaction.commit().await?;
    Ok(Json(view(&after)))
}

/// Forced sign-out: ends console and client sessions of one user.
pub async fn end_sessions(staff: Staff, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let user = lock_managed(&mut transaction, &staff, id).await?;
    let ended = revoke_sessions(&mut transaction, id, None).await?;
    let event = Event {
        actor: staff.actor(),
        action: "user.sign_out",
        scope: "sessions",
        target: &user.username,
        changes: json!({ "ended": ended }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Ends the sessions of an account, and sign-ins that still wait for a code or a confirmation. The session with the hash `keep` stays.
pub async fn revoke_sessions(connection: &mut PgConnection, user: Uuid, keep: Option<&[u8]>) -> sqlx::Result<u64> {
    for statement in ["DELETE FROM sign_in_steps WHERE user_id = $1", "DELETE FROM sign_in_flows WHERE user_id = $1"] {
        sqlx::query(statement).bind(user).execute(&mut *connection).await?;
    }
    let result = sqlx::query("UPDATE sessions SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL AND token_hash IS DISTINCT FROM $2")
        .bind(user)
        .bind(keep)
        .execute(connection)
        .await?;
    Ok(result.rows_affected())
}
