//! What an API token does for a device: enroll it, assign it and put it in an address book.

use std::collections::BTreeMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool};
use uuid::Uuid;

use crate::accounts::{User, printable_name};
use crate::address_books::{self, EntryLimit};
use crate::api_tokens::{ApiToken, Scope};
use crate::audit::{self, Event};
use crate::devices::{self, MAX_ID_BYTES, MAX_UUID_BYTES, usable};
use crate::http::ApiError;

const INVALID_BODY: ApiError = ApiError::BadRequest("The request body is not valid");
/// Base64 of an Ed25519 public key of 32 bytes.
const PUBLIC_KEY_CHARS: usize = 44;

#[derive(Deserialize)]
pub struct Deployment {
    id: String,
    uuid: String,
    pk: String,
}

fn is_public_key(text: &str) -> bool {
    let is_base64 = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/');
    text.len() == PUBLIC_KEY_CHARS && text.strip_suffix('=').is_some_and(|key| key.bytes().all(is_base64))
}

#[derive(FromRow)]
struct Known {
    id: Uuid,
    uuid: String,
    public_key: Option<String>,
}

/// Records the machine of an ID. The key is only what the machine says, so the device is
/// unverified until it proves the key (ADR-0010). A new device belongs to the account that created the token.
pub async fn deploy(token: ApiToken, State(pool): State<PgPool>, body: Bytes) -> Result<Json<Value>, ApiError> {
    token.require(Scope::Enroll)?;
    let input: Deployment = serde_json::from_slice(&body).map_err(|_| INVALID_BODY)?;
    if !usable(&input.id, MAX_ID_BYTES) || !usable(&input.uuid, MAX_UUID_BYTES) || !is_public_key(&input.pk) {
        return Ok(Json(json!({ "result": "INVALID_INPUT" })));
    }
    let mut transaction = pool.begin().await?;
    devices::insert(&mut transaction, token.user_id, &input.id, &input.uuid, "", "").await?;
    let known: Option<Known> = sqlx::query_as("SELECT id, uuid, public_key FROM devices WHERE rustdesk_id = $1 FOR UPDATE")
        .bind(&input.id)
        .fetch_optional(&mut *transaction)
        .await?;
    // Without a row the ID is kept for another device (ADR-0014).
    let Some(known) = known.filter(|known| known.uuid == input.uuid) else {
        return Ok(Json(json!({ "result": "ID_TAKEN" })));
    };
    if known.public_key.as_ref() != Some(&input.pk) {
        sqlx::query("UPDATE devices SET public_key = $2, enrolled_at = now(), verified_at = NULL WHERE id = $1")
            .bind(known.id)
            .bind(&input.pk)
            .execute(&mut *transaction)
            .await?;
        // Perhaps another installation, which has none of the options that were reported before.
        sqlx::query("UPDATE device_policies SET applied_revision = NULL WHERE device_id = $1")
            .bind(known.id)
            .execute(&mut *transaction)
            .await?;
        let event = Event {
            actor: token.actor(),
            action: "device.enroll",
            scope: "devices",
            target: &input.id,
            changes: json!({ "token": token.name, "token_id": token.id, "public_key": { "from": known.public_key, "to": input.pk } }),
        };
        audit::record(&mut transaction, event).await?;
        transaction.commit().await?;
    }
    Ok(Json(json!({ "result": "OK" })))
}

#[derive(Deserialize)]
pub struct Assignment {
    id: String,
    uuid: Option<String>,
    user_name: Option<String>,
    device_group_name: Option<String>,
    address_book_name: Option<String>,
    address_book_tag: Option<String>,
    address_book_alias: Option<String>,
    address_book_note: Option<String>,
    #[serde(flatten)]
    unsupported: BTreeMap<String, Value>,
}

async fn find_user(connection: &mut PgConnection, name: &str) -> Result<User, ApiError> {
    const UNKNOWN: ApiError = ApiError::Unknown("There is no account with this user name");
    let name = printable_name(name).ok_or(UNKNOWN)?;
    sqlx::query_as("SELECT * FROM users WHERE username = $1 FOR UPDATE")
        .bind(name.to_lowercase())
        .fetch_optional(connection)
        .await?
        .ok_or(UNKNOWN)
}

async fn find_device_group(connection: &mut PgConnection, name: &str) -> Result<(Uuid, String), ApiError> {
    const UNKNOWN: ApiError = ApiError::Unknown("There is no device group with this name");
    let name = printable_name(name).ok_or(UNKNOWN)?;
    sqlx::query_as("SELECT id, name FROM device_groups WHERE lower(name) = lower($1) FOR SHARE")
        .bind(name)
        .fetch_optional(connection)
        .await?
        .ok_or(UNKNOWN)
}

/// Applies everything or nothing. Repeating a call changes nothing.
pub async fn assign(token: ApiToken, State(pool): State<PgPool>, limit: Option<Extension<EntryLimit>>, body: Bytes) -> Result<(), ApiError> {
    let input: Assignment = serde_json::from_slice(&body).map_err(|_| INVALID_BODY)?;
    if !input.unsupported.is_empty() {
        return Err(ApiError::BadRequest(
            "Nothing was changed. Only user_name, device_group_name and address_book_name, _tag, _alias and _note are supported",
        ));
    }
    let changes_device = input.user_name.is_some() || input.device_group_name.is_some();
    let entry_details = [&input.address_book_tag, &input.address_book_alias, &input.address_book_note];
    if input.address_book_name.is_none() && (!changes_device || entry_details.into_iter().any(Option::is_some)) {
        return Err(ApiError::BadRequest("Name an account, a device group or an address book to assign"));
    }
    if changes_device {
        token.require(Scope::Assign)?;
    }
    if input.address_book_name.is_some() {
        token.require(Scope::AddressBooks)?;
    }
    let mut transaction = pool.begin().await?;
    // The order of these locks is the one of the console: account, group, device, address book.
    let owner = match &input.user_name {
        Some(name) => Some(find_user(&mut transaction, name).await?),
        None => None,
    };
    let group = match &input.device_group_name {
        Some(name) => Some(find_device_group(&mut transaction, name).await?),
        None => None,
    };
    let device = devices::lock_by_rustdesk_id(&mut transaction, &input.id).await?;
    if let (Some(device), Some(uuid)) = (&device, &input.uuid)
        && device.uuid != *uuid
    {
        return Err(ApiError::Conflict("This ID belongs to another machine"));
    }
    if changes_device {
        let device = device.ok_or(ApiError::Unknown("This device is not known. Enroll it or sign in on it first"))?;
        devices::reassign(&mut transaction, &device, group.map(Some), owner.as_ref(), token.actor(), Some(&token)).await?;
    }
    if let Some(name) = &input.address_book_name {
        let entry = address_books::Assigned {
            id: &input.id,
            alias: input.address_book_alias.as_deref(),
            note: input.address_book_note.as_deref(),
            tag: input.address_book_tag.as_deref(),
        };
        address_books::assign(&mut transaction, name, &entry, limit.map(|Extension(limit)| limit)).await?;
    }
    Ok(transaction.commit().await?)
}
