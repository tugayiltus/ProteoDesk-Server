//! Proof that a request comes from the machine that holds the enrolled key (ADR-0010).

use std::net::SocketAddr;

use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Extension, FromRequest, Request, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::{Json, RequestExt};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audit::{self, Event};
use crate::devices::{MAX_ID_BYTES, usable};
use crate::http::ApiError;
use crate::{secrets, sessions};

const CONTEXT: &str = "proteodesk-device-proof-v1";
const CHALLENGE_SECONDS: i32 = 60;
/// One text for every refusal, so nobody can find out which devices exist.
const REFUSED: ApiError = ApiError::Unauthorized("The device proof is not valid");

/// The address that devices have configured for this service. Never taken from a request:
/// a server in between could then pass on proofs that were made for itself.
#[derive(Clone)]
pub struct PublicAddress(pub String);

#[derive(Deserialize)]
struct Asking {
    id: String,
}

/// Gives every ID a challenge, but keeps only those of known devices.
pub async fn challenge(address: Option<Extension<PublicAddress>>, State(pool): State<PgPool>, body: Bytes) -> Result<Json<Value>, ApiError> {
    if address.is_none() {
        return Err(ApiError::NotFound);
    }
    let Some(input) = serde_json::from_slice::<Asking>(&body).ok().filter(|input| usable(&input.id, MAX_ID_BYTES)) else {
        return Err(ApiError::BadRequest("The request body is not valid"));
    };
    let challenge = secrets::new_token()?;
    sqlx::query("DELETE FROM device_challenges WHERE expires_at <= now()").execute(&pool).await?;
    sqlx::query(
        "INSERT INTO device_challenges (challenge_hash, device_id, expires_at) \
         SELECT $1, id, now() + make_interval(secs => $3) FROM devices WHERE rustdesk_id = $2 \
         OR id = (SELECT device_id FROM former_device_ids WHERE rustdesk_id = $2)",
    )
    .bind(secrets::digest(&challenge))
    .bind(&input.id)
    .bind(f64::from(CHALLENGE_SECONDS))
    .execute(&pool)
    .await?;
    Ok(Json(json!({ "challenge": challenge })))
}

/// Answers an authorized device. There are no update policies before F4.
pub async fn update_check(State(pool): State<PgPool>, request: DeviceRequest) -> Result<Json<Value>, ApiError> {
    request.prove(&pool, "update-check").await?;
    Ok(Json(json!({ "updates": "disabled" })))
}

/// A request that has to prove which device it comes from. Nothing in it counts before `prove`.
pub struct DeviceRequest {
    address: PublicAddress,
    peer: SocketAddr,
    headers: HeaderMap,
    pub body: Bytes,
}

impl FromRequest<PgPool> for DeviceRequest {
    type Rejection = Response;

    async fn from_request(mut request: Request, pool: &PgPool) -> Result<Self, Response> {
        let Some(address) = request.extensions().get::<PublicAddress>().cloned() else {
            return Err(ApiError::NotFound.into_response());
        };
        let ConnectInfo(peer) = request.extract_parts().await.map_err(IntoResponse::into_response)?;
        let headers = request.headers().clone();
        let body = Bytes::from_request(request, pool).await.map_err(IntoResponse::into_response)?;
        Ok(Self { address, peer, headers, body })
    }
}

impl DeviceRequest {
    /// Returns the device when the proof was made by it, for this purpose and this body.
    pub async fn prove(&self, pool: &PgPool, purpose: &str) -> Result<Uuid, ApiError> {
        let proof = Proof::read(&self.headers).ok_or(REFUSED)?;
        let message = message([
            purpose.as_bytes(),
            self.address.0.as_bytes(),
            proof.id.as_bytes(),
            proof.challenge.as_bytes(),
            &Sha256::digest(&self.body),
        ]);
        authorize(pool, self.peer, &proof, &message).await
    }

    /// The ID that a proven device named. It can be one that the device gave up.
    pub fn named_id(&self) -> &str {
        Proof::read(&self.headers).map_or("", |proof| proof.id)
    }
}

struct Proof<'a> {
    id: &'a str,
    challenge: &'a str,
    signature: &'a str,
}

impl<'a> Proof<'a> {
    fn read(headers: &'a HeaderMap) -> Option<Self> {
        let text = |name| headers.get(name)?.to_str().ok();
        Some(Self {
            id: text("x-proteodesk-device").filter(|id| usable(id, MAX_ID_BYTES))?,
            challenge: text("x-proteodesk-challenge")?,
            signature: text("x-proteodesk-signature")?,
        })
    }
}

/// Joins the fields with a length before each, so that no part of one can count as another.
fn message(fields: [&[u8]; 5]) -> Vec<u8> {
    let mut message = Vec::new();
    for field in [CONTEXT.as_bytes()].into_iter().chain(fields) {
        // Headers and bodies are limited far below 4 GiB.
        message.extend((field.len() as u32).to_be_bytes());
        message.extend(field);
    }
    message
}

#[derive(FromRow)]
struct Device {
    id: Uuid,
    public_key: Option<String>,
    disabled_at: Option<OffsetDateTime>,
    verified_at: Option<OffsetDateTime>,
}

/// Lets a device with a valid proof through and marks it as verified.
async fn authorize(pool: &PgPool, peer: SocketAddr, proof: &Proof<'_>, message: &[u8]) -> Result<Uuid, ApiError> {
    // Also keeps strangers from filling the audit log.
    let attempts = secrets::digest(&format!("device-proof\n{}\n{}", sessions::network(peer), proof.id));
    sessions::count_attempt(pool, &attempts).await?;

    // A device repeats a report under the ID it gave up when it did not get the answer (ADR-0014).
    // The lock orders this against a parallel disable or enrollment.
    let mut transaction = pool.begin().await?;
    let device: Option<Device> = sqlx::query_as(
        "SELECT id, public_key, disabled_at, verified_at FROM devices WHERE rustdesk_id = $1 \
         OR id = (SELECT device_id FROM former_device_ids WHERE rustdesk_id = $1) FOR NO KEY UPDATE",
    )
    .bind(proof.id)
    .fetch_optional(&mut *transaction)
    .await?;
    let device = device.ok_or(REFUSED)?;
    let refusal = refusal(&mut transaction, &device, proof, message).await?;
    let event = |action, changes| Event {
        actor: None,
        action,
        scope: "devices",
        target: proof.id,
        changes,
    };
    if let Some(reason) = refusal {
        audit::record(&mut transaction, event("device.refused", json!({ "reason": reason }))).await?;
        // The challenge stays used.
        transaction.commit().await?;
        return Err(REFUSED);
    }
    if device.verified_at.is_none() {
        sqlx::query("UPDATE devices SET verified_at = now() WHERE id = $1")
            .bind(device.id)
            .execute(&mut *transaction)
            .await?;
        audit::record(&mut transaction, event("device.verify", json!({ "verified": { "from": false, "to": true } }))).await?;
    }
    // Not when the device still uses an ID it gave up.
    sqlx::query("UPDATE devices SET last_proven_at = now() WHERE id = $1 AND rustdesk_id = $2")
        .bind(device.id)
        .bind(proof.id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    sessions::forget_attempts(pool, &attempts).await?;
    Ok(device.id)
}

/// Uses up the challenge and tells why the proof is refused, if it is.
async fn refusal(connection: &mut PgConnection, device: &Device, proof: &Proof<'_>, message: &[u8]) -> sqlx::Result<Option<&'static str>> {
    let used = sqlx::query("DELETE FROM device_challenges WHERE challenge_hash = $1 AND device_id = $2 AND expires_at > now()")
        .bind(secrets::digest(proof.challenge))
        .bind(device.id)
        .execute(connection)
        .await?;
    Ok(if used.rows_affected() == 0 {
        Some("unknown challenge")
    } else if device.disabled_at.is_some() {
        Some("disabled")
    } else if let Some(key) = &device.public_key {
        (!signed(key, message, proof.signature)).then_some("wrong signature")
    } else {
        Some("not enrolled")
    })
}

fn signed(key: &str, message: &[u8], signature: &str) -> bool {
    let (Ok(key), Ok(signature)) = (STANDARD.decode(key), STANDARD.decode(signature)) else {
        return false;
    };
    UnparsedPublicKey::new(&ED25519, key).verify(message, &signature).is_ok()
}
