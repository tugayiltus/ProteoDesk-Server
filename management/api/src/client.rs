//! The /api routes of the stock client. Their only definition is management/contracts/client-api.yaml.

use std::net::SocketAddr;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, FromRequestParts, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, header};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::accounts::{Factor, User};
use crate::devices;
use crate::directory::Access;
use crate::http::{ApiError, Page};
use crate::mail::Mailer;
use crate::providers;
use crate::second_factor::Keys;
use crate::sessions::{self, Elsewhere, Kind};

/// Compared for equality by the client. Change it to make clients send their details again.
const SYSINFO_VERSION: &str = "1";

/// The signed-in user of a native client.
pub struct Caller {
    pub user: User,
    token: String,
}

pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")
}

impl FromRequestParts<PgPool> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, pool: &PgPool) -> Result<Self, ApiError> {
        let token = bearer(&parts.headers).ok_or(sessions::SIGNED_OUT)?.to_owned();
        let user = sessions::find_user(pool, &token).await?;
        Ok(Self { user, token })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageQuery {
    current: u32,
    page_size: u32,
}

/// The client's `?current=&pageSize=` pair.
pub struct ClientPage(pub Page);

impl<S: Send + Sync> FromRequestParts<S> for ClientPage {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        const INVALID: ApiError = ApiError::BadRequest("current must be at least 1 and pageSize between 1 and 1000");
        let Ok(Query(PageQuery { current, page_size })) = Query::from_request_parts(parts, state).await else {
            return Err(INVALID);
        };
        Page::new(current, page_size).map(Self).ok_or(INVALID)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct DeviceInfo {
    pub name: String,
    pub os: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Login {
    #[serde(rename = "type", default)]
    step: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    /// The reference of the further step, then its code: by email or of the app.
    #[serde(default)]
    secret: String,
    #[serde(default)]
    verification_code: String,
    #[serde(default)]
    tfa_code: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    uuid: String,
    #[serde(default)]
    device_info: DeviceInfo,
}

/// How the client marks its second request, whatever the kind of the code is.
const FURTHER_STEP: &str = "email_code";

pub fn view(user: &User) -> Value {
    json!({ "name": user.username, "display_name": user.display_name, "status": 1, "is_admin": user.is_admin })
}

/// The providers in the form that the client expects. It signs in with a password without asking.
pub async fn login_options(State(pool): State<PgPool>) -> Result<Json<Vec<String>>, ApiError> {
    let names = providers::names(&pool).await?;
    Ok(Json(names.iter().map(|name| format!("oidc/{name}")).collect()))
}

/// The client sends JSON as text/plain, so the body is parsed whatever its type is.
pub async fn login(
    State(pool): State<PgPool>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    keys: Keys,
    mailer: Mailer,
    access: Access,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let Ok(login) = serde_json::from_slice::<Login>(&body) else {
        return Err(sessions::refused());
    };
    let (mut transaction, user) = if login.step == FURTHER_STEP {
        let code = if login.tfa_code.is_empty() {
            &login.verification_code
        } else {
            &login.tfa_code
        };
        sessions::finish_step(&pool, &keys, Kind::Client.name(), &login.secret, code).await?
    } else {
        let user = sessions::check_password(&pool, &access, address, &login.username, login.password).await?;
        if let Some(factor) = user.factor() {
            let reference = sessions::begin_step(&pool, &mailer, &user, factor, Kind::Client.name()).await?;
            let by = match factor {
                Factor::App => "tfa_check",
                Factor::Email => "email_check",
            };
            return Ok(Json(json!({ "type": "email_check", "tfa_type": by, "secret": reference, "user": view(&user) })));
        }
        sessions::refuse_without_factor(&pool, &user).await?;
        (pool.begin().await?, user)
    };
    let token = sessions::open(&mut transaction, &user, Kind::Client, Elsewhere::default()).await?;
    devices::add(&mut transaction, &user, &login.id, &login.uuid, &login.device_info.name, &login.device_info.os).await?;
    transaction.commit().await?;
    Ok(Json(json!({ "type": "access_token", "access_token": token, "user": view(&user) })))
}

pub async fn current_user(caller: Caller) -> Json<Value> {
    Json(view(&caller.user))
}

/// The reply must have an empty body.
pub async fn logout(caller: Caller, State(pool): State<PgPool>) -> Result<(), ApiError> {
    sessions::end(&pool, &caller.user, &caller.token).await
}

/// The caller, and members of the groups that let their members see each other.
pub async fn users(caller: Caller, State(pool): State<PgPool>, ClientPage(page): ClientPage) -> Result<Json<Value>, ApiError> {
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM visible_users WHERE viewer_id = $1")
        .bind(caller.user.id)
        .fetch_one(&pool)
        .await?;
    let users: Vec<User> =
        sqlx::query_as("SELECT u.* FROM visible_users v JOIN users u ON u.id = v.user_id WHERE v.viewer_id = $1 ORDER BY u.username LIMIT $2 OFFSET $3")
            .bind(caller.user.id)
            .bind(page.limit)
            .bind(page.offset)
            .fetch_all(&pool)
            .await?;
    Ok(Json(json!({ "total": total, "data": users.iter().map(view).collect::<Vec<_>>() })))
}

/// Device groups granted to a user group of the caller.
pub async fn device_groups(caller: Caller, State(pool): State<PgPool>, ClientPage(page): ClientPage) -> Result<Json<Value>, ApiError> {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT g.name FROM device_groups g WHERE g.id IN (SELECT a.device_group_id FROM device_group_access a \
         JOIN user_group_members m ON m.user_group_id = a.user_group_id WHERE m.user_id = $1) ORDER BY lower(g.name)",
    )
    .bind(caller.user.id)
    .fetch_all(&pool)
    .await?;
    let start = usize::try_from(page.offset).unwrap_or(usize::MAX);
    let size = usize::try_from(page.limit).unwrap_or(usize::MAX);
    let data: Vec<Value> = names.iter().skip(start).take(size).map(|name| json!({ "name": name })).collect();
    Ok(Json(json!({ "total": names.len(), "data": data })))
}

pub async fn sysinfo_version() -> &'static str {
    SYSINFO_VERSION
}
