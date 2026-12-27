//! Password checks and opaque, revocable sessions for the console and native clients.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{AppendHeaders, IntoResponse, Response};
use axum::{Json, RequestExt};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, FromRow, PgConnection, PgExecutor, PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::{self, Factor, User};
use crate::audit::{self, Event};
use crate::directory::{self, Access};
use crate::http::{ApiError, Input};
use crate::mail::{self, Mailer};
use crate::second_factor::{self, Keys};
use crate::secrets;

/// The `__Host-` prefix makes browsers refuse the cookie without `Secure` and `Path=/`.
const COOKIE: &str = "__Host-proteodesk_session";
const CSRF_HEADER: &str = "x-csrf-token";
/// Also for every session of an account of a provider, so an account that is blocked there loses its access here.
const CONSOLE_SECONDS: i32 = 12 * 60 * 60;
/// A native client keeps its sign-in across restarts.
const CLIENT_SECONDS: i32 = 30 * 24 * 60 * 60;
const RECENT_SECONDS: i32 = 10 * 60;
pub const SIGNED_OUT: ApiError = ApiError::Unauthorized("Sign in to continue");

/// How long and for how many codes the further step stays open.
pub const STEP_SECONDS: i32 = 5 * 60;
const STEP_TRIES: i32 = 5;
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
    pub fn name(self) -> &'static str {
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

#[derive(FromRow)]
struct Session {
    #[sqlx(flatten)]
    user: User,
    second_factor: bool,
    factor_required: bool,
}

/// The active session of an enabled user.
async fn find(pool: &PgPool, token: &str, kind: Kind) -> Result<Session, ApiError> {
    sqlx::query_as(
        "SELECT u.*, s.second_factor, EXISTS (SELECT FROM second_factor_required WHERE user_id = u.id) AS factor_required \
         FROM sessions s JOIN users u ON u.id = s.user_id \
         WHERE s.token_hash = $1 AND s.kind = $2 AND s.revoked_at IS NULL AND s.expires_at > now() AND u.disabled_at IS NULL",
    )
    .bind(secrets::digest(token))
    .bind(kind.name())
    .fetch_optional(pool)
    .await?
    .ok_or(SIGNED_OUT)
}

/// The user of a native client. Someone who needs a second factor since the sign-in must sign in again.
pub async fn find_user(pool: &PgPool, token: &str) -> Result<User, ApiError> {
    let session = find(pool, token, Kind::Client).await?;
    if session.factor_required && !session.second_factor {
        return Err(SIGNED_OUT);
    }
    Ok(session.user)
}

const NOT_STAFF: ApiError = ApiError::Forbidden("This account is not an administrator");

/// What opens the administration pages to an account that is not a global administrator.
#[derive(Default)]
struct Powers {
    /// The rights in any user group, without repeats.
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

/// Any account signed in to the console. Every request that changes data must also carry the
/// CSRF token of its session, so no handler can forget that check.
/// A handler that takes this must limit itself to the own account.
pub struct Member {
    pub user: User,
    pub token: String,
    second_factor: bool,
    pub factor_required: bool,
}

impl FromRequestParts<PgPool> for Member {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, pool: &PgPool) -> Result<Self, ApiError> {
        let token = cookie(&parts.headers, COOKIE).ok_or(SIGNED_OUT)?.to_owned();
        let session = find(pool, &token, Kind::Console).await?;
        if !matches!(parts.method, Method::GET | Method::HEAD) {
            let sent = parts.headers.get(CSRF_HEADER).and_then(|value| value.to_str().ok()).unwrap_or_default();
            // Comparing digests keeps the timing independent of the expected value.
            if secrets::digest(sent) != secrets::digest(&secrets::csrf_token(&token)) {
                return Err(ApiError::Forbidden("The CSRF token is missing or wrong"));
            }
        }
        Ok(Self {
            user: session.user,
            token,
            second_factor: session.second_factor,
            factor_required: session.factor_required,
        })
    }
}

/// A signed-in global administrator or group administrator, with a second factor when it is required.
/// A handler that takes this must limit itself to what `limit` or `has` allow.
pub struct Staff {
    pub user: User,
    second_factor: bool,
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
        let member = Member::from_request_parts(parts, pool).await?;
        Powers::of(&mut *pool.acquire().await?, &member.user).await?.ok_or(NOT_STAFF)?;
        if member.factor_required && !member.second_factor {
            return Err(ApiError::Forbidden("Set up a second factor under My account first"));
        }
        Ok(Self {
            user: member.user,
            second_factor: member.second_factor,
        })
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

    /// Whether this session was opened with a second factor.
    pub fn has_second_factor(&self) -> bool {
        self.0.second_factor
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

pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(name)?.strip_prefix('='))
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
    mailer: Mailer,
    access: Access,
    Input(credentials): Input<Credentials>,
) -> Result<Response, ApiError> {
    let user = check_password(&pool, &access, address, &credentials.username, credentials.password).await?;
    if let Some(factor) = user.factor() {
        let reference = begin_step(&pool, &mailer, &user, factor, Kind::Console.name()).await?;
        return Ok(Json(json!({ "step": "code", "by": factor.name(), "reference": reference })).into_response());
    }
    open_console(pool.begin().await?, &user, Elsewhere::default()).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FurtherStep {
    reference: String,
    code: String,
}

pub async fn finish_sign_in(State(pool): State<PgPool>, keys: Keys, Input(input): Input<FurtherStep>) -> Result<Response, ApiError> {
    let (transaction, user) = finish_step(&pool, &keys, Kind::Console.name(), &input.reference, &input.code).await?;
    open_console(transaction, &user, Elsewhere::default()).await
}

/// What the provider of the account did for a sign-in. Nothing for a local account.
#[derive(Default)]
pub struct Elsewhere {
    /// It already checked a second factor.
    pub factor: bool,
    /// When it last asked for the password, if it tells.
    pub authenticated_at: Option<OffsetDateTime>,
}

pub async fn open_console(mut transaction: Transaction<'static, Postgres>, user: &User, elsewhere: Elsewhere) -> Result<Response, ApiError> {
    let token = open(&mut transaction, user, Kind::Console, elsewhere).await?;
    let body = session_body(&mut transaction, user, &token).await?;
    transaction.commit().await?;
    Ok((set_cookie(&token, CONSOLE_SECONDS), body).into_response())
}

/// The account must still be the one whose password was checked: enabled, with the same password
/// and with the same second factor as before. The row lock orders this against a parallel
/// change, which ends all sessions and steps.
const UNCHANGED: &str = "id = $2 AND disabled_at IS NULL AND password_hash IS NOT DISTINCT FROM $5 AND (totp_since IS NOT NULL) = $6 \
                         AND email IS NOT DISTINCT FROM $7 AND provider_id IS NOT DISTINCT FROM $8 AND subject IS NOT DISTINCT FROM $9 FOR SHARE";

/// Notes a correct password, or the answer of a provider, and returns the reference for the code that is still missing.
pub async fn begin_step(pool: &PgPool, mailer: &Mailer, user: &User, factor: Factor, kind: &str) -> Result<String, ApiError> {
    let reference = secrets::new_token()?;
    let mail = match (factor, &user.email) {
        (Factor::Email, Some(address)) => Some((mail::valid_address(address)?, mail::new_code()?)),
        _ => None,
    };
    let code_hash = mail.as_ref().map(|(_, code)| mail::code_hash(&reference, code));
    sqlx::query("DELETE FROM sign_in_steps WHERE expires_at <= now()").execute(pool).await?;
    let created = sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO sign_in_steps (reference_hash, user_id, kind, expires_at, code_hash) \
         SELECT $1, id, $3, now() + make_interval(secs => $4), $10 FROM users WHERE {UNCHANGED}"
    )))
    .bind(secrets::digest(&reference))
    .bind(user.id)
    .bind(kind)
    .bind(f64::from(STEP_SECONDS))
    .bind(&user.password_hash)
    .bind(user.totp_since.is_some())
    .bind(&user.email)
    .bind(user.provider_id)
    .bind(&user.subject)
    .bind(code_hash)
    .execute(pool)
    .await?;
    if created.rows_affected() == 0 {
        return Err(refused());
    }
    if let Some((address, code)) = mail {
        let sent = mailer
            .send(user.id, address, "Your sign-in code", mail::code_text("sign in to ProteoDesk", &code))
            .await;
        if sent.is_err() {
            sqlx::query("DELETE FROM sign_in_steps WHERE reference_hash = $1")
                .bind(secrets::digest(&reference))
                .execute(pool)
                .await?;
        }
        sent?;
    }
    Ok(reference)
}

/// Uses one try of an open step and returns its account. Counted before the check, so parallel
/// guesses cannot pass the limit.
pub async fn take_try(pool: &PgPool, reference: &str, kind: &str) -> sqlx::Result<Option<Uuid>> {
    sqlx::query_scalar(
        "UPDATE sign_in_steps SET tries = tries + 1 \
         WHERE reference_hash = $1 AND kind = $2 AND tries < $3 AND expires_at > now() RETURNING user_id",
    )
    .bind(secrets::digest(reference))
    .bind(kind)
    .bind(STEP_TRIES)
    .fetch_optional(pool)
    .await
}

/// Checks the code and returns the locked account. The caller opens the session in the same transaction.
pub async fn finish_step(pool: &PgPool, keys: &Keys, kind: &str, reference: &str, code: &str) -> Result<(Transaction<'static, Postgres>, User), ApiError> {
    const WRONG_CODE: ApiError = ApiError::Unauthorized("The code is wrong or no longer valid. Sign in again if this stays so.");
    let id = take_try(pool, reference, kind).await?.ok_or(WRONG_CODE)?;
    // For the account, because whoever knows the password can start again as often as they like.
    let attempts = secrets::digest(&format!("code\n{id}"));
    count_attempt(pool, &attempts).await?;

    let mut transaction = pool.begin().await?;
    let user = accounts::lock_user(&mut transaction, id).await?;
    let sent: Option<Vec<u8>> = sqlx::query_scalar("DELETE FROM sign_in_steps WHERE reference_hash = $1 RETURNING code_hash")
        .bind(secrets::digest(reference))
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(WRONG_CODE)?;
    let right = match sent {
        Some(sent) => sent == mail::code_hash(reference, code),
        None => second_factor::use_code(&mut transaction, keys, &user, code, kind != Kind::Client.name()).await?,
    };
    if !right {
        transaction.rollback().await?;
        record_refusal(pool, &user, "wrong code").await?;
        return Err(WRONG_CODE);
    }
    forget_attempts(&mut *transaction, &attempts).await?;
    Ok((transaction, user))
}

/// Refuses an account that needs a second factor and has none. It can set one up in the console.
pub async fn refuse_without_factor(pool: &PgPool, user: &User) -> Result<(), ApiError> {
    let required: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM second_factor_required WHERE user_id = $1)")
        .bind(user.id)
        .fetch_one(pool)
        .await?;
    if required {
        record_refusal(pool, user, "no second factor").await?;
        return Err(ApiError::Forbidden(
            "This account needs a second factor. Sign in to the web console and set it up under My account.",
        ));
    }
    Ok(())
}

tokio::task_local! {
    /// The client of the request that this task answers.
    static CLIENT: IpAddr;
}

/// Answers a request with the address of its client at hand for `with_client`.
pub async fn remember_client(mut request: Request, next: Next) -> Response {
    match request.extract_parts::<ConnectInfo<SocketAddr>>().await {
        Ok(ConnectInfo(address)) => CLIENT.scope(address.ip().to_canonical(), next.run(request)).await,
        // Whatever needs the address refuses such a request itself.
        Err(_) => next.run(request).await,
    }
}

/// Adds the address of the client to what the audit log says about a sign-in.
pub fn with_client(mut changes: Value) -> Value {
    if let Ok(address) = CLIENT.try_with(IpAddr::to_string) {
        changes["address"] = json!(address);
    }
    changes
}

/// The address that attempts are counted under. One IPv6 host usually has a whole /64.
pub fn network(address: SocketAddr) -> IpAddr {
    match address.ip().to_canonical() {
        IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from_bits(ip.to_bits() & IPV6_NETWORK)),
        ip => ip,
    }
}

/// What the sign-in attempts of one address for one user name are counted under.
pub fn attempts_of(address: SocketAddr, username: &str) -> Vec<u8> {
    secrets::digest(&format!("{}\n{username}", network(address)))
}

/// Returns the enabled user with this password, within the attempt limit.
pub async fn check_password(pool: &PgPool, access: &Access, address: SocketAddr, username: &str, password: String) -> Result<User, ApiError> {
    // Such a name cannot exist, and PostgreSQL cannot even store some of them.
    let Ok(username) = accounts::valid_username(username) else {
        return Err(refused());
    };
    let key = attempts_of(address, &username);
    count_attempt(pool, &key).await?;

    let user: Option<User> = sqlx::query_as("SELECT * FROM users WHERE username = $1")
        .bind(&username)
        .fetch_optional(pool)
        .await?;
    if let Some(directory) = directory::responsible(pool, user.as_ref()).await? {
        let user = directory::sign_in(pool, access, &directory, &username, &password).await?;
        forget_attempts(pool, &key).await?;
        return Ok(user);
    }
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

/// Such an account is asked about only when the person signs in, so its sessions are short. The
/// accounts of the directory are checked again and again.
const AT_OPENID_PROVIDER: &str = "provider_id IN (SELECT id FROM identity_providers WHERE issuer IS NOT NULL)";

/// Creates a session and returns its token. An account with a second factor must have finished its step.
pub async fn open(connection: &mut PgConnection, user: &User, kind: Kind, elsewhere: Elsewhere) -> Result<String, ApiError> {
    let token = secrets::new_token()?;
    sqlx::query("DELETE FROM sessions WHERE expires_at <= now()").execute(&mut *connection).await?;
    let created = sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO sessions (token_hash, user_id, kind, expires_at, second_factor, authenticated_at) \
         SELECT $1, id, $3, now() + make_interval(secs => CASE WHEN {AT_OPENID_PROVIDER} THEN $11 ELSE $4 END), \
         totp_since IS NOT NULL OR email IS NOT NULL OR $10, $12 FROM users WHERE {UNCHANGED}"
    )))
    .bind(secrets::digest(&token))
    .bind(user.id)
    .bind(kind.name())
    .bind(f64::from(kind.seconds()))
    .bind(&user.password_hash)
    .bind(user.totp_since.is_some())
    .bind(&user.email)
    .bind(user.provider_id)
    .bind(&user.subject)
    .bind(elsewhere.factor)
    .bind(f64::from(CONSOLE_SECONDS))
    .bind(elsewhere.authenticated_at)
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
        changes: with_client(json!({ "kind": kind.name() })),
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

pub async fn forget_attempts(database: impl PgExecutor<'_>, key: &[u8]) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM login_failures WHERE key = $1").bind(key).execute(database).await?;
    Ok(())
}

pub async fn record_refusal(pool: &PgPool, user: &User, reason: &str) -> Result<(), ApiError> {
    let event = Event {
        actor: None,
        action: "session.refused",
        scope: "sessions",
        target: &user.username,
        changes: with_client(json!({ "reason": reason })),
    };
    let mut connection = pool.acquire().await?;
    Ok(audit::record(&mut connection, event).await?)
}

async fn session_body(connection: &mut PgConnection, user: &User, token: &str) -> sqlx::Result<Json<Value>> {
    let powers = Powers::of(connection, user).await?;
    let administrator = powers.is_some();
    let Powers { rights, address_books } = powers.unwrap_or_default();
    Ok(Json(json!({
        "user": accounts::view(user),
        "administrator": administrator,
        "rights": rights,
        "address_books": address_books,
        "csrf_token": secrets::csrf_token(token),
    })))
}

pub async fn current(member: Member, State(pool): State<PgPool>) -> Result<Json<Value>, ApiError> {
    Ok(session_body(&mut *pool.acquire().await?, &member.user, &member.token).await?)
}

pub async fn sign_out(member: Member, State(pool): State<PgPool>) -> Result<impl IntoResponse, ApiError> {
    end(&pool, &member.user, &member.token).await?;
    Ok((StatusCode::NO_CONTENT, set_cookie("", 0)))
}

/// Whether the person signed in at the provider a short time ago. A session that is new here does not prove that.
pub async fn is_recent(pool: &PgPool, token: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM sessions WHERE token_hash = $1 AND authenticated_at > now() - make_interval(secs => $2))")
        .bind(secrets::digest(token))
        .bind(f64::from(RECENT_SECONDS))
        .fetch_one(pool)
        .await
}

/// Ends one session of this user.
pub async fn end(pool: &PgPool, user: &User, token: &str) -> Result<(), ApiError> {
    let mut transaction = pool.begin().await?;
    sqlx::query("UPDATE sessions SET revoked_at = now() WHERE token_hash = $1 AND revoked_at IS NULL")
        .bind(secrets::digest(token))
        .execute(&mut *transaction)
        .await?;
    record_end(&mut transaction, user).await?;
    Ok(transaction.commit().await?)
}

pub async fn record_end(connection: &mut PgConnection, user: &User) -> sqlx::Result<()> {
    let event = Event {
        actor: Some((user.id, &user.username)),
        action: "session.end",
        scope: "sessions",
        target: &user.username,
        changes: json!({}),
    };
    audit::record(connection, event).await
}
