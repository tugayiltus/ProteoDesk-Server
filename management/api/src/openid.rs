//! Sign-in through OpenID Connect providers, for the console and the stock client (ADR-0018).
//!
//! A sign-in starts here, goes to the provider and comes back to `come_back`. Nothing counts before `confirm`:
//! someone could send the address of their own waiting client to another person.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{AppendHeaders, IntoResponse, Redirect, Response};
use openidconnect::core::{CoreAuthPrompt, CoreAuthenticationFlow};
use openidconnect::{AuthorizationCode, CsrfToken, Nonce, PkceCodeChallenge, PkceCodeVerifier, RequestTokenError, Scope, TokenResponse};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::{self, User, printable_name, valid_username};
use crate::audit::{self, Event};
use crate::client::{self, DeviceInfo};
use crate::devices::{self, MAX_ID_BYTES, MAX_UUID_BYTES};
use crate::groups;
use crate::http::{ApiError, Input};
use crate::mail::Mailer;
use crate::providers::{self, Claims, NOT_REACHED, Provider, Providers};
use crate::second_factor::Keys;
use crate::secrets;
use crate::sessions::{self, Elsewhere, Kind};

/// Lax, because the browser comes from the provider when it needs the cookie.
const COOKIE: &str = "__Host-proteodesk_flow";
const FLOW_SECONDS: i32 = 5 * 60;
const MAX_OPEN_FLOWS: i64 = 100;
const MAX_SUBJECT_BYTES: usize = 255;
const MAX_DEVICE_CHARS: usize = 128;
/// The page of the console that shows the confirmation or the problem.
const PAGE: &str = "/external/";
/// The kind of a step that belongs to a sign-in here. It opens no session by itself.
const PROVIDER_STEP: &str = "provider";
/// The stock client asks again as long as the answer has this text.
const PENDING: &str = "No authed oidc is found";
const EXPIRED: ApiError = ApiError::Unauthorized("This sign-in is no longer open. Start again.");
const NO_PROVIDER: ApiError = ApiError::Unknown("There is no such provider");

/// Why a sign-in ended at the return from the provider. The page knows a text for each.
enum Problem {
    Expired,
    /// The provider or the person at it said no.
    Refused,
    Unavailable,
    Invalid,
    NotInvited,
    NameTaken,
    NameUnusable,
    OtherAccount,
    Disabled,
    CodeNotSent,
}

impl Problem {
    fn key(&self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::Refused => "refused",
            Self::Unavailable => "unavailable",
            Self::Invalid => "invalid",
            Self::NotInvited => "not-invited",
            Self::NameTaken => "name-taken",
            Self::NameUnusable => "name-unusable",
            Self::OtherAccount => "other-account",
            Self::Disabled => "disabled",
            Self::CodeNotSent => "code-not-sent",
        }
    }
}

/// What the return from the provider led to. An error of the service itself stays an `ApiError`.
type Outcome<T> = Result<Result<T, Problem>, ApiError>;

#[derive(FromRow)]
struct Flow {
    state_hash: Vec<u8>,
    provider_id: Uuid,
    kind: String,
    nonce: String,
    verifier: String,
    device_id: Option<String>,
    device_name: Option<String>,
    device_os: Option<String>,
    device_address: Option<String>,
    invite_hash: Option<Vec<u8>>,
    user_id: Option<Uuid>,
    subject: Option<String>,
    groups: Vec<String>,
    authenticated_at: Option<OffsetDateTime>,
}

impl Flow {
    /// Names the sign-in on the page, so that the person confirms this one and no other.
    fn name(&self) -> String {
        secrets::hex(&self.state_hash)
    }

    fn is_client(&self) -> bool {
        self.kind == Kind::Client.name()
    }
}

/// The device that waits for a sign-in of the stock client.
struct Device {
    code_hash: Vec<u8>,
    id: String,
    uuid: String,
    info: DeviceInfo,
}

fn flow_cookie(token: &str) -> AppendHeaders<[(header::HeaderName, String); 1]> {
    AppendHeaders([(
        header::SET_COOKIE,
        format!("{COOKIE}={token}; Path=/; Max-Age={FLOW_SECONDS}; HttpOnly; Secure; SameSite=Lax"),
    )])
}

fn browser_hash(headers: &HeaderMap) -> Option<Vec<u8>> {
    sessions::cookie(headers, COOKIE).map(secrets::digest)
}

/// What starts a sign-in, besides the provider.
enum Start {
    Console {
        browser_hash: Vec<u8>,
        invite_hash: Option<Vec<u8>>,
        /// The provider has to ask for the password again, even in a browser that it knows.
        fresh: bool,
    },
    Client(Device),
}

/// Opens a sign-in and returns the address of the provider for it.
async fn begin(pool: &PgPool, providers: &Providers, provider: &Provider, address: SocketAddr, start: Start) -> Result<String, ApiError> {
    let network = sessions::network(address).to_string();
    let (state, nonce) = (secrets::new_token()?, secrets::new_token()?);
    let verifier = secrets::new_token()?;
    let challenge = PkceCodeChallenge::from_code_verifier_sha256(&PkceCodeVerifier::new(verifier.clone()));
    let fresh = matches!(start, Start::Console { fresh: true, .. });
    let (kind, browser_hash, invite_hash, device) = match start {
        Start::Console { browser_hash, invite_hash, .. } => (Kind::Console, Some(browser_hash), invite_hash, None),
        Start::Client(device) => (Kind::Client, None, None, Some(device)),
    };
    let device = device.as_ref();
    sqlx::query("DELETE FROM sign_in_flows WHERE expires_at <= now()").execute(pool).await?;
    // The place is taken before the provider is asked, and stays taken when that fails.
    // So parallel requests cannot pass the limit.
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('sign_in_flows ' || $1, 0))")
        .bind(&network)
        .execute(&mut *transaction)
        .await?;
    let open: i64 = sqlx::query_scalar("SELECT count(*) FROM sign_in_flows WHERE network = $1")
        .bind(&network)
        .fetch_one(&mut *transaction)
        .await?;
    if open >= MAX_OPEN_FLOWS {
        return Err(ApiError::TooManyRequests);
    }
    sqlx::query(
        "INSERT INTO sign_in_flows (state_hash, provider_id, kind, network, nonce, verifier, expires_at, browser_hash, invite_hash, \
         code_hash, device_id, device_uuid, device_name, device_os, device_address) \
         VALUES ($1, $2, $3, $4, $5, $6, now() + make_interval(secs => $7), $8, $9, $10, $11, $12, $13, $14, $15)",
    )
    .bind(secrets::digest(&state))
    .bind(provider.id)
    .bind(kind.name())
    .bind(network)
    .bind(&nonce)
    .bind(verifier)
    .bind(f64::from(FLOW_SECONDS))
    .bind(browser_hash)
    .bind(invite_hash)
    .bind(device.map(|device| &device.code_hash))
    .bind(device.map(|device| &device.id))
    .bind(device.map(|device| &device.uuid))
    .bind(device.map(|device| devices::clean(&device.info.name, MAX_DEVICE_CHARS)))
    .bind(device.map(|device| devices::clean(&device.info.os, MAX_DEVICE_CHARS)))
    .bind(device.map(|_| address.ip().to_canonical().to_string()))
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;

    let service = providers.connect(pool, provider).await?;
    let mut request = service
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            move || CsrfToken::new(state),
            move || Nonce::new(nonce),
        )
        .add_scope(Scope::new("profile".to_owned()))
        .set_pkce_challenge(challenge);
    if fresh {
        request = request.add_prompt(CoreAuthPrompt::Login).set_max_age(Duration::ZERO);
    }
    let (url, _, _) = request.url();
    Ok(url.into())
}

async fn by_name(pool: &PgPool, name: &str) -> Result<Provider, ApiError> {
    sqlx::query_as("SELECT * FROM identity_providers WHERE name = $1 AND issuer IS NOT NULL")
        .bind(name)
        .fetch_optional(pool)
        .await?
        .ok_or(NO_PROVIDER)
}

/// The providers that the sign-in page offers.
pub async fn names(State(pool): State<PgPool>) -> Result<Json<Vec<String>>, ApiError> {
    Ok(Json(providers::names(&pool).await?))
}

/// The provider by its name, or an invitation that names one.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Way {
    Provider(String),
    Invite(String),
    /// The provider again, with a new sign-in there.
    Fresh(String),
}

pub async fn start(
    State(pool): State<PgPool>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    providers: Providers,
    Input(way): Input<Way>,
) -> Result<impl IntoResponse, ApiError> {
    let fresh = matches!(way, Way::Fresh(_));
    let (provider, invite_hash) = match way {
        Way::Provider(name) | Way::Fresh(name) => (by_name(&pool, &name).await?, None),
        Way::Invite(code) => {
            let hash = secrets::digest(&code);
            let provider: Option<Uuid> = sqlx::query_scalar(
                "SELECT provider_id FROM one_time_codes WHERE code_hash = $1 AND provider_id IS NOT NULL AND used_at IS NULL AND expires_at > now()",
            )
            .bind(&hash)
            .fetch_optional(&pool)
            .await?;
            (providers::find(&pool, provider.ok_or(accounts::INVALID_CODE)?).await?, Some(hash))
        }
    };
    let browser = secrets::new_token()?;
    let start = Start::Console {
        browser_hash: secrets::digest(&browser),
        invite_hash,
        fresh,
    };
    let url = begin(&pool, &providers, &provider, address, start).await?;
    Ok((flow_cookie(&browser), Json(json!({ "url": url }))))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asking {
    op: String,
    id: String,
    uuid: String,
    #[serde(default)]
    device_info: DeviceInfo,
}

/// The stock client asks for a sign-in. It opens the address in the browser of its computer.
pub async fn ask(
    State(pool): State<PgPool>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    providers: Providers,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    const INVALID: ApiError = ApiError::BadRequest("The request for a sign-in is not valid");
    let asking: Asking = serde_json::from_slice(&body).map_err(|_| INVALID)?;
    if !devices::usable(&asking.id, MAX_ID_BYTES) || !devices::usable(&asking.uuid, MAX_UUID_BYTES) {
        return Err(INVALID);
    }
    let provider = by_name(&pool, &asking.op).await?;
    let code = secrets::new_token()?;
    let device = Device {
        code_hash: secrets::digest(&code),
        id: asking.id,
        uuid: asking.uuid,
        info: asking.device_info,
    };
    let url = begin(&pool, &providers, &provider, address, Start::Client(device)).await?;
    Ok(Json(json!({ "code": code, "url": url })))
}

// The return from the provider

#[derive(Deserialize)]
pub struct Return {
    state: Option<String>,
    code: Option<String>,
}

/// The browser comes back. The answer goes to a page of the console, never to an address from the request.
pub async fn come_back(
    State(pool): State<PgPool>,
    providers: Providers,
    mailer: Mailer,
    headers: HeaderMap,
    Query(back): Query<Return>,
) -> Result<Response, ApiError> {
    // Each state works once, and one of the console only in the browser that started.
    let flow: Option<Flow> = sqlx::query_as(
        "UPDATE sign_in_flows SET returned_at = now() WHERE state_hash = $1 AND returned_at IS NULL AND expires_at > now() \
         AND (kind = 'client' OR browser_hash = $2) RETURNING *",
    )
    .bind(secrets::digest(&back.state.unwrap_or_default()))
    .bind(browser_hash(&headers))
    .fetch_optional(&pool)
    .await?;
    let outcome = match &flow {
        Some(flow) => arrive(&pool, &providers, &mailer, flow, back.code).await?,
        None => Err(Problem::Expired),
    };
    match outcome {
        Ok(browser) => Ok((flow_cookie(&browser), Redirect::to(PAGE)).into_response()),
        Err(problem) => {
            if let Some(flow) = flow {
                delete(&pool, &flow).await?;
            }
            Ok(Redirect::to(&format!("{PAGE}?problem={}", problem.key())).into_response())
        }
    }
}

async fn delete(pool: &PgPool, flow: &Flow) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM sign_in_flows WHERE state_hash = $1")
        .bind(&flow.state_hash)
        .execute(pool)
        .await?;
    Ok(())
}

/// Finds out who came back, and returns the token that the browser needs for the confirmation.
async fn arrive(pool: &PgPool, providers: &Providers, mailer: &Mailer, flow: &Flow, code: Option<String>) -> Outcome<String> {
    let Some(code) = code else {
        return Ok(Err(Problem::Refused));
    };
    let provider = providers::find(pool, flow.provider_id).await?;
    let claims = match exchange(pool, providers, &provider, flow, code).await? {
        Ok(claims) => claims,
        Err(problem) => return Ok(Err(problem)),
    };
    let subject = claims.subject().as_str();
    if subject.is_empty() || subject.len() > MAX_SUBJECT_BYTES || subject.chars().any(char::is_control) {
        return Ok(Err(Problem::Invalid));
    }
    let user = match who(pool, &provider, flow, &claims).await? {
        Ok(user) => user,
        Err(problem) => return Ok(Err(problem)),
    };
    if user.disabled_at.is_some() {
        sessions::record_refusal(pool, &user, "disabled").await?;
        return Ok(Err(Problem::Disabled));
    }
    let browser = match user.factor() {
        Some(factor) => match sessions::begin_step(pool, mailer, &user, factor, PROVIDER_STEP).await {
            Ok(reference) => reference,
            Err(ApiError::Internal(error)) => return Err(error.into()),
            Err(_) => return Ok(Err(Problem::CodeNotSent)),
        },
        None => secrets::new_token()?,
    };
    let storable = |group: &&String| !group.chars().any(char::is_control);
    let groups: Vec<&String> = claims.additional_claims().groups.iter().filter(storable).collect();
    // A clock that is ahead must not make the sign-in look new for longer.
    let authenticated_at = claims
        .auth_time()
        .and_then(|at| OffsetDateTime::from_unix_timestamp(at.timestamp()).ok())
        .map(|at| at.min(OffsetDateTime::now_utc()));
    let saved = sqlx::query("UPDATE sign_in_flows SET browser_hash = $2, user_id = $3, subject = $4, groups = $5, authenticated_at = $6 WHERE state_hash = $1")
        .bind(&flow.state_hash)
        .bind(secrets::digest(&browser))
        .bind(user.id)
        .bind(subject)
        .bind(groups)
        .bind(authenticated_at)
        .execute(pool)
        .await?;
    Ok(if saved.rows_affected() == 1 { Ok(browser) } else { Err(Problem::Expired) })
}

/// Trades the code for the claims about the person and checks them.
async fn exchange(pool: &PgPool, providers: &Providers, provider: &Provider, flow: &Flow, code: String) -> Outcome<Claims> {
    let service = match providers.connect(pool, provider).await {
        Ok(service) => service,
        Err(ApiError::Unavailable(_)) => return Ok(Err(Problem::Unavailable)),
        Err(error) => return Err(error),
    };
    let request = service.exchange_code(AuthorizationCode::new(code)).map_err(|error| {
        tracing::warn!("provider without an address for tokens: {error}");
        NOT_REACHED
    })?;
    let verifier = PkceCodeVerifier::new(flow.verifier.clone());
    let answer = match request.set_pkce_verifier(verifier).request_async(&providers.requests).await {
        Ok(answer) => answer,
        Err(error) => {
            // The text of the other errors can hold parts of the answer.
            let (problem, reason) = match error {
                RequestTokenError::Request(error) => (Problem::Unavailable, error.to_string()),
                RequestTokenError::ServerResponse(error) => (Problem::Invalid, format!("it said {}", error.error())),
                RequestTokenError::Parse(..) | RequestTokenError::Other(_) => (Problem::Invalid, "not a valid answer".to_owned()),
            };
            tracing::warn!("no token from the provider: {reason}");
            return Ok(Err(problem));
        }
    };
    let Some(token) = answer.id_token() else {
        tracing::warn!("no ID token from the provider");
        return Ok(Err(Problem::Invalid));
    };
    match token.claims(&service.id_token_verifier(), &Nonce::new(flow.nonce.clone())) {
        Ok(claims) => Ok(Ok(claims.clone())),
        Err(error) => {
            tracing::warn!("ID token refused: {error}");
            Ok(Err(Problem::Invalid))
        }
    }
}

/// The account of the person. Only the issuer and the subject decide, never a name or an email address.
async fn who(pool: &PgPool, provider: &Provider, flow: &Flow, claims: &Claims) -> Outcome<User> {
    let subject = claims.subject().as_str();
    let known: Option<User> = sqlx::query_as("SELECT * FROM users WHERE provider_id = $1 AND subject = $2")
        .bind(provider.id)
        .bind(subject)
        .fetch_optional(pool)
        .await?;
    if let Some(invite) = &flow.invite_hash {
        if known.is_some() {
            return Ok(Err(Problem::OtherAccount));
        }
        let invited: Option<User> = sqlx::query_as(
            "SELECT u.* FROM one_time_codes c JOIN users u ON u.id = c.user_id \
             WHERE c.code_hash = $1 AND c.provider_id = $2 AND c.used_at IS NULL AND c.expires_at > now()",
        )
        .bind(invite)
        .bind(provider.id)
        .fetch_optional(pool)
        .await?;
        return Ok(invited.ok_or(Problem::Expired));
    }
    match known {
        Some(user) => Ok(Ok(user)),
        None if provider.sign_up => {
            let Some(Ok(username)) = claims.preferred_username().map(|name| valid_username(name.as_str())) else {
                return Ok(Err(Problem::NameUnusable));
            };
            let full_name = claims.name().and_then(|names| names.get(None)).map(|name| name.as_str());
            let created = sign_up(pool, (provider.id, &provider.name), &username, full_name, subject).await?;
            Ok(created.ok_or(Problem::NameTaken))
        }
        None => Ok(Err(Problem::NotInvited)),
    }
}

/// Creates an ordinary account at the first sign-in. A name that is taken is never joined with its account.
/// The provider is given by its ID and name, and a taken name as `None`.
pub async fn sign_up(
    pool: &PgPool,
    (provider, provider_name): (Uuid, &str),
    username: &str,
    full_name: Option<&str>,
    subject: &str,
) -> Result<Option<User>, ApiError> {
    let display_name = full_name.and_then(printable_name).unwrap_or(username);
    let mut transaction = pool.begin().await?;
    let created: Option<User> = sqlx::query_as(
        "INSERT INTO users (id, username, display_name, is_admin, provider_id, subject) VALUES ($1, $2, $3, false, $4, $5) \
         ON CONFLICT DO NOTHING RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(username)
    .bind(display_name)
    .bind(provider)
    .bind(subject)
    .fetch_optional(&mut *transaction)
    .await?;
    let (action, scope, changes) = match created {
        Some(_) => (
            "user.create",
            "users",
            json!({ "display_name": display_name, "is_admin": false, "provider": provider_name }),
        ),
        None => (
            "session.refused",
            "sessions",
            sessions::with_client(json!({ "reason": "name taken", "provider": provider_name })),
        ),
    };
    let event = Event {
        actor: None,
        action,
        scope,
        target: username,
        changes,
    };
    audit::record_own(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(created)
}

// The confirmation

/// The sign-in that waits for the confirmation in this browser, with its account.
async fn waiting(pool: &PgPool, headers: &HeaderMap) -> Result<(Flow, User), ApiError> {
    let flow: Flow =
        sqlx::query_as("SELECT * FROM sign_in_flows WHERE browser_hash = $1 AND user_id IS NOT NULL AND confirmed_at IS NULL AND expires_at > now()")
            .bind(browser_hash(headers))
            .fetch_optional(pool)
            .await?
            .ok_or(EXPIRED)?;
    let user = sqlx::query_as("SELECT * FROM users WHERE id = $1")
        .bind(flow.user_id)
        .fetch_optional(pool)
        .await?
        .ok_or(EXPIRED)?;
    Ok((flow, user))
}

/// What the person has to know before the confirmation.
pub async fn pending(State(pool): State<PgPool>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let (flow, user) = waiting(&pool, &headers).await?;
    let device = flow
        .is_client()
        .then(|| json!({ "id": flow.device_id, "name": flow.device_name, "address": flow.device_address }));
    Ok(Json(json!({
        "flow": flow.name(),
        "provider": providers::find(&pool, flow.provider_id).await?.name,
        "username": user.username,
        "display_name": user.display_name,
        "device": device,
        // The account changes from its password to the provider.
        "binds": flow.invite_hash.is_some(),
        "by": user.factor().map(|factor| factor.name()),
    })))
}

pub async fn cancel(State(pool): State<PgPool>, headers: HeaderMap) -> Result<StatusCode, ApiError> {
    let (flow, _) = waiting(&pool, &headers).await?;
    delete(&pool, &flow).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Confirmation {
    /// The sign-in that the page showed. The browser may have come back with another one since then.
    flow: String,
    /// The code of the second factor, when the account has one.
    code: Option<String>,
}

/// Opens the console, or lets the waiting client have its session.
pub async fn confirm(State(pool): State<PgPool>, keys: Keys, headers: HeaderMap, Input(input): Input<Confirmation>) -> Result<Response, ApiError> {
    const NO_CODE: ApiError = ApiError::Unauthorized("Enter the code of your second factor");
    let (flow, user) = waiting(&pool, &headers).await?;
    if input.flow != flow.name() {
        return Err(EXPIRED);
    }
    let provider = providers::find(&pool, flow.provider_id).await?;
    let (mut transaction, user) = if user.factor().is_some() {
        let reference = sessions::cookie(&headers, COOKIE).ok_or(EXPIRED)?;
        sessions::finish_step(&pool, &keys, PROVIDER_STEP, reference, &input.code.ok_or(NO_CODE)?).await?
    } else {
        // The console opens without one, so that the person can set it up there.
        if flow.is_client() && !provider.checks_factor {
            sessions::refuse_without_factor(&pool, &user).await?;
        }
        let mut transaction = pool.begin().await?;
        let user = accounts::lock_user(&mut transaction, user.id).await?;
        if user.factor().is_some() {
            return Err(EXPIRED);
        }
        (transaction, user)
    };
    // Only one of two parallel confirmations finds it. A change of the account has deleted it.
    let taken =
        sqlx::query("UPDATE sign_in_flows SET confirmed_at = now() WHERE state_hash = $1 AND user_id = $2 AND confirmed_at IS NULL AND expires_at > now()")
            .bind(&flow.state_hash)
            .bind(user.id)
            .execute(&mut *transaction)
            .await?;
    if taken.rows_affected() == 0 || user.disabled_at.is_some() {
        return Err(EXPIRED);
    }
    let user = match &flow.invite_hash {
        Some(invite) => bind(&mut transaction, (provider.id, &provider.name), user, invite, flow.subject.as_deref()).await?,
        None if user.provider_id == Some(provider.id) && user.subject == flow.subject => user,
        None => return Err(EXPIRED),
    };
    follow_groups(&mut transaction, provider.id, &user, &flow.groups).await?;
    if flow.is_client() {
        transaction.commit().await?;
        return Ok(Json(json!({})).into_response());
    }
    let elsewhere = Elsewhere {
        factor: provider.checks_factor,
        authenticated_at: flow.authenticated_at,
    };
    sessions::open_console(transaction, &user, elsewhere).await
}

/// Moves a locked account from its password to the person at the provider.
pub async fn bind(
    connection: &mut PgConnection,
    (provider, provider_name): (Uuid, &str),
    user: User,
    invite: &[u8],
    subject: Option<&str>,
) -> Result<User, ApiError> {
    const OTHER_ACCOUNT: ApiError = ApiError::Conflict("This person already has another account here");
    let used = sqlx::query(
        "UPDATE one_time_codes SET used_at = now() WHERE code_hash = $1 AND user_id = $2 AND provider_id = $3 AND used_at IS NULL AND expires_at > now()",
    )
    .bind(invite)
    .bind(user.id)
    .bind(provider)
    .execute(&mut *connection)
    .await?;
    if used.rows_affected() == 0 {
        return Err(accounts::INVALID_CODE);
    }
    if user.is_admin {
        // Two administrators who do this at the same time wait for each other. PostgreSQL then ends one of them.
        accounts::lock_admins(connection).await?;
        if !accounts::local_admin_left(connection, user.id).await? {
            return Err(accounts::LAST_LOCAL_ADMIN);
        }
    }
    let bound = sqlx::query_as("UPDATE users SET password_hash = NULL, provider_id = $2, subject = $3 WHERE id = $1 RETURNING *")
        .bind(user.id)
        .bind(provider)
        .bind(subject)
        .fetch_one(&mut *connection)
        .await;
    let bound: User = match bound {
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => return Err(OTHER_ACCOUNT),
        other => other?,
    };
    accounts::revoke_sessions(connection, bound.id, None).await?;
    let event = Event {
        actor: Some((bound.id, &bound.username)),
        action: "user.bind",
        scope: "users",
        target: &bound.username,
        changes: json!({ "provider": provider_name }),
    };
    audit::record(connection, event).await?;
    Ok(bound)
}

/// Makes the memberships in the mapped groups match what the provider said. All other groups stay as they are.
pub async fn follow_groups(connection: &mut PgConnection, provider: Uuid, user: &User, named: &[String]) -> Result<(), ApiError> {
    let mapped: Vec<(Uuid, bool)> = sqlx::query_as(
        "SELECT user_group_id, bool_or(name = ANY($2)) FROM provider_groups WHERE provider_id = $1 GROUP BY user_group_id ORDER BY user_group_id",
    )
    .bind(provider)
    .bind(named)
    .fetch_all(&mut *connection)
    .await?;
    let actor = Some((user.id, user.username.as_str()));
    for (group, belongs) in mapped {
        if belongs {
            groups::join(connection, actor, group, user).await?;
        } else {
            groups::leave(connection, actor, group, user).await?;
        }
    }
    Ok(())
}

// The stock client

#[derive(Deserialize)]
pub struct Asked {
    #[serde(default)]
    code: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    uuid: String,
}

/// The stock client asks each second. Only the device that started gets the session, and only once.
pub async fn poll(State(pool): State<PgPool>, Query(asked): Query<Asked>) -> Result<Json<Value>, ApiError> {
    const ENDED: ApiError = ApiError::Unauthorized("The sign-in was refused or took too long. Try again.");
    let found: Option<(Option<Uuid>, bool)> = sqlx::query_as(
        "SELECT user_id, confirmed_at IS NOT NULL FROM sign_in_flows WHERE code_hash = $1 AND device_id = $2 AND device_uuid = $3 AND expires_at > now()",
    )
    .bind(secrets::digest(&asked.code))
    .bind(&asked.id)
    .bind(&asked.uuid)
    .fetch_optional(&pool)
    .await?;
    let user = match found {
        Some((Some(user), true)) => user,
        Some(_) => return Ok(Json(json!({ "error": PENDING }))),
        None => return Err(ENDED),
    };
    let mut transaction = pool.begin().await?;
    let user = accounts::lock_user(&mut transaction, user).await?;
    let flow: Flow = sqlx::query_as("DELETE FROM sign_in_flows WHERE code_hash = $1 AND user_id = $2 RETURNING *")
        .bind(secrets::digest(&asked.code))
        .bind(user.id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ENDED)?;
    let factor: bool = sqlx::query_scalar("SELECT checks_factor FROM identity_providers WHERE id = $1")
        .bind(flow.provider_id)
        .fetch_one(&mut *transaction)
        .await?;
    let elsewhere = Elsewhere {
        factor,
        authenticated_at: flow.authenticated_at,
    };
    let token = sessions::open(&mut transaction, &user, Kind::Client, elsewhere).await?;
    let text = |value: &Option<String>| value.clone().unwrap_or_default();
    let (name, os) = (text(&flow.device_name), text(&flow.device_os));
    devices::add(&mut transaction, &user, &asked.id, &asked.uuid, &name, &os).await?;
    transaction.commit().await?;
    let mut view = client::view(&user);
    // The client refuses the answer without it.
    view["info"] = json!({});
    Ok(Json(json!({ "type": "access_token", "access_token": token, "user": view })))
}
