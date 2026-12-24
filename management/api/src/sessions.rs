//! Password checks and opaque, revocable sessions for the console and native clients.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use axum::Json;
use axum::extract::{ConnectInfo, FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{AppendHeaders, IntoResponse};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::accounts::{self, User};
use crate::audit::{self, Event};
use crate::http::{ApiError, Input};
use crate::secrets;

/// The `__Host-` prefix makes browsers refuse the cookie without `Secure` and `Path=/`.
const COOKIE: &str = "__Host-proteodesk_session";
const CSRF_HEADER: &str = "x-csrf-token";
const CONSOLE_SECONDS: i32 = 12 * 60 * 60;
/// A native client keeps its sign-in across restarts.
const CLIENT_SECONDS: i32 = 30 * 24 * 60 * 60;
pub const SIGNED_OUT: ApiError = ApiError::Unauthorized("Sign in to continue");

/// Failed attempts allowed for one user name from one address in the window.
const MAX_FAILURES: i64 = 10;
const IPV6_NETWORK: u128 = u128::MAX << 64;
const FAILURE_WINDOW_SECONDS: i32 = 15 * 60;

/// A token of one kind is refused where the other kind is expected.
#[derive(Clone, Copy)]
pub enum Kind {
    Console,
    Client,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Console => "console",
            Self::Client => "client",
        }
    }

    fn seconds(self) -> i32 {
        match self {
            Self::Console => CONSOLE_SECONDS,
            Self::Client => CLIENT_SECONDS,
        }
    }
}

/// The enabled user of an active session.
pub async fn find_user(pool: &PgPool, token: &str, kind: Kind) -> Result<User, ApiError> {
    sqlx::query_as(
        "SELECT u.* FROM sessions s JOIN users u ON u.id = s.user_id \
         WHERE s.token_hash = $1 AND s.kind = $2 AND s.revoked_at IS NULL AND s.expires_at > now() AND u.disabled_at IS NULL",
    )
    .bind(secrets::digest(token))
    .bind(kind.name())
    .fetch_optional(pool)
    .await?
    .ok_or(SIGNED_OUT)
}

const NOT_STAFF: ApiError = ApiError::Forbidden("This account is not an administrator");

/// The rights of an account in any user group, without repeats.
/// What opens the console to an account that is not a global administrator.
struct Powers {
    rights: Vec<String>,
    /// Whether the account has full control of a shared address book.
    address_books: bool,
}

impl Powers {
    /// Returns nothing for an account without access to the console.
    async fn of(connection: &mut PgConnection, user: &User) -> sqlx::Result<Option<Self>> {
        let (rights, address_books): (Vec<String>, bool) = sqlx::query_as(
            "SELECT ARRAY(SELECT DISTINCT name FROM admin_rights WHERE user_id = $1 ORDER BY name), \
             EXISTS (SELECT FROM address_book_access WHERE user_id = $1 AND shared AND rule = 3)",
        )
        .bind(user.id)
        .fetch_one(connection)
        .await?;
        Ok((user.is_admin || address_books || !rights.is_empty()).then_some(Self { rights, address_books }))
    }
}

/// A signed-in global administrator or group administrator. Every request that changes
/// data must also carry the CSRF token of its session, so no handler can forget that check.
/// A handler that takes this must limit itself to what `limit` or `has` allow.
pub struct Staff {
    pub user: User,
    powers: Powers,
    token: String,
}

impl Staff {
    pub fn actor(&self) -> Option<(Uuid, &str)> {
        Some((self.user.id, &self.user.username))
    }

    /// The account whose rights limit this request. Global administrators have no limit.
    pub fn limit(&self) -> Option<Uuid> {
        (!self.user.is_admin).then_some(self.user.id)
    }

    /// Whether one of these rights applies in a user group.
    pub async fn has(&self, connection: &mut PgConnection, user_group: Uuid, rights: &[&str]) -> sqlx::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM user_groups WHERE id = $2 AND ($1 IS NULL OR id IN (\
             SELECT user_group_id FROM admin_rights WHERE user_id = $1 AND name = ANY($3))))",
        )
        .bind(self.limit())
        .bind(user_group)
        .bind(rights)
        .fetch_one(connection)
        .await
    }
}

impl FromRequestParts<PgPool> for Staff {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, pool: &PgPool) -> Result<Self, ApiError> {
        let token = cookie(&parts.headers).ok_or(SIGNED_OUT)?.to_owned();
        let user = find_user(pool, &token, Kind::Console).await?;
        if !matches!(parts.method, Method::GET | Method::HEAD) {
            let sent = parts.headers.get(CSRF_HEADER).and_then(|value| value.to_str().ok()).unwrap_or_default();
            // Comparing digests keeps the timing independent of the expected value.
            if secrets::digest(sent) != secrets::digest(&secrets::csrf_token(&token)) {
                return Err(ApiError::Forbidden("The CSRF token is missing or wrong"));
            }
        }
        let powers = Powers::of(&mut *pool.acquire().await?, &user).await?.ok_or(NOT_STAFF)?;
        Ok(Self { user, powers, token })
    }
}

/// A signed-in global administrator.
pub struct Admin(Staff);

impl Admin {
    pub fn actor(&self) -> Option<(Uuid, &str)> {
        self.0.actor()
    }

    pub fn user(&self) -> &User {
        &self.0.user
    }
}

impl FromRequestParts<PgPool> for Admin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, pool: &PgPool) -> Result<Self, ApiError> {
        let staff = Staff::from_request_parts(parts, pool).await?;
        if !staff.user.is_admin {
            return Err(ApiError::Forbidden("Only a global administrator can do this"));
        }
        Ok(Self(staff))
    }
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

fn set_cookie(token: &str, max_age: i32) -> AppendHeaders<[(header::HeaderName, String); 1]> {
    AppendHeaders([(
        header::SET_COOKIE,
        format!("{COOKIE}={token}; Path=/; Max-Age={max_age}; HttpOnly; Secure; SameSite=Strict"),
    )])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credentials {
    username: String,
    password: String,
}

pub async fn sign_in(
    State(pool): State<PgPool>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    Input(credentials): Input<Credentials>,
) -> Result<impl IntoResponse, ApiError> {
    let user = check_password(&pool, address, &credentials.username, credentials.password).await?;
    let mut transaction = pool.begin().await?;
    let Some(powers) = Powers::of(&mut transaction, &user).await? else {
        drop(transaction);
        record_refusal(&pool, &user, "not an administrator").await?;
        return Err(NOT_STAFF);
    };
    let token = open(&mut transaction, &user, Kind::Console).await?;
    transaction.commit().await?;
    Ok((set_cookie(&token, CONSOLE_SECONDS), session_body(&user, &powers, &token)))
}

/// The address that attempts are counted under. One IPv6 host usually has a whole /64.
pub fn network(address: SocketAddr) -> IpAddr {
    match address.ip().to_canonical() {
        IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from_bits(ip.to_bits() & IPV6_NETWORK)),
        ip => ip,
    }
}

/// Returns the enabled user with this password, within the attempt limit.
pub async fn check_password(pool: &PgPool, address: SocketAddr, username: &str, password: String) -> Result<User, ApiError> {
    // Such a name cannot exist, and PostgreSQL cannot even store some of them.
    let Ok(username) = accounts::valid_username(username) else {
        return Err(refused());
    };
    let key = secrets::digest(&format!("{}\n{username}", network(address)));
    count_attempt(pool, &key).await?;

    let user: Option<User> = sqlx::query_as("SELECT * FROM users WHERE username = $1")
        .bind(&username)
        .fetch_optional(pool)
        .await?;
    let hash = user.as_ref().and_then(|user| user.password_hash.clone());
    let matches = secrets::verify_password(password, hash).await?;
    let Some(user) = user else {
        return Err(refused());
    };
    if !matches || user.disabled_at.is_some() {
        record_refusal(pool, &user, if matches { "disabled" } else { "wrong password" }).await?;
        return Err(refused());
    }
    forget_attempts(pool, &key).await?;
    Ok(user)
}

/// Creates a session and returns its token.
pub async fn open(connection: &mut PgConnection, user: &User, kind: Kind) -> Result<String, ApiError> {
    let token = secrets::new_token()?;
    sqlx::query("DELETE FROM sessions WHERE expires_at <= now()").execute(&mut *connection).await?;
    // The row lock orders this against a parallel disable or recovery, which ends all sessions.
    // The password may have been replaced since it was checked.
    let created = sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, kind, expires_at) \
         SELECT $1, id, $3, now() + make_interval(secs => $4) FROM users WHERE id = $2 AND disabled_at IS NULL \
         AND password_hash IS NOT DISTINCT FROM $5 FOR SHARE",
    )
    .bind(secrets::digest(&token))
    .bind(user.id)
    .bind(kind.name())
    .bind(f64::from(kind.seconds()))
    .bind(&user.password_hash)
    .execute(&mut *connection)
    .await?;
    if created.rows_affected() == 0 {
        return Err(refused());
    }
    let event = Event {
        actor: Some((user.id, &user.username)),
        action: "session.create",
        scope: "sessions",
        target: &user.username,
        changes: json!({ "kind": kind.name() }),
    };
    audit::record(connection, event).await?;
    Ok(token)
}

/// One answer for every refused sign-in, so it does not show which accounts exist.
pub fn refused() -> ApiError {
    ApiError::Unauthorized("The user name or password is wrong")
}

/// Counts the attempt as failed before the password check, so parallel guesses
/// cannot pass the limit. A correct password removes the count again.
pub async fn count_attempt(pool: &PgPool, key: &[u8]) -> Result<(), ApiError> {
    let window = f64::from(FAILURE_WINDOW_SECONDS);
    sqlx::query("DELETE FROM login_failures WHERE at < now() - make_interval(secs => $1)")
        .bind(window)
        .execute(pool)
        .await?;
    let id: i64 = sqlx::query_scalar("INSERT INTO login_failures (key) VALUES ($1) RETURNING id")
        .bind(key)
        .fetch_one(pool)
        .await?;
    let failures: i64 = sqlx::query_scalar("SELECT count(*) FROM login_failures WHERE key = $1")
        .bind(key)
        .fetch_one(pool)
        .await?;
    if failures > MAX_FAILURES {
        // Refused attempts do not extend the wait.
        sqlx::query("DELETE FROM login_failures WHERE id = $1").bind(id).execute(pool).await?;
        return Err(ApiError::TooManyRequests);
    }
    Ok(())
}

pub async fn forget_attempts(pool: &PgPool, key: &[u8]) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM login_failures WHERE key = $1").bind(key).execute(pool).await?;
    Ok(())
}

async fn record_refusal(pool: &PgPool, user: &User, reason: &str) -> Result<(), ApiError> {
    let event = Event {
        actor: None,
        action: "session.refused",
        scope: "sessions",
        target: &user.username,
        changes: json!({ "reason": reason }),
    };
    let mut connection = pool.acquire().await?;
    Ok(audit::record(&mut connection, event).await?)
}

fn session_body(user: &User, powers: &Powers, token: &str) -> Json<Value> {
    Json(json!({ "user": accounts::view(user), "rights": powers.rights, "address_books": powers.address_books, "csrf_token": secrets::csrf_token(token) }))
}

pub async fn current(staff: Staff) -> Json<Value> {
    session_body(&staff.user, &staff.powers, &staff.token)
}

pub async fn sign_out(staff: Staff, State(pool): State<PgPool>) -> Result<impl IntoResponse, ApiError> {
    end(&pool, &staff.user, &staff.token).await?;
    Ok((StatusCode::NO_CONTENT, set_cookie("", 0)))
}

/// Ends one session of this user.
pub async fn end(pool: &PgPool, user: &User, token: &str) -> Result<(), ApiError> {
    let mut transaction = pool.begin().await?;
    sqlx::query("UPDATE sessions SET revoked_at = now() WHERE token_hash = $1 AND revoked_at IS NULL")
        .bind(secrets::digest(token))
        .execute(&mut *transaction)
        .await?;
    let event = Event {
        actor: Some((user.id, &user.username)),
        action: "session.end",
        scope: "sessions",
        target: &user.username,
        changes: json!({}),
    };
    audit::record(&mut transaction, event).await?;
    Ok(transaction.commit().await?)
}
