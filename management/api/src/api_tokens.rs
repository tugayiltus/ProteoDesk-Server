//! API tokens for scripts and machines: created by a global administrator, limited to
//! scopes and a time, and stored only as hashes. They never work as a sign-in.

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::printable_name;
use crate::audit::{self, Event};
use crate::client::bearer;
use crate::http::{ApiError, Input, Page};
use crate::secrets;
use crate::sessions::Admin;

const MAX_DAYS: i32 = 365;
const INVALID_TOKEN: ApiError = ApiError::Unauthorized("The API token is wrong, expired or revoked");

#[derive(Clone, Copy, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Enroll,
    Assign,
    AddressBooks,
}

impl Scope {
    fn name(self) -> &'static str {
        match self {
            Self::Enroll => "enroll",
            Self::Assign => "assign",
            Self::AddressBooks => "address_books",
        }
    }
}

/// A valid API token of a request.
#[derive(FromRow)]
pub struct ApiToken {
    pub id: Uuid,
    pub name: String,
    pub user_id: Uuid,
    username: String,
    scopes: Vec<String>,
}

impl ApiToken {
    pub fn actor(&self) -> Option<(Uuid, &str)> {
        Some((self.user_id, &self.username))
    }

    pub fn require(&self, scope: Scope) -> Result<(), ApiError> {
        if self.scopes.iter().any(|held| held == scope.name()) {
            return Ok(());
        }
        Err(ApiError::Forbidden("This API token does not have the scope for this action"))
    }
}

impl FromRequestParts<PgPool> for ApiToken {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, pool: &PgPool) -> Result<Self, ApiError> {
        let secret = bearer(&parts.headers).ok_or(INVALID_TOKEN)?;
        sqlx::query_as(
            "UPDATE api_tokens t SET last_used_at = now() FROM users u \
             WHERE t.token_hash = $1 AND t.revoked_at IS NULL AND t.expires_at > now() \
             AND u.id = t.user_id AND u.is_admin AND u.disabled_at IS NULL AND u.absent_since IS NULL \
             RETURNING t.id, t.name, t.user_id, t.scopes, u.username",
        )
        .bind(secrets::digest(secret))
        .fetch_optional(pool)
        .await?
        .ok_or(INVALID_TOKEN)
    }
}

#[derive(FromRow, Serialize)]
struct Row {
    id: Uuid,
    name: String,
    scopes: Vec<String>,
    created_by: String,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    last_used_at: Option<OffsetDateTime>,
    state: String,
}

const ROW: &str = "SELECT t.id, t.name, t.scopes, t.created_at, t.expires_at, t.last_used_at, u.username AS created_by, \
     CASE WHEN t.revoked_at IS NOT NULL THEN 'revoked' WHEN t.expires_at <= now() THEN 'expired' \
     WHEN NOT u.is_admin OR u.disabled_at IS NOT NULL OR u.absent_since IS NOT NULL THEN 'suspended' ELSE 'active' END AS state \
     FROM api_tokens t JOIN users u ON u.id = t.user_id";

pub async fn list(_: Admin, State(pool): State<PgPool>, page: Page) -> Result<Json<Value>, ApiError> {
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM api_tokens").fetch_one(&pool).await?;
    let items: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!("{ROW} ORDER BY t.created_at DESC, t.id LIMIT $1 OFFSET $2")))
        .bind(page.limit)
        .bind(page.offset)
        .fetch_all(&pool)
        .await?;
    Ok(Json(json!({ "total": total, "items": items })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewToken {
    name: String,
    scopes: BTreeSet<Scope>,
    days: i32,
}

/// The only reply that contains the token.
pub async fn create(admin: Admin, State(pool): State<PgPool>, Input(input): Input<NewToken>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let name = printable_name(&input.name).ok_or(ApiError::BadRequest("The name is empty or cannot be stored"))?;
    if input.scopes.is_empty() {
        return Err(ApiError::BadRequest("Choose at least one scope"));
    }
    if !(1..=MAX_DAYS).contains(&input.days) {
        return Err(ApiError::BadRequest("A token is valid for 1 to 365 days"));
    }
    let scopes: Vec<&str> = input.scopes.into_iter().map(Scope::name).collect();
    let (id, secret) = (Uuid::new_v4(), secrets::new_token()?);
    let mut transaction = pool.begin().await?;
    sqlx::query("INSERT INTO api_tokens (id, name, token_hash, user_id, scopes, expires_at) VALUES ($1, $2, $3, $4, $5, now() + make_interval(days => $6))")
        .bind(id)
        .bind(name)
        .bind(secrets::digest(&secret))
        .bind(admin.user().id)
        .bind(&scopes)
        .bind(input.days)
        .execute(&mut *transaction)
        .await?;
    let event = Event {
        actor: admin.actor(),
        action: "token.create",
        scope: "tokens",
        target: name,
        changes: json!({ "token_id": id, "scopes": scopes, "days": input.days }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id, "name": name, "scopes": scopes, "token": secret }))))
}

/// Works at once and can be repeated. The entry stays in the list.
pub async fn revoke(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let (name, revoked): (String, bool) = sqlx::query_as("SELECT name, revoked_at IS NOT NULL FROM api_tokens WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ApiError::NotFound)?;
    if !revoked {
        sqlx::query("UPDATE api_tokens SET revoked_at = now() WHERE id = $1")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        let event = Event {
            actor: admin.actor(),
            action: "token.revoke",
            scope: "tokens",
            target: &name,
            changes: json!({ "token_id": id }),
        };
        audit::record(&mut transaction, event).await?;
        transaction.commit().await?;
    }
    Ok(StatusCode::NO_CONTENT)
}
