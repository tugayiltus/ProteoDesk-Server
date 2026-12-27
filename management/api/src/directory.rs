//! Sign-in through a directory over LDAP, and the regular check of its accounts (ADR-0018).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use axum::Json;
use axum::extract::{ConnectInfo, Extension, FromRequestParts, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use ldap3::{Ldap, LdapConnAsync, LdapConnSettings, LdapError, LdapResult, Scope, SearchEntry, SearchOptions, ldap_escape, parse_filter};
use openidconnect::url::Url;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, RootCertStore};
use rustls_platform_verifier::BuilderVerifierExt;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::{self, User, printable_name, valid_username};
use crate::audit::{self, Event, REDACTED};
use crate::http::{ApiError, Input};
use crate::providers::{self, Authority, Mapping, usable};
use crate::second_factor::{self, Keys};
use crate::sessions::{self, Admin};
use crate::vault::{Keyring, Kind};
use crate::{openid, secrets};

/// For all requests of one sign-in, or for one person in the regular check.
const PATIENCE: Duration = Duration::from_secs(8);
const CHECK_EVERY: Duration = Duration::from_secs(15 * 60);
const MAX_SILENCE_HOURS: i32 = 24;
const MAX_TEXT_BYTES: usize = 1024;
const MAX_ATTRIBUTE_BYTES: usize = 64;

/// The name of a person in Active Directory, as bytes. Other directories have `entryUUID`, as text.
const BINARY_ID: &str = "objectGUID";
const TEXT_ID: &str = "entryUUID";
const DISPLAY_NAME: &str = "displayName";
const ACCOUNT_CONTROL: &str = "userAccountControl";
/// The bit of `userAccountControl` that marks a disabled account.
const DISABLED: i64 = 2;
/// When an Active Directory account ends, in steps of 100 nanoseconds since the year 1601.
const ACCOUNT_EXPIRES: &str = "accountExpires";
const NEVER_EXPIRES: [i64; 2] = [0, i64::MAX];
const EXPIRY_STEPS_PER_SECOND: i64 = 10_000_000;
const SECONDS_FROM_1601_TO_1970: i64 = 11_644_473_600;
/// Asks for no attributes.
const NOTHING: [&str; 1] = ["1.1"];
const ANYTHING: &str = "(objectClass=*)";

const SIZE_LIMIT_EXCEEDED: u32 = 4;
const NO_SUCH_OBJECT: u32 = 32;
const INVALID_NAME: u32 = 34;
const BUSY: u32 = 51;
const UNAVAILABLE: u32 = 52;

const NOT_REACHED: ApiError = ApiError::Unavailable("The directory cannot be reached or gave a wrong answer. Try again later.");
const EXISTS: ApiError = ApiError::Conflict("A provider with this name, or another directory, already exists");

/// What requests to the directory need from this service.
pub struct Access {
    keys: Keys,
    authority: Option<Authority>,
}

impl Access {
    /// Trusts only the given certificates, or those that the operating system trusts.
    pub fn new(keys: Option<Arc<Keyring>>, authority: Option<&str>) -> anyhow::Result<Self> {
        Ok(Self {
            keys: keys.map(Extension),
            authority: authority.map(Authority::from_pem).transpose()?,
        })
    }

    fn encryption(&self) -> anyhow::Result<ClientConfig> {
        let builder = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider())).with_safe_default_protocol_versions()?;
        let builder = match &self.authority {
            Some(authority) => {
                let mut roots = RootCertStore::empty();
                for certificate in authority.certificates() {
                    roots.add(CertificateDer::from(certificate))?;
                }
                builder.with_root_certificates(roots)
            }
            None => builder.with_platform_verifier()?,
        };
        Ok(builder.with_no_client_auth())
    }

    async fn password(&self, connection: &mut PgConnection, directory: Uuid) -> Result<String, ApiError> {
        let secret = second_factor::keyring(&self.keys)?.get(connection, Kind::Directory, directory).await?;
        Ok(String::from_utf8(secret.context("the password of the directory is missing")?).context("the password of the directory is not text")?)
    }
}

impl FromRequestParts<PgPool> for Access {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &PgPool) -> Result<Self, ApiError> {
        Ok(Self {
            keys: parts.extensions.get::<Arc<Keyring>>().cloned().map(Extension),
            authority: parts.extensions.get().cloned(),
        })
    }
}

#[derive(FromRow)]
pub struct Directory {
    id: Uuid,
    name: String,
    sign_up: bool,
    url: String,
    search_account: String,
    base: String,
    people: String,
    login_attribute: String,
    id_attribute: String,
    answered_at: OffsetDateTime,
}

const FIND: &str = "SELECT p.id, p.name, p.sign_up, d.* FROM identity_providers p JOIN directories d ON d.provider_id = p.id";

async fn find(pool: &PgPool) -> sqlx::Result<Option<Directory>> {
    sqlx::query_as(FIND).fetch_optional(pool).await
}

impl Directory {
    pub fn owns(&self, user: &User) -> bool {
        user.provider_id == Some(self.id)
    }

    fn by_login(&self, login: &str) -> String {
        format!("({}={})", self.login_attribute, ldap_escape(login))
    }

    fn by_subject(&self, subject: &str) -> String {
        if self.id_attribute == BINARY_ID {
            let (bytes, _) = subject.as_bytes().as_chunks::<2>();
            let value: String = bytes.iter().map(|[high, low]| format!("\\{}{}", char::from(*high), char::from(*low))).collect();
            return format!("({BINARY_ID}={value})");
        }
        format!("({TEXT_ID}={})", ldap_escape(subject))
    }
}

/// The directory that decides about sign-ins with this name. A local account and an account of another provider never ask it.
pub async fn responsible(pool: &PgPool, user: Option<&User>) -> sqlx::Result<Option<Directory>> {
    let directory = find(pool).await?;
    Ok(directory.filter(|directory| user.is_none_or(|user| directory.owns(user))))
}

// Requests

/// Why the directory gave no usable answer.
enum Trouble {
    Failed(LdapError),
    /// The name or the password of the search account is wrong.
    SearchAccount(LdapResult),
    Base(LdapResult),
    Encryption(anyhow::Error),
    NoGroup,
    /// Nobody could be found disabled.
    NoAccountControl,
}

impl From<LdapError> for Trouble {
    fn from(error: LdapError) -> Self {
        Self::Failed(error)
    }
}

impl From<tokio::time::error::Elapsed> for Trouble {
    fn from(error: tokio::time::error::Elapsed) -> Self {
        Self::Failed(error.into())
    }
}

impl Trouble {
    fn log(&self) {
        match self {
            Self::Failed(error) => tracing::warn!("directory not usable: {error}"),
            Self::SearchAccount(result) => tracing::warn!("the directory refused the search account: {result}"),
            Self::Base(result) => tracing::warn!("the directory did not let the search account read the base: {result}"),
            Self::Encryption(error) => tracing::warn!("no encryption for the directory: {error:#}"),
            Self::NoGroup => tracing::warn!("a mapped group is not in the directory"),
            Self::NoAccountControl => tracing::warn!("the search account cannot read {ACCOUNT_CONTROL} of a person"),
        }
    }

    /// For a person who signs in.
    fn hidden(self) -> ApiError {
        self.log();
        NOT_REACHED
    }

    /// For the administrator who enters the settings.
    fn shown(self) -> ApiError {
        self.log();
        match self {
            Self::Failed(_) | Self::Encryption(_) | Self::NoAccountControl => NOT_REACHED,
            Self::SearchAccount(_) => ApiError::BadRequest("The directory refused the search account. Check its full name and its password."),
            Self::Base(_) => ApiError::BadRequest("The search account cannot read the base of the search, or the base does not exist"),
            Self::NoGroup => {
                ApiError::BadRequest("One of the groups is not in the directory. Enter its full name, such as CN=Support,OU=Groups,DC=example,DC=com.")
            }
        }
    }
}

/// An enabled person.
struct Person {
    /// The full name of the entry. It changes when the person moves.
    dn: String,
    subject: String,
    login: Option<String>,
    full_name: Option<String>,
}

/// Attribute names have no case, and a value counts as text or as bytes depending on what it has.
fn value(entry: &SearchEntry, name: &str) -> Option<Vec<u8>> {
    let text = entry.attrs.iter().find(|(key, _)| key.eq_ignore_ascii_case(name));
    let bytes = entry.bin_attrs.iter().find(|(key, _)| key.eq_ignore_ascii_case(name));
    let text = text.and_then(|(_, values)| values.first()).map(|value| value.clone().into_bytes());
    text.or_else(|| bytes.and_then(|(_, values)| values.first()).cloned())
}

fn text(entry: &SearchEntry, name: &str) -> Option<String> {
    value(entry, name).and_then(|bytes| String::from_utf8(bytes).ok())
}

/// Whether an Active Directory account is disabled or over. What cannot be read as a number counts as closed.
fn closed(control: &str, expires: Option<&str>) -> bool {
    let disabled = control.parse::<i64>().map_or(true, |bits| bits & DISABLED != 0);
    let now = (OffsetDateTime::now_utc().unix_timestamp() + SECONDS_FROM_1601_TO_1970) * EXPIRY_STEPS_PER_SECOND;
    let over = expires.is_some_and(|end| end.parse::<i64>().map_or(true, |end| !NEVER_EXPIRES.contains(&end) && end <= now));
    disabled || over
}

/// A connection that is signed in as the search account.
struct Reader<'a> {
    ldap: Ldap,
    directory: &'a Directory,
}

impl<'a> Reader<'a> {
    async fn connect(access: &Access, directory: &'a Directory, password: &str) -> Result<Self, Trouble> {
        let encryption = access.encryption().map_err(Trouble::Encryption)?;
        let settings = LdapConnSettings::new().set_starttls(true).set_config(Arc::new(encryption));
        let (connection, mut ldap) = LdapConnAsync::with_settings(settings, &directory.url).await?;
        // Ends with the last use of `ldap`.
        ldap3::drive!(connection);
        let bound = ldap.simple_bind(&directory.search_account, password).await?;
        if bound.rc != 0 {
            return Err(Trouble::SearchAccount(bound));
        }
        let mut reader = Self { ldap, directory };
        // Without this, a search account that lost its rights would look like a directory without people.
        let base = reader.ldap.search(&directory.base, Scope::Base, ANYTHING, NOTHING).await?;
        if base.1.rc != 0 || base.0.is_empty() {
            return Err(Trouble::Base(base.1));
        }
        Ok(reader)
    }

    /// The only enabled person that matches, if there is exactly one.
    async fn person(&mut self, condition: &str) -> Result<Option<Person>, Trouble> {
        let directory = self.directory;
        let filter = format!("(&{}{condition})", directory.people);
        let wanted = [
            &directory.id_attribute,
            &directory.login_attribute,
            DISPLAY_NAME,
            ACCOUNT_CONTROL,
            ACCOUNT_EXPIRES,
        ];
        // One more than allowed shows that there are too many.
        let options = SearchOptions::new().sizelimit(2);
        let found = self
            .ldap
            .with_search_options(options)
            .search(&directory.base, Scope::Subtree, &filter, wanted)
            .await?;
        let (mut entries, result) = (found.0, found.1);
        if result.rc != 0 && result.rc != SIZE_LIMIT_EXCEEDED {
            return Err(Trouble::Base(result));
        }
        if entries.len() > 1 || result.rc == SIZE_LIMIT_EXCEEDED {
            tracing::warn!("the directory has more than one person for a user name, so nobody can use it");
            return Ok(None);
        }
        let Some(entry) = entries.pop().map(SearchEntry::construct) else {
            return Ok(None);
        };
        let closed = match text(&entry, ACCOUNT_CONTROL) {
            Some(control) => closed(&control, text(&entry, ACCOUNT_EXPIRES).as_deref()),
            None if directory.id_attribute == BINARY_ID => return Err(Trouble::NoAccountControl),
            None => false,
        };
        let subject = if directory.id_attribute == BINARY_ID {
            value(&entry, BINARY_ID).map(|bytes| secrets::hex(&bytes))
        } else {
            text(&entry, TEXT_ID)
        };
        let Some(subject) = subject.filter(|subject| !subject.is_empty()) else {
            tracing::warn!("a person in the directory has no {}", directory.id_attribute);
            return Ok(None);
        };
        Ok((!closed && !entry.dn.is_empty()).then(|| Person {
            subject,
            login: text(&entry, &directory.login_attribute),
            full_name: text(&entry, DISPLAY_NAME),
            dn: entry.dn,
        }))
    }

    /// The given groups that name the person as a member. A group that is gone has no members.
    async fn groups(&mut self, dn: &str, groups: &[String]) -> Result<Vec<String>, Trouble> {
        let dn = ldap_escape(dn);
        let filter = format!("(|(member={dn})(uniqueMember={dn}))");
        let mut named = Vec::new();
        for group in groups {
            let found = self.ldap.search(group, Scope::Base, &filter, NOTHING).await?;
            match found.1.rc {
                0 if !found.0.is_empty() => named.push(group.clone()),
                0 | NO_SUCH_OBJECT => {}
                _ => return Err(LdapError::from(found.1).into()),
            }
        }
        Ok(named)
    }

    async fn check_group(&mut self, group: &str) -> Result<(), Trouble> {
        let found = self.ldap.search(group, Scope::Base, ANYTHING, NOTHING).await?;
        match found.1.rc {
            0 if !found.0.is_empty() => Ok(()),
            0 | NO_SUCH_OBJECT | INVALID_NAME => Err(Trouble::NoGroup),
            _ => Err(LdapError::from(found.1).into()),
        }
    }

    /// Whether the directory takes the password of the person. The connection cannot be used for searches after that.
    async fn sign_in_as(mut self, dn: &str, password: &str) -> Result<bool, Trouble> {
        let bound = self.ldap.simple_bind(dn, password).await?;
        match bound.rc {
            0 => Ok(true),
            BUSY | UNAVAILABLE => Err(LdapError::from(bound).into()),
            _ => Ok(false),
        }
    }
}

struct Found {
    person: Person,
    groups: Vec<String>,
    /// Whether the password is right.
    right: bool,
}

async fn mapped_groups(pool: &PgPool, directory: &Directory) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT DISTINCT name FROM provider_groups WHERE provider_id = $1")
        .bind(directory.id)
        .fetch_all(pool)
        .await
}

/// Finds a person and checks the password.
async fn ask(pool: &PgPool, access: &Access, directory: &Directory, condition: &str, password: &str) -> Result<Option<Found>, ApiError> {
    // A directory takes a name without a password as a visitor and says yes.
    if password.is_empty() {
        return Ok(None);
    }
    let mapped = mapped_groups(pool, directory).await?;
    let secret = access.password(&mut *pool.acquire().await?, directory.id).await?;
    let answer = async {
        let mut reader = Reader::connect(access, directory, &secret).await?;
        let Some(person) = reader.person(condition).await? else {
            return Ok(None);
        };
        let groups = reader.groups(&person.dn, &mapped).await?;
        let right = reader.sign_in_as(&person.dn, password).await?;
        Ok(Some(Found { person, groups, right }))
    };
    tokio::time::timeout(PATIENCE, answer)
        .await
        .map_err(Trouble::from)
        .flatten()
        .map_err(Trouble::hidden)
}

// Signing in

/// The account of the person with this name and password. A first sign-in can create it.
pub async fn sign_in(pool: &PgPool, access: &Access, directory: &Directory, username: &str, password: &str) -> Result<User, ApiError> {
    const NOT_INVITED: ApiError = ApiError::Forbidden("You have no account here yet. Ask an administrator for an invitation.");
    const NAME_TAKEN: ApiError = ApiError::Conflict("Your user name already belongs to another account here. Ask an administrator for an invitation.");
    const NAME_UNUSABLE: ApiError = ApiError::Conflict("Your user name has characters that cannot be used here. Ask an administrator for an invitation.");
    let Some(found) = ask(pool, access, directory, &directory.by_login(username), password).await? else {
        return Err(sessions::refused());
    };
    let person = &found.person;
    // Only the ID decides, because a name can move to someone else.
    let known: Option<User> = sqlx::query_as("SELECT * FROM users WHERE provider_id = $1 AND subject = $2")
        .bind(directory.id)
        .bind(&person.subject)
        .fetch_optional(pool)
        .await?;
    if let Some(user) = &known
        && (!found.right || user.disabled_at.is_some())
    {
        sessions::record_refusal(pool, user, if found.right { "disabled" } else { "wrong password" }).await?;
    }
    if !found.right || known.as_ref().is_some_and(|user| user.disabled_at.is_some()) {
        return Err(sessions::refused());
    }
    let user = match known {
        Some(user) => user,
        None if directory.sign_up => {
            let login = person.login.as_deref().and_then(|login| valid_username(login).ok()).ok_or(NAME_UNUSABLE)?;
            openid::sign_up(pool, (directory.id, &directory.name), &login, person.full_name.as_deref(), &person.subject)
                .await?
                .ok_or(NAME_TAKEN)?
        }
        None => {
            let event = Event {
                actor: None,
                action: "session.refused",
                scope: "sessions",
                target: username,
                changes: sessions::with_client(json!({ "reason": "not invited", "provider": directory.name })),
            };
            audit::record_own(&mut *pool.acquire().await?, event).await?;
            return Err(NOT_INVITED);
        }
    };
    let mut transaction = pool.begin().await?;
    let user = accounts::lock_user(&mut transaction, user.id).await?;
    if !directory.owns(&user) {
        return Err(sessions::refused());
    }
    openid::follow_groups(&mut transaction, directory.id, &user, &found.groups).await?;
    set_present(&mut transaction, &user).await?;
    transaction.commit().await?;
    Ok(user)
}

/// Checks the password of the owner of an account again.
pub async fn is_password(pool: &PgPool, access: &Access, directory: &Directory, user: &User, password: &str) -> Result<bool, ApiError> {
    let subject = user.subject.as_deref().unwrap_or_default();
    let found = ask(pool, access, directory, &directory.by_subject(subject), password).await?;
    Ok(found.is_some_and(|found| found.right))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acceptance {
    code: String,
    username: String,
    password: String,
}

/// Moves the invited account from its password to the person in the directory.
pub async fn accept_invite(
    State(pool): State<PgPool>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    access: Access,
    Input(input): Input<Acceptance>,
) -> Result<StatusCode, ApiError> {
    let code = secrets::digest(&input.code);
    let invited: Option<Uuid> = sqlx::query_scalar(
        "SELECT c.user_id FROM one_time_codes c JOIN directories d ON d.provider_id = c.provider_id \
         WHERE c.code_hash = $1 AND c.used_at IS NULL AND c.expires_at > now()",
    )
    .bind(&code)
    .fetch_optional(&pool)
    .await?;
    let (Some(id), Some(directory)) = (invited, find(&pool).await?) else {
        return Err(accounts::INVALID_CODE);
    };
    let username = valid_username(&input.username).map_err(|_| sessions::refused())?;
    let attempts = sessions::attempts_of(address, &username);
    sessions::count_attempt(&pool, &attempts).await?;
    let found = ask(&pool, &access, &directory, &directory.by_login(&username), &input.password).await?;
    let found = found.filter(|found| found.right).ok_or_else(sessions::refused)?;
    sessions::forget_attempts(&pool, &attempts).await?;

    let mut transaction = pool.begin().await?;
    let user = accounts::lock_user(&mut transaction, id).await?;
    if user.disabled_at.is_some() {
        return Err(accounts::INVALID_CODE);
    }
    let user = openid::bind(&mut transaction, (directory.id, &directory.name), user, &code, Some(&found.person.subject)).await?;
    openid::follow_groups(&mut transaction, directory.id, &user, &found.groups).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// The regular check

/// Repeats the check for as long as the service runs.
pub async fn keep_checked(pool: PgPool, access: Access) {
    let access = Arc::new(access);
    let mut timer = tokio::time::interval(CHECK_EVERY);
    loop {
        timer.tick().await;
        check(&pool, &access).await;
    }
}

/// Ends the sessions of people who are not in the directory any more, and brings the mapped groups up to date.
/// When that fails for too long, for whatever reason, all sessions of the directory end.
pub async fn check(pool: &PgPool, access: &Arc<Access>) {
    // In its own task, because the library panics when an answer is malformed.
    let run = tokio::spawn({
        let (pool, access) = (pool.clone(), access.clone());
        async move { check_once(&pool, &access).await }
    });
    match run.await {
        Ok(Ok(())) => return,
        Ok(Err(error)) => tracing::error!("the check of the directory failed: {error:?}"),
        Err(error) => tracing::error!(%error, "the check of the directory broke off"),
    }
    if let Err(error) = end_after_silence(pool).await {
        tracing::error!("the sessions of the directory could not be ended: {error:?}");
    }
}

async fn people_of(pool: &PgPool, directory: &Directory) -> sqlx::Result<Vec<User>> {
    sqlx::query_as("SELECT * FROM users WHERE provider_id = $1 AND disabled_at IS NULL ORDER BY id")
        .bind(directory.id)
        .fetch_all(pool)
        .await
}

async fn check_once(pool: &PgPool, access: &Access) -> Result<(), ApiError> {
    let Some(directory) = find(pool).await? else {
        return Ok(());
    };
    let users = people_of(pool, &directory).await?;
    let secret = access.password(&mut *pool.acquire().await?, directory.id).await?;
    let reader = tokio::time::timeout(PATIENCE, Reader::connect(access, &directory, &secret)).await;
    let mut reader = reader.map_err(Trouble::from).flatten().map_err(Trouble::hidden)?;
    let mut people = Vec::new();
    let mut unreadable = None;
    for user in &users {
        let condition = directory.by_subject(user.subject.as_deref().unwrap_or_default());
        let person = tokio::time::timeout(PATIENCE, reader.person(&condition)).await;
        match person.map_err(Trouble::from).flatten() {
            Ok(Some(person)) => people.push((user, person)),
            // At once, so that nothing that cannot be read later keeps a session open.
            Ok(None) => set_absent(pool, &directory, user, "not in the directory").await?,
            Err(trouble @ Trouble::NoAccountControl) => unreadable = Some(trouble),
            Err(trouble) => return Err(trouble.hidden()),
        }
    }
    let mapped = mapped_groups(pool, &directory).await?;
    for (user, person) in people {
        let groups = tokio::time::timeout(PATIENCE, reader.groups(&person.dn, &mapped)).await;
        let groups = groups.map_err(Trouble::from).flatten().map_err(Trouble::hidden)?;
        let mut transaction = pool.begin().await?;
        let user = accounts::lock_user(&mut transaction, user.id).await?;
        if directory.owns(&user) {
            openid::follow_groups(&mut transaction, directory.id, &user, &groups).await?;
            set_present(&mut transaction, &user).await?;
        }
        transaction.commit().await?;
    }
    // Without everybody it was no complete answer.
    if let Some(trouble) = unreadable {
        return Err(trouble.hidden());
    }
    sqlx::query("UPDATE directories SET answered_at = now() WHERE provider_id = $1")
        .bind(directory.id)
        .execute(pool)
        .await?;
    Ok(())
}

async fn end_after_silence(pool: &PgPool) -> Result<(), ApiError> {
    let Some(directory) = find(pool).await? else {
        return Ok(());
    };
    let too_long: Option<bool> = sqlx::query_scalar("SELECT answered_at < now() - make_interval(hours => $2) FROM directories WHERE provider_id = $1")
        .bind(directory.id)
        .bind(MAX_SILENCE_HOURS)
        .fetch_optional(pool)
        .await?;
    if too_long == Some(true) {
        for user in people_of(pool, &directory).await? {
            set_absent(pool, &directory, &user, "the directory does not answer").await?;
        }
    }
    Ok(())
}

async fn set_present(connection: &mut PgConnection, user: &User) -> sqlx::Result<()> {
    sqlx::query("UPDATE users SET absent_since = NULL WHERE id = $1 AND absent_since IS NOT NULL")
        .bind(user.id)
        .execute(connection)
        .await?;
    Ok(())
}

/// Ends the sessions of the account and stops its API tokens. The account stays.
async fn set_absent(pool: &PgPool, directory: &Directory, user: &User, reason: &str) -> Result<(), ApiError> {
    let mut transaction = pool.begin().await?;
    let user = accounts::lock_user(&mut transaction, user.id).await?;
    if !directory.owns(&user) {
        return Ok(());
    }
    accounts::revoke_sessions(&mut transaction, user.id, None).await?;
    let new = sqlx::query("UPDATE users SET absent_since = now() WHERE id = $1 AND absent_since IS NULL")
        .bind(user.id)
        .execute(&mut *transaction)
        .await?;
    if new.rows_affected() > 0 {
        let event = Event {
            actor: None,
            action: "user.absent",
            scope: "users",
            target: &user.username,
            changes: json!({ "reason": reason, "provider": directory.name }),
        };
        audit::record_own(&mut transaction, event).await?;
    }
    transaction.commit().await?;
    Ok(())
}

// Settings

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    name: String,
    url: String,
    search_account: String,
    /// Left out to keep the saved one.
    password: Option<String>,
    base: String,
    people: String,
    login_attribute: String,
    id_attribute: String,
    sign_up: bool,
    groups: Vec<Mapping>,
}

impl Wanted {
    fn check(mut self) -> Result<Self, ApiError> {
        const NAME: ApiError = ApiError::BadRequest("The name must have 1 to 128 characters and no slash");
        self.name = printable_name(&self.name).filter(|name| !name.contains('/')).ok_or(NAME)?.to_owned();
        let is_address = Url::parse(&self.url).is_ok_and(|url| {
            matches!(url.scheme(), "ldaps" | "ldap")
                && url.host_str().is_some_and(|host| !host.is_empty())
                && matches!(url.path(), "" | "/")
                && url.query().is_none()
                && url.fragment().is_none()
                && url.username().is_empty()
                && url.password().is_none()
        });
        if !is_address || !usable(&self.url, MAX_TEXT_BYTES) {
            return Err(ApiError::BadRequest(
                "The address must be ldaps:// or ldap:// and a host, such as ldaps://dc1.example.com",
            ));
        }
        let texts = [&self.search_account, &self.base].into_iter().chain(&self.password);
        if !texts.into_iter().all(|text| usable(text, MAX_TEXT_BYTES)) {
            return Err(ApiError::BadRequest(
                "The search account, its password or the base is empty, too long or has control characters",
            ));
        }
        if !usable(&self.people, MAX_TEXT_BYTES) || !self.people.starts_with('(') || parse_filter(&self.people).is_err() {
            return Err(ApiError::BadRequest("The filter for people must be one LDAP filter in parentheses"));
        }
        let is_attribute = |name: &str| {
            name.len() <= MAX_ATTRIBUTE_BYTES
                && name.starts_with(|c: char| c.is_ascii_alphabetic())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        };
        if !is_attribute(&self.login_attribute) || ![BINARY_ID, TEXT_ID].contains(&self.id_attribute.as_str()) {
            return Err(ApiError::BadRequest("The attribute for the user name or for the ID cannot be used"));
        }
        if !self.groups.iter().all(|group| usable(&group.name, MAX_TEXT_BYTES)) {
            return Err(ApiError::BadRequest("The name of a group is empty, too long or has control characters"));
        }
        Ok(self)
    }

    fn changes(&self) -> Value {
        let mut changes = json!({
            "url": self.url, "search_account": self.search_account, "base": self.base, "people": self.people,
            "login_attribute": self.login_attribute, "id_attribute": self.id_attribute, "sign_up": self.sign_up, "groups": self.groups,
        });
        if self.password.is_some() {
            changes["password"] = REDACTED.into();
        }
        changes
    }

    fn directory(&self, id: Uuid) -> Directory {
        Directory {
            id,
            name: self.name.clone(),
            sign_up: self.sign_up,
            url: self.url.clone(),
            search_account: self.search_account.clone(),
            base: self.base.clone(),
            people: self.people.clone(),
            login_attribute: self.login_attribute.clone(),
            id_attribute: self.id_attribute.clone(),
            answered_at: OffsetDateTime::now_utc(),
        }
    }
}

/// Everything but the password.
pub async fn show(_: Admin, State(pool): State<PgPool>, access: Access) -> Result<Json<Value>, ApiError> {
    let ready = access.keys.is_some();
    let Some(directory) = find(&pool).await? else {
        return Ok(Json(json!({ "ready": ready, "directory": null })));
    };
    let groups = providers::groups_of(&pool, directory.id).await?;
    let accounts = providers::count_accounts(&mut *pool.acquire().await?, directory.id).await?;
    let answered_at = directory
        .answered_at
        .format(&time::format_description::well_known::Rfc3339)
        .context("a time cannot be written")?;
    let body = json!({
        "id": directory.id, "name": directory.name, "url": directory.url, "search_account": directory.search_account, "base": directory.base,
        "people": directory.people, "login_attribute": directory.login_attribute, "id_attribute": directory.id_attribute,
        "sign_up": directory.sign_up, "groups": groups, "accounts": accounts, "answered_at": answered_at,
    });
    Ok(Json(json!({ "ready": ready, "directory": body })))
}

/// Creates or changes the directory, after it answered with the new settings.
pub async fn save(admin: Admin, access: Access, State(pool): State<PgPool>, Input(wanted): Input<Wanted>) -> Result<StatusCode, ApiError> {
    const NO_PASSWORD: ApiError = ApiError::BadRequest("Enter the password of the search account. It is not kept when the address or the account changes.");
    let wanted = wanted.check()?;
    let keyring = second_factor::keyring(&access.keys)?;
    let mut transaction = pool.begin().await?;
    let before: Option<Directory> = sqlx::query_as(sqlx::AssertSqlSafe(format!("{FIND} FOR NO KEY UPDATE")))
        .fetch_optional(&mut *transaction)
        .await?;
    let id = before.as_ref().map_or_else(Uuid::new_v4, |before| before.id);
    let password = match (&wanted.password, &before) {
        (Some(password), _) => password.clone(),
        // The saved password must not go to a server that someone else enters.
        (None, Some(before)) if before.url == wanted.url && before.search_account == wanted.search_account => access.password(&mut transaction, id).await?,
        _ => return Err(NO_PASSWORD),
    };
    if let Some(before) = &before
        && before.id_attribute != wanted.id_attribute
        && providers::count_accounts(&mut transaction, id).await? > 0
    {
        return Err(ApiError::Conflict("The accounts of the directory are found by this ID, so it cannot change"));
    }

    let directory = wanted.directory(id);
    let answer = async {
        let mut reader = Reader::connect(&access, &directory, &password).await?;
        for group in &wanted.groups {
            reader.check_group(&group.name).await?;
        }
        Ok(())
    };
    let answer = tokio::time::timeout(PATIENCE, answer).await;
    answer.map_err(Trouble::from).flatten().map_err(Trouble::shown)?;

    let saved = sqlx::query(
        "INSERT INTO identity_providers (id, name, sign_up, checks_factor) VALUES ($1, $2, $3, false) \
         ON CONFLICT (id) DO UPDATE SET name = excluded.name, sign_up = excluded.sign_up",
    )
    .bind(id)
    .bind(&wanted.name)
    .bind(wanted.sign_up)
    .execute(&mut *transaction)
    .await;
    match saved {
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => return Err(EXISTS),
        other => other?,
    };
    sqlx::query(
        "INSERT INTO directories (provider_id, url, search_account, base, people, login_attribute, id_attribute) VALUES ($1, $2, $3, $4, $5, $6, $7) \
         ON CONFLICT (provider_id) DO UPDATE SET url = excluded.url, search_account = excluded.search_account, base = excluded.base, \
         people = excluded.people, login_attribute = excluded.login_attribute, id_attribute = excluded.id_attribute, answered_at = now()",
    )
    .bind(id)
    .bind(&wanted.url)
    .bind(&wanted.search_account)
    .bind(&wanted.base)
    .bind(&wanted.people)
    .bind(&wanted.login_attribute)
    .bind(&wanted.id_attribute)
    .execute(&mut *transaction)
    .await?;
    if let Some(password) = &wanted.password {
        keyring.put(&mut transaction, Kind::Directory, id, password.as_bytes()).await?;
    }
    providers::save_groups(&mut transaction, id, &wanted.groups).await?;
    let action = if before.is_some() { "provider.update" } else { "provider.create" };
    providers::record(&mut transaction, &admin, action, &wanted.name, wanted.changes()).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Its accounts stay, but nobody can sign in to them until an administrator invites them again.
pub async fn remove(admin: Admin, State(pool): State<PgPool>) -> Result<StatusCode, ApiError> {
    let directory = find(&pool).await?.ok_or(ApiError::NotFound)?;
    providers::forget(&pool, &admin, directory.id, Kind::Directory).await
}
