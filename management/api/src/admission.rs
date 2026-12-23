//! Decides for hbbs whether an account may connect to a device (ADR-0009).
//! The rules are in contracts/admission.md.

use std::net::IpAddr;

use axum::Json;
use axum::extract::{FromRequestParts, State};
use axum::http::header;
use axum::http::request::Parts;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::accounts::User;
use crate::control_roles;
use crate::devices::{MAX_ID_BYTES, usable};
use crate::http::{ApiError, Input};
use crate::secrets;
use crate::sessions::{self, Kind};

const SIGN_IN: &str = "Sign in to your account to connect to this device.";
/// One text for every other refusal, so nobody can find out which devices exist.
const NOT_ALLOWED: &str = "Your account may not connect to this device.";

/// The client repeats its requests for one connection within this time.
const SAME_CONNECTION_SECONDS: i32 = 60;

/// The digest of the secret that hbbs sends.
#[derive(Clone)]
pub struct ServiceSecret(pub Vec<u8>);

/// Proof that the caller knows the service secret.
pub struct Service;

impl<S: Send + Sync> FromRequestParts<S> for Service {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        let ServiceSecret(expected) = parts.extensions.get().ok_or(ApiError::NotFound)?;
        let sent = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "));
        // Comparing digests tells nothing useful about the secret, however long it takes.
        match sent {
            Some(secret) if secrets::digest(secret) == *expected => Ok(Self),
            _ => Err(ApiError::Unauthorized("The service secret is wrong")),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RequestKind {
    PunchHole,
    Relay,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ConnectionType {
    Desktop,
    FileTransfer,
    PortForward,
    Rdp,
    Camera,
    Terminal,
}

impl ConnectionType {
    fn name(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::FileTransfer => "file_transfer",
            Self::PortForward => "port_forward",
            Self::Rdp => "rdp",
            Self::Camera => "camera",
            Self::Terminal => "terminal",
        }
    }

    /// The action without which this type is useless.
    fn needs(self) -> Option<&'static str> {
        match self {
            Self::Desktop => None,
            Self::FileTransfer => Some("file"),
            Self::PortForward | Self::Rdp => Some("tunnel"),
            Self::Camera => Some("camera"),
            Self::Terminal => Some("terminal"),
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Transport {
    Tcp,
    Websocket,
}

impl Transport {
    fn name(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Websocket => "websocket",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    target: String,
    token: String,
    request: RequestKind,
    /// Null for a relay request. The client does not state the type there.
    #[serde(deserialize_with = "Option::deserialize")]
    connection_type: Option<ConnectionType>,
    transport: Transport,
    address: IpAddr,
}

struct Decision {
    allowed: bool,
    reason: &'static str,
    roles: Vec<String>,
    forbidden: Vec<String>,
}

impl Decision {
    fn plain(allowed: bool, reason: &'static str) -> Self {
        Self {
            allowed,
            reason,
            roles: Vec::new(),
            forbidden: Vec::new(),
        }
    }
}

#[derive(sqlx::FromRow)]
struct Device {
    id: Uuid,
    owner_id: Uuid,
    disabled: bool,
}

async fn decide(connection: &mut PgConnection, user: Option<&User>, device: Option<&Device>, wanted: Option<ConnectionType>) -> sqlx::Result<Decision> {
    let Some(user) = user else {
        return Ok(Decision::plain(false, "signed_out"));
    };
    let Some(device) = device else {
        return Ok(Decision::plain(false, "unknown_device"));
    };
    if device.disabled {
        return Ok(Decision::plain(false, "device_disabled"));
    }
    if device.owner_id == user.id {
        return Ok(Decision::plain(true, "owner"));
    }
    // Only a role opens a device. Seeing it or administering it does not.
    let granted: Vec<(String, Vec<String>)> = sqlx::query_as(
        "SELECT DISTINCT r.name, r.forbidden FROM devices d \
         JOIN device_group_access a ON a.device_group_id = d.device_group_id \
         JOIN user_group_members m ON m.user_group_id = a.user_group_id \
         JOIN control_roles r ON r.id = a.control_role_id \
         WHERE d.id = $1 AND m.user_id = $2 ORDER BY r.name",
    )
    .bind(device.id)
    .bind(user.id)
    .fetch_all(connection)
    .await?;
    let Some((_, first)) = granted.first() else {
        return Ok(Decision::plain(false, "no_grant"));
    };
    // Each role gives something. Only what all of them forbid stays forbidden.
    let forbidden: Vec<String> = first
        .iter()
        .filter(|action| granted.iter().all(|(_, forbidden)| forbidden.contains(action)))
        .cloned()
        .collect();
    let allowed = !wanted
        .and_then(ConnectionType::needs)
        .is_some_and(|needed| forbidden.iter().any(|action| action == needed));
    Ok(Decision {
        allowed,
        reason: if allowed { "role" } else { "role_forbids" },
        roles: granted.into_iter().map(|(name, _)| name).collect(),
        forbidden,
    })
}

/// Writes the decision to the connection log and returns its reference. Repeated requests
/// for one connection share one record, so they also share the reference.
async fn log(connection: &mut PgConnection, question: &Question, user: Option<&User>, device: Option<&Device>, decision: &Decision) -> sqlx::Result<Uuid> {
    let user_id = user.map(|user| user.id);
    let address = question.address.to_canonical().to_string();
    // Requests that arrive together must find each other's record.
    let caller = user_id.map_or_else(|| address.clone(), |id| id.to_string());
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("admission {caller} {}", question.target))
        .execute(&mut *connection)
        .await?;
    let repeated: Option<Uuid> = sqlx::query_scalar(
        "UPDATE connections SET attempts = attempts + 1 WHERE id = (SELECT id FROM connections c \
         WHERE rustdesk_id = $1 AND decided_at > now() - make_interval(secs => $2) \
         AND user_id IS NOT DISTINCT FROM $3 AND ($3 IS NOT NULL OR address = $4) \
         AND ($5 OR connection_type IS NOT DISTINCT FROM $6) \
         AND allowed = $7 AND reason = $8 AND roles = $9 AND forbidden = $10 \
         AND NOT EXISTS (SELECT FROM connection_sessions WHERE connection_id = c.id AND authorized_at IS NOT NULL) \
         ORDER BY decided_at DESC LIMIT 1) RETURNING id",
    )
    .bind(&question.target)
    .bind(f64::from(SAME_CONNECTION_SECONDS))
    .bind(user_id)
    .bind(&address)
    .bind(question.request == RequestKind::Relay)
    .bind(question.connection_type.map(ConnectionType::name))
    .bind(decision.allowed)
    .bind(decision.reason)
    .bind(&decision.roles)
    .bind(&decision.forbidden)
    .fetch_optional(&mut *connection)
    .await?;
    if let Some(id) = repeated {
        return Ok(id);
    }
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO connections (id, user_id, username, device_id, rustdesk_id, address, connection_type, transport, allowed, reason, roles, forbidden) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(id)
    .bind(user_id)
    .bind(user.map(|user| &user.username))
    .bind(device.map(|device| device.id))
    .bind(&question.target)
    .bind(&address)
    .bind(question.connection_type.map(ConnectionType::name))
    .bind(question.transport.name())
    .bind(decision.allowed)
    .bind(decision.reason)
    .bind(&decision.roles)
    .bind(&decision.forbidden)
    .execute(connection)
    .await?;
    Ok(id)
}

pub async fn admit(_: Service, State(pool): State<PgPool>, Input(question): Input<Question>) -> Result<Json<Value>, ApiError> {
    if !usable(&question.target, MAX_ID_BYTES) {
        return Err(ApiError::BadRequest("The target is not valid"));
    }
    let user = match sessions::find_user(&pool, &question.token, Kind::Client).await {
        Ok(user) => Some(user),
        Err(ApiError::Unauthorized(_)) => None,
        Err(error) => return Err(error),
    };
    let mut transaction = pool.begin().await?;
    let device: Option<Device> = sqlx::query_as("SELECT id, owner_id, disabled_at IS NOT NULL AS disabled FROM devices WHERE rustdesk_id = $1")
        .bind(&question.target)
        .fetch_optional(&mut *transaction)
        .await?;
    let decision = decide(&mut transaction, user.as_ref(), device.as_ref(), question.connection_type).await?;
    // Anyone can invent IDs. Without an account those must not fill the database.
    let reference = if user.is_some() || device.is_some() {
        Some(log(&mut transaction, &question, user.as_ref(), device.as_ref(), &decision).await?)
    } else {
        None
    };
    transaction.commit().await?;
    if decision.allowed {
        let permissions = control_roles::permissions(&decision.forbidden);
        return Ok(Json(json!({ "decision": "allow", "control_permissions": permissions, "audit_ref": reference })));
    }
    let message = if user.is_none() { SIGN_IN } else { NOT_ALLOWED };
    Ok(Json(json!({ "decision": "deny", "message": message })))
}
