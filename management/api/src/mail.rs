//! Email over SMTP, always encrypted (ADR-0017).

use std::error::Error as _;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, FromRequestParts, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use lettre::message::{Mailbox, header::ContentType};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
use lettre::transport::smtp::extension::ClientId;
use lettre::transport::smtp::{self, AsyncSmtpTransport};
use lettre::{Address, AsyncTransport, Message, Tokio1Executor};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::audit::{self, Event};
use crate::http::{ApiError, Input};
use crate::second_factor::{self, Keys};
use crate::secrets;
use crate::sessions::{self, Admin};
use crate::vault::{self, Keyring, Kind};

/// For all tries of one message together. Someone waits for the answer.
const PATIENCE: Duration = Duration::from_secs(15);
const TRIES: usize = 3;
const PAUSE: Duration = Duration::from_millis(500);
const MAX_ADDRESS_BYTES: usize = 254;
const MAX_HOST_BYTES: usize = 253;
const MAX_LOGIN_BYTES: usize = 1024;
const NOT_CONFIGURED: ApiError = ApiError::Conflict("No mail server is set up. Ask an administrator.");

/// A certificate that is trusted for the mail server besides those of the operating system.
#[derive(Clone)]
pub struct Authority(Certificate);

impl Authority {
    pub fn from_pem(pem: &str) -> anyhow::Result<Self> {
        Ok(Self(Certificate::from_pem(pem.as_bytes())?))
    }
}

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
enum Security {
    /// Encrypted from the first byte.
    Tls,
    /// Encrypted before anything but the greeting. A server without it is refused.
    StartTls,
}

#[derive(FromRow, Serialize)]
pub struct Settings {
    host: String,
    port: i32,
    security: Security,
    username: Option<String>,
    sender: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    host: String,
    port: u16,
    security: Security,
    username: Option<String>,
    /// Left out to keep the saved one.
    password: Option<String>,
    sender: String,
}

pub fn valid_address(text: &str) -> Result<Address, ApiError> {
    text.parse()
        .ok()
        .filter(|_| text.len() <= MAX_ADDRESS_BYTES)
        .ok_or(ApiError::BadRequest("Enter one email address, such as name@example.com"))
}

/// Six digits, because the stock client takes exactly six characters.
pub fn new_code() -> anyhow::Result<String> {
    Ok(format!("{:06}", u64::from_be_bytes(secrets::random()?) % 1_000_000))
}

/// Six digits alone are guessed at once from their hash, so the reference is part of it.
pub fn code_hash(reference: &str, code: &str) -> Vec<u8> {
    let digits: String = code.chars().filter(char::is_ascii_digit).collect();
    secrets::digest(&format!("{reference}\n{digits}"))
}

pub fn code_text(purpose: &str, code: &str) -> String {
    format!(
        "Use this code to {purpose}:\r\n\r\n{code}\r\n\r\nIt works once and for five minutes. \
         If you did not ask for it, someone else knows your password. Change it.\r\n"
    )
}

async fn saved(pool: &PgPool) -> sqlx::Result<Option<Settings>> {
    sqlx::query_as("SELECT * FROM mail_settings").fetch_optional(pool).await
}

/// What sending needs from the request.
pub struct Mailer {
    pool: PgPool,
    keys: Keys,
    authority: Option<Authority>,
}

impl FromRequestParts<PgPool> for Mailer {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, pool: &PgPool) -> Result<Self, ApiError> {
        Ok(Self {
            pool: pool.clone(),
            keys: parts.extensions.get::<Arc<Keyring>>().cloned().map(Extension),
            authority: parts.extensions.get().cloned(),
        })
    }
}

impl Mailer {
    pub async fn is_ready(&self) -> sqlx::Result<bool> {
        Ok(saved(&self.pool).await?.is_some())
    }

    /// Sends a message that `account` caused. Holds no connection to the database while it waits.
    pub async fn send(&self, account: Uuid, to: Address, subject: &str, text: String) -> Result<(), ApiError> {
        let mut transaction = self.pool.begin().await?;
        // The lock keeps the server and the password of one version together.
        let settings: Settings = sqlx::query_as("SELECT * FROM mail_settings FOR SHARE")
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(NOT_CONFIGURED)?;
        let password = match settings.username {
            Some(_) => second_factor::keyring(&self.keys)?.get(&mut transaction, Kind::Smtp, Uuid::nil()).await?,
            None => None,
        };
        transaction.commit().await?;
        sessions::count_attempt(&self.pool, &secrets::digest(&format!("mail\n{account}"))).await?;

        let sender: Address = settings.sender.parse().map_err(anyhow::Error::from)?;
        let domain = sender.domain().to_owned();
        let message = Message::builder()
            .message_id(Some(format!("<{}@{domain}>", Uuid::new_v4())))
            .from(Mailbox::new(None, sender))
            .to(Mailbox::new(None, to))
            .subject(subject)
            .header(ContentType::TEXT_PLAIN)
            .body(text)
            .map_err(anyhow::Error::from)?;
        let mut parameters = TlsParameters::builder(settings.host.clone());
        if let Some(Authority(certificate)) = &self.authority {
            parameters = parameters.add_root_certificate(certificate.clone());
        }
        let parameters = parameters.build().map_err(anyhow::Error::from)?;
        let mut transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&settings.host)
            .port(u16::try_from(settings.port).map_err(anyhow::Error::from)?)
            .hello_name(ClientId::Domain(domain))
            .tls(match settings.security {
                Security::Tls => Tls::Wrapper(parameters),
                Security::StartTls => Tls::Required(parameters),
            });
        if let (Some(username), Some(password)) = (settings.username, password) {
            let password = String::from_utf8(password).map_err(anyhow::Error::from)?;
            transport = transport.credentials(Credentials::new(username, password));
        }
        deliver(&transport.build(), &message, PATIENCE).await.map_err(ApiError::Unavailable)
    }
}

/// Tries again while the reason may pass. The reasons go to people, so they hold nothing that the server said.
async fn deliver(transport: &AsyncSmtpTransport<Tokio1Executor>, message: &Message, patience: Duration) -> Result<(), &'static str> {
    let all = async {
        let mut tried = 1;
        loop {
            let Err(error) = transport.send(message.clone()).await else {
                return Ok(());
            };
            let (reason, may_pass) = explain(&error);
            // The text of the server can name the recipient, so only its number is logged.
            tracing::warn!(
                "email not sent, try {tried}: {reason} {}",
                error.status().map(|code| code.to_string()).unwrap_or_default()
            );
            if !may_pass || tried == TRIES {
                return Err(reason);
            }
            tried += 1;
            tokio::time::sleep(PAUSE).await;
        }
    };
    tokio::time::timeout(patience, all).await.unwrap_or_else(|_| {
        tracing::warn!("email not sent: no answer in time");
        Err("The mail server did not answer in time")
    })
}

/// The reason in words, and whether another try can help.
fn explain(error: &smtp::Error) -> (&'static str, bool) {
    const SIGN_IN_REFUSED: [&str; 3] = ["530", "534", "535"];
    if let Some(code) = error.status() {
        return if SIGN_IN_REFUSED.contains(&code.to_string().as_str()) {
            ("The mail server refused the user name or password", false)
        } else if error.is_permanent() {
            ("The mail server refused the message", false)
        } else {
            ("The mail server could not take the message now", true)
        };
    }
    let mut source = error.source();
    while let Some(cause) = source {
        let bad_data = |error: &std::io::Error| error.kind() == std::io::ErrorKind::InvalidData;
        if cause.downcast_ref().is_some_and(bad_data) {
            return (
                "The mail server has no valid certificate for this name, or does not use this kind of encryption",
                false,
            );
        }
        source = cause.source();
    }
    if error.is_client() || error.is_tls() {
        return ("The mail server does not offer the encryption that is needed", false);
    }
    ("The mail server cannot be reached", true)
}

pub async fn show(_: Admin, State(pool): State<PgPool>) -> Result<Json<Option<Settings>>, ApiError> {
    Ok(Json(saved(&pool).await?))
}

pub async fn save(admin: Admin, keys: Keys, State(pool): State<PgPool>, Input(wanted): Input<Wanted>) -> Result<StatusCode, ApiError> {
    let in_host = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':');
    if wanted.host.is_empty() || wanted.host.len() > MAX_HOST_BYTES || !wanted.host.chars().all(in_host) {
        return Err(ApiError::BadRequest("Enter the name of the mail server, such as mail.example.com"));
    }
    if wanted.port == 0 {
        return Err(ApiError::BadRequest("Enter a port above 0"));
    }
    valid_address(&wanted.sender)?;
    let usable = |text: &String| !text.is_empty() && text.len() <= MAX_LOGIN_BYTES && !text.chars().any(char::is_control);
    if ![&wanted.username, &wanted.password].into_iter().flatten().all(usable) {
        return Err(ApiError::BadRequest("The user name or password is empty, too long or has control characters"));
    }

    let mut transaction = pool.begin().await?;
    let before: Option<Settings> = sqlx::query_as("SELECT * FROM mail_settings FOR UPDATE")
        .fetch_optional(&mut *transaction)
        .await?;
    let same_login = before
        .as_ref()
        .is_some_and(|old| old.host == wanted.host && old.port == i32::from(wanted.port) && old.username == wanted.username);
    match (&wanted.username, &wanted.password) {
        (None, _) => {
            vault::remove(&mut transaction, Kind::Smtp, Uuid::nil()).await?;
        }
        (Some(_), Some(password)) => {
            second_factor::keyring(&keys)?
                .put(&mut transaction, Kind::Smtp, Uuid::nil(), password.as_bytes())
                .await?;
        }
        // Otherwise a changed server would receive the password of the old one.
        (Some(_), None) if !same_login => {
            return Err(ApiError::Conflict("Enter the password again, because the server, port or user name is new"));
        }
        (Some(_), None) => {}
    }
    let after: Settings = sqlx::query_as(
        "INSERT INTO mail_settings (host, port, security, username, sender) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (only_row) DO UPDATE SET host = $1, port = $2, security = $3, username = $4, sender = $5 RETURNING *",
    )
    .bind(&wanted.host)
    .bind(i32::from(wanted.port))
    .bind(wanted.security)
    .bind(&wanted.username)
    .bind(&wanted.sender)
    .fetch_one(&mut *transaction)
    .await?;
    let event = Event {
        actor: admin.actor(),
        action: "mail.settings",
        scope: "settings",
        target: &wanted.host,
        changes: json!({ "before": before, "after": after, "new_password": wanted.password.is_some() }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipient {
    to: String,
}

pub async fn test(admin: Admin, mailer: Mailer, Input(input): Input<Recipient>) -> Result<StatusCode, ApiError> {
    let to = valid_address(&input.to)?;
    let text = "This message shows that ProteoDesk can send email.\r\n".to_owned();
    mailer.send(admin.user().id, to, "Test message from ProteoDesk", text).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_server_that_never_answers_ends_the_wait() -> anyhow::Result<()> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous("127.0.0.1")
            .port(listener.local_addr()?.port())
            .build();
        let address: Address = "a@example.com".parse()?;
        let message = Message::builder()
            .from(Mailbox::new(None, address.clone()))
            .to(Mailbox::new(None, address))
            .body(String::new())?;
        let patience = Duration::from_millis(300);
        let sent = tokio::time::timeout(patience * 10, deliver(&transport, &message, patience)).await?;
        assert_eq!(sent, Err("The mail server did not answer in time"));
        Ok(())
    }
}
