//! OpenID Connect providers: their settings and the requests to them (ADR-0018).

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::Json;
use axum::extract::{Extension, FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use openidconnect::core::{
    CoreAuthDisplay, CoreAuthPrompt, CoreErrorResponseType, CoreGenderClaim, CoreJsonWebKey, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm,
    CoreProviderMetadata, CoreRevocableToken, CoreRevocationErrorResponse, CoreTokenIntrospectionResponse, CoreTokenType,
};
use openidconnect::url::Url;
use openidconnect::{
    AdditionalClaims, AsyncHttpClient, Client, ClientId, ClientSecret, EmptyExtraTokenFields, EndpointMaybeSet, EndpointNotSet, EndpointSet, HttpRequest,
    HttpResponse, IdTokenClaims, IdTokenFields, IssuerUrl, RedirectUrl, StandardErrorResponse, StandardTokenResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction};
use ureq::Agent;
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, parse_pem};
use uuid::Uuid;

use crate::accounts::{self, printable_name};
use crate::audit::{self, Event, REDACTED};
use crate::device_proof::PublicAddress;
use crate::http::{ApiError, Input};
use crate::second_factor::{self, Keys};
use crate::sessions::Admin;
use crate::vault::{self, Keyring, Kind};

/// For one request. Someone waits for the answer.
const PATIENCE: Duration = Duration::from_secs(10);
const MAX_ANSWER_BYTES: u64 = 1024 * 1024;
const MAX_ISSUER_BYTES: usize = 512;
const MAX_LOGIN_BYTES: usize = 1024;
const MAX_GROUP_NAME_BYTES: usize = 256;
const CALLBACK: &str = "/admin/v1/oidc/callback";
/// The part of an Entra ID issuer that stands for the accounts of every tenant.
const ALL_TENANTS: [&str; 3] = ["common", "organizations", "consumers"];

pub const NOT_REACHED: ApiError = ApiError::Unavailable("The provider cannot be reached or gave a wrong answer. Try again later.");
const EXISTS: ApiError = ApiError::Conflict("A provider with this name or issuer already exists");

/// The groups are the only claim that is not part of the standard.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Groups {
    #[serde(default)]
    pub groups: Vec<String>,
}
impl AdditionalClaims for Groups {}

pub type Claims = IdTokenClaims<Groups, CoreGenderClaim>;
type Fields = IdTokenFields<Groups, EmptyExtraTokenFields, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm>;
/// The service as the provider knows it, with the addresses of the provider.
pub type Service = Client<
    Groups,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>,
    StandardTokenResponse<Fields, CoreTokenType>,
    CoreTokenIntrospectionResponse,
    CoreRevocableToken,
    CoreRevocationErrorResponse,
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

/// The certificates that are trusted for providers instead of those of the operating system.
#[derive(Clone)]
pub struct Authority(Arc<Vec<Certificate<'static>>>);

impl Authority {
    pub fn from_pem(pem: &str) -> anyhow::Result<Self> {
        let mut certificates: Vec<Certificate<'static>> = Vec::new();
        for item in parse_pem(pem.as_bytes()) {
            if let PemItem::Certificate(certificate) = item? {
                certificates.push(certificate);
            }
        }
        anyhow::ensure!(!certificates.is_empty(), "there is no certificate in the file");
        Ok(Self(Arc::new(certificates)))
    }

    pub fn certificates(&self) -> impl Iterator<Item = &[u8]> {
        self.0.iter().map(Certificate::der)
    }
}

/// Sends requests to providers, only encrypted and without following redirects.
#[derive(Clone)]
pub struct Requests(Agent);

/// Why a request had no answer. It has no address and no secret.
#[derive(Debug)]
pub struct Failed(String);

impl std::fmt::Display for Failed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Failed {}

impl Requests {
    fn new(authority: Option<&Authority>) -> Self {
        let roots = authority.map_or(RootCerts::PlatformVerifier, |Authority(certificates)| RootCerts::Specific(certificates.clone()));
        let agent = Agent::config_builder()
            .tls_config(TlsConfig::builder().root_certs(roots).build())
            .https_only(true)
            .timeout_global(Some(PATIENCE))
            .max_redirects(0)
            .http_status_as_error(false)
            .build();
        Self(agent.into())
    }

    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, Failed> {
        let agent = self.0.clone();
        let answer = tokio::task::spawn_blocking(move || {
            let (parts, mut body) = agent.run(request)?.into_parts();
            let body = body.with_config().limit(MAX_ANSWER_BYTES).read_to_vec()?;
            Ok::<_, ureq::Error>(HttpResponse::from_parts(parts, body))
        });
        answer
            .await
            .map_err(|error| Failed(error.to_string()))?
            .map_err(|error| Failed(error.to_string()))
    }
}

impl<'c> AsyncHttpClient<'c> for Requests {
    type Error = Failed;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, Failed>> + Send + 'c>>;

    fn call(&'c self, request: HttpRequest) -> Self::Future {
        Box::pin(self.send(request))
    }
}

#[derive(FromRow)]
pub struct Provider {
    pub id: Uuid,
    pub name: String,
    pub issuer: String,
    client_id: String,
    pub sign_up: bool,
    pub checks_factor: bool,
}

/// What requests to a provider need from the request to this service.
pub struct Providers {
    keys: Keys,
    address: Option<PublicAddress>,
    pub requests: Requests,
}

impl FromRequestParts<PgPool> for Providers {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &PgPool) -> Result<Self, ApiError> {
        Ok(Self {
            keys: parts.extensions.get::<Arc<Keyring>>().cloned().map(Extension),
            address: parts.extensions.get().cloned(),
            requests: Requests::new(parts.extensions.get()),
        })
    }
}

impl Providers {
    /// Where every provider sends the browser back to.
    fn callback(&self) -> Option<String> {
        self.address.as_ref().map(|PublicAddress(address)| format!("{address}{CALLBACK}"))
    }

    /// Asks the provider for its addresses and keys. Nothing is kept, so a changed key counts at once.
    async fn discover(&self, issuer: &str) -> Result<CoreProviderMetadata, ApiError> {
        let issuer = IssuerUrl::new(issuer.to_owned()).map_err(anyhow::Error::from)?;
        let metadata = CoreProviderMetadata::discover_async(issuer, &self.requests).await.map_err(|error| {
            tracing::warn!("provider not usable: {:#}", anyhow::Error::from(error));
            NOT_REACHED
        })?;
        // The console and the stock client open this address. Another scheme could start a program.
        if metadata.authorization_endpoint().url().scheme() != "https" {
            tracing::warn!("provider not usable: its sign-in page is not an https:// address");
            return Err(NOT_REACHED);
        }
        Ok(metadata)
    }

    pub async fn connect(&self, pool: &PgPool, provider: &Provider) -> Result<Service, ApiError> {
        const NO_ADDRESS: ApiError = ApiError::Conflict("The service has no public address, so providers do not work. Ask an administrator.");
        let callback = RedirectUrl::new(self.callback().ok_or(NO_ADDRESS)?).map_err(anyhow::Error::from)?;
        let secret = second_factor::keyring(&self.keys)?
            .get(&mut *pool.acquire().await?, Kind::Oidc, provider.id)
            .await?
            .context("the provider has no secret")?;
        let secret = ClientSecret::new(String::from_utf8(secret).map_err(anyhow::Error::from)?);
        let metadata = self.discover(&provider.issuer).await?;
        Ok(Client::from_provider_metadata(metadata, ClientId::new(provider.client_id.clone()), Some(secret)).set_redirect_uri(callback))
    }
}

pub async fn find(pool: &PgPool, id: Uuid) -> Result<Provider, ApiError> {
    sqlx::query_as("SELECT * FROM identity_providers WHERE id = $1 AND issuer IS NOT NULL")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or(ApiError::NotFound)
}

/// Those with a page of their own. The directory has none.
pub async fn names(pool: &PgPool) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT name FROM identity_providers WHERE issuer IS NOT NULL ORDER BY lower(name)")
        .fetch_all(pool)
        .await
}

// Settings

#[derive(Deserialize, FromRow, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    pub name: String,
    user_group_id: Uuid,
}

pub fn usable(text: &str, longest: usize) -> bool {
    !text.is_empty() && text.len() <= longest && !text.chars().any(char::is_control)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    name: String,
    issuer: String,
    client_id: String,
    /// Left out to keep the saved one.
    secret: Option<String>,
    sign_up: bool,
    checks_factor: bool,
    groups: Vec<Mapping>,
}

impl Wanted {
    fn check(mut self) -> Result<Self, ApiError> {
        const NAME: ApiError = ApiError::BadRequest("The name must have 1 to 128 characters and no slash");
        // The stock client cuts the name at a slash.
        self.name = printable_name(&self.name).filter(|name| !name.contains('/')).ok_or(NAME)?.to_owned();
        let url = Url::parse(&self.issuer).ok().filter(|url| {
            url.scheme() == "https"
                && url.query().is_none()
                && url.fragment().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && self.issuer.len() <= MAX_ISSUER_BYTES
        });
        let Some(url) = url else {
            return Err(ApiError::BadRequest("The issuer must be an https:// address without a query"));
        };
        let tenant = url.path_segments().and_then(|mut parts| parts.next()).unwrap_or_default();
        let is_entra = url.host_str().is_some_and(|host| host.contains("microsoftonline"));
        if is_entra && ALL_TENANTS.iter().any(|all| tenant.eq_ignore_ascii_case(all)) {
            return Err(ApiError::BadRequest(
                "This issuer stands for every tenant. Enter the issuer of your own tenant, with its ID.",
            ));
        }
        if !usable(&self.client_id, MAX_LOGIN_BYTES) || !self.secret.iter().all(|secret| usable(secret, MAX_LOGIN_BYTES)) {
            return Err(ApiError::BadRequest("The client ID or secret is empty, too long or has control characters"));
        }
        if !self.groups.iter().all(|group| usable(&group.name, MAX_GROUP_NAME_BYTES)) {
            return Err(ApiError::BadRequest("The name of a group is empty, too long or has control characters"));
        }
        Ok(self)
    }

    fn changes(&self) -> Value {
        let mut changes = json!({
            "issuer": self.issuer, "client_id": self.client_id, "sign_up": self.sign_up,
            "checks_factor": self.checks_factor, "groups": self.groups,
        });
        if self.secret.is_some() {
            changes["secret"] = REDACTED.into();
        }
        changes
    }

    /// Saves what is not in the row of the provider.
    async fn save_rest(&self, transaction: &mut Transaction<'static, Postgres>, keys: &Keys, id: Uuid) -> Result<(), ApiError> {
        if let Some(secret) = &self.secret {
            second_factor::keyring(keys)?.put(transaction, Kind::Oidc, id, secret.as_bytes()).await?;
        }
        save_groups(transaction, id, &self.groups).await
    }
}

pub async fn save_groups(connection: &mut PgConnection, id: Uuid, groups: &[Mapping]) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM provider_groups WHERE provider_id = $1")
        .bind(id)
        .execute(&mut *connection)
        .await?;
    for group in groups {
        let added = sqlx::query(
            "INSERT INTO provider_groups (provider_id, name, user_group_id) SELECT $1, $2, id FROM user_groups WHERE id = $3 FOR KEY SHARE \
             ON CONFLICT (provider_id, name, user_group_id) DO UPDATE SET name = excluded.name",
        )
        .bind(id)
        .bind(&group.name)
        .bind(group.user_group_id)
        .execute(&mut *connection)
        .await?;
        if added.rows_affected() == 0 {
            return Err(ApiError::BadRequest("One of the user groups does not exist"));
        }
    }
    Ok(())
}

pub async fn groups_of(pool: &PgPool, id: Uuid) -> sqlx::Result<Vec<Mapping>> {
    sqlx::query_as("SELECT name, user_group_id FROM provider_groups WHERE provider_id = $1 ORDER BY name, user_group_id")
        .bind(id)
        .fetch_all(pool)
        .await
}

pub async fn count_accounts(connection: &mut PgConnection, id: Uuid) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM users WHERE provider_id = $1")
        .bind(id)
        .fetch_one(connection)
        .await
}

pub async fn record(connection: &mut PgConnection, admin: &Admin, action: &'static str, name: &str, changes: Value) -> sqlx::Result<()> {
    let event = Event {
        actor: admin.actor(),
        action,
        scope: "providers",
        target: name,
        changes,
    };
    audit::record(connection, event).await
}

/// Everything but the secrets.
pub async fn list(_: Admin, State(pool): State<PgPool>, providers: Providers) -> Result<Json<Value>, ApiError> {
    let found: Vec<Provider> = sqlx::query_as("SELECT * FROM identity_providers WHERE issuer IS NOT NULL ORDER BY lower(name)")
        .fetch_all(&pool)
        .await?;
    let mut items = Vec::new();
    for provider in found {
        let groups = groups_of(&pool, provider.id).await?;
        let accounts = count_accounts(&mut *pool.acquire().await?, provider.id).await?;
        items.push(json!({
            "id": provider.id, "name": provider.name, "issuer": provider.issuer, "client_id": provider.client_id,
            "sign_up": provider.sign_up, "checks_factor": provider.checks_factor, "groups": groups, "accounts": accounts,
        }));
    }
    Ok(Json(
        json!({ "callback": providers.callback(), "ready": providers.keys.is_some(), "items": items }),
    ))
}

pub async fn create(
    admin: Admin,
    providers: Providers,
    State(pool): State<PgPool>,
    Input(wanted): Input<Wanted>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let wanted = wanted.check()?;
    if wanted.secret.is_none() {
        return Err(ApiError::BadRequest("Enter the secret that the provider gave for this service"));
    }
    let taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM identity_providers WHERE lower(name) = lower($1) OR issuer = $2)")
        .bind(&wanted.name)
        .bind(&wanted.issuer)
        .fetch_one(&pool)
        .await?;
    if taken {
        return Err(EXISTS);
    }
    // A wrong issuer shows now and not at the first sign-in.
    providers.discover(&wanted.issuer).await?;

    let id = Uuid::new_v4();
    let mut transaction = pool.begin().await?;
    let created = sqlx::query(
        "INSERT INTO identity_providers (id, name, issuer, client_id, sign_up, checks_factor) VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(&wanted.name)
    .bind(&wanted.issuer)
    .bind(&wanted.client_id)
    .bind(wanted.sign_up)
    .bind(wanted.checks_factor)
    .execute(&mut *transaction)
    .await?;
    if created.rows_affected() == 0 {
        return Err(EXISTS);
    }
    wanted.save_rest(&mut transaction, &providers.keys, id).await?;
    record(&mut transaction, &admin, "provider.create", &wanted.name, wanted.changes()).await?;
    transaction.commit().await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

pub async fn update(admin: Admin, keys: Keys, State(pool): State<PgPool>, Path(id): Path<Uuid>, Input(wanted): Input<Wanted>) -> Result<StatusCode, ApiError> {
    let wanted = wanted.check()?;
    let mut transaction = pool.begin().await?;
    let before: Provider = sqlx::query_as("SELECT * FROM identity_providers WHERE id = $1 AND issuer IS NOT NULL FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ApiError::NotFound)?;
    if before.issuer != wanted.issuer {
        return Err(ApiError::Conflict("The accounts belong to this issuer. Add another provider instead."));
    }
    let changed = sqlx::query("UPDATE identity_providers SET name = $2, client_id = $3, sign_up = $4, checks_factor = $5 WHERE id = $1")
        .bind(id)
        .bind(&wanted.name)
        .bind(&wanted.client_id)
        .bind(wanted.sign_up)
        .bind(wanted.checks_factor)
        .execute(&mut *transaction)
        .await;
    match changed {
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => return Err(EXISTS),
        other => other?,
    };
    wanted.save_rest(&mut transaction, &keys, id).await?;
    record(&mut transaction, &admin, "provider.update", &wanted.name, wanted.changes()).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let provider = find(&pool, id).await?;
    forget(&pool, &admin, provider.id, Kind::Oidc).await
}

/// Its accounts stay, but nobody can sign in to them until an administrator invites them again.
pub async fn forget(pool: &PgPool, admin: &Admin, id: Uuid, secret: Kind) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    // Accounts before the provider, as every sign-in locks them.
    sqlx::query("SELECT id FROM users WHERE provider_id = $1 ORDER BY id FOR UPDATE")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    let name: String = sqlx::query_scalar("SELECT name FROM identity_providers WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ApiError::NotFound)?;
    let users: Vec<Uuid> = sqlx::query_scalar("UPDATE users SET provider_id = NULL, subject = NULL, absent_since = NULL WHERE provider_id = $1 RETURNING id")
        .bind(id)
        .fetch_all(&mut *transaction)
        .await?;
    for user in &users {
        accounts::revoke_sessions(&mut transaction, *user, None).await?;
    }
    vault::remove(&mut transaction, secret, id).await?;
    sqlx::query("DELETE FROM identity_providers WHERE id = $1")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    record(&mut transaction, admin, "provider.delete", &name, json!({ "accounts": users.len() })).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
