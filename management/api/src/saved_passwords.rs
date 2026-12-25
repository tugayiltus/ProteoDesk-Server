//! Device passwords in address books (ADR-0019). Only the client protocol returns them.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::{User, in_view};
use crate::address_books::storable;
use crate::audit::{self, Event, REDACTED};
use crate::groups::member_rights;
use crate::http::{ApiError, Input, Page};
use crate::second_factor::Keys;
use crate::sessions::{Admin, Staff};
use crate::shared_books;
use crate::vault::{self, Keyring, Kind};

const NO_KEY: ApiError = ApiError::Conflict("The service has no key for secrets, so it cannot save passwords");
const NOT_ALLOWED: ApiError = ApiError::Conflict("Saving passwords in shared address books is switched off");
const UNUSABLE: ApiError = ApiError::BadRequest("The password is empty, too long or has characters that cannot be stored");
const PERSONAL_BOOK: &str = "personal address book";

fn keyring(keys: &Keys) -> Result<&Keyring, ApiError> {
    keys.as_ref().map(|keyring| &*keyring.0).ok_or(NO_KEY)
}

// Settings

#[derive(Clone, Copy, FromRow, Serialize)]
struct Allowed {
    personal: bool,
    shared: bool,
}

/// How many passwords are saved in personal and in shared books.
async fn saved(connection: &mut PgConnection) -> sqlx::Result<(i64, i64)> {
    sqlx::query_as("SELECT count(*) FILTER (WHERE NOT shared), count(*) FILTER (WHERE shared) FROM saved_passwords")
        .fetch_one(connection)
        .await
}

pub async fn settings(_: Admin, keys: Keys, State(pool): State<PgPool>) -> Result<Json<Value>, ApiError> {
    let mut connection = pool.acquire().await?;
    let allowed: Allowed = sqlx::query_as("SELECT personal, shared FROM saved_password_settings")
        .fetch_one(&mut *connection)
        .await?;
    let (personal, shared) = saved(&mut connection).await?;
    Ok(Json(json!({
        "personal": allowed.personal, "shared": allowed.shared, "personal_saved": personal, "shared_saved": shared,
        "available": keys.is_some(),
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    personal: bool,
    shared: bool,
    /// Confirms that switching off deletes what is saved.
    #[serde(default)]
    delete_saved: bool,
}

pub async fn set_settings(admin: Admin, keys: Keys, State(pool): State<PgPool>, Input(wanted): Input<Settings>) -> Result<StatusCode, ApiError> {
    if wanted.personal || wanted.shared {
        keyring(&keys)?;
    }
    let mut transaction = pool.begin().await?;
    // Waits for passwords that are being saved, so that none is left behind.
    let before: Allowed = sqlx::query_as("SELECT personal, shared FROM saved_password_settings FOR UPDATE")
        .fetch_one(&mut *transaction)
        .await?;
    let after = Allowed {
        personal: wanted.personal,
        shared: wanted.shared,
    };
    let deleted = sqlx::query(
        "DELETE FROM sealed_secrets s USING saved_passwords p \
         WHERE s.kind = p.kind AND s.owner = p.owner AND NOT (CASE WHEN p.shared THEN $1 ELSE $2 END)",
    )
    .bind(after.shared)
    .bind(after.personal)
    .execute(&mut *transaction)
    .await?
    .rows_affected();
    if deleted > 0 && !wanted.delete_saved {
        return Err(ApiError::Conflict("There are saved passwords. Confirm that they are deleted."));
    }
    sqlx::query("UPDATE saved_password_settings SET personal = $1, shared = $2")
        .bind(after.personal)
        .bind(after.shared)
        .execute(&mut *transaction)
        .await?;
    let event = Event {
        actor: admin.actor(),
        action: "saved_passwords.settings",
        scope: "address_books",
        target: "saved passwords",
        changes: json!({ "before": before, "after": after, "deleted": deleted }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether passwords of such a book are saved. This cannot change until the transaction ends.
async fn allowed(connection: &mut PgConnection, shared: bool) -> sqlx::Result<bool> {
    let allowed: Allowed = sqlx::query_as("SELECT personal, shared FROM saved_password_settings FOR SHARE")
        .fetch_one(connection)
        .await?;
    Ok(if shared { allowed.shared } else { allowed.personal })
}

// Changes

async fn record(connection: &mut PgConnection, actor: Option<(Uuid, &str)>, book: Option<&str>, devices: Value, removed: bool) -> sqlx::Result<()> {
    let event = Event {
        actor,
        action: "address_book.password",
        scope: "address_books",
        target: book.unwrap_or(PERSONAL_BOOK),
        // Which devices a person has in the personal book is not for administrators.
        changes: json!({ "devices": book.map(|_| devices), "password": (!removed).then_some(REDACTED) }),
    };
    audit::record(connection, event).await
}

/// Saves the password or, when it is empty, removes it. Tells whether that changed anything.
async fn write(connection: &mut PgConnection, keys: &Keys, kind: Kind, owner: Uuid, password: &str) -> Result<bool, ApiError> {
    if password.is_empty() {
        return Ok(vault::remove(connection, kind, owner).await?);
    }
    let keyring = keyring(keys)?;
    if keyring.get(connection, kind, owner).await?.as_deref() == Some(password.as_bytes()) {
        return Ok(false);
    }
    keyring.put(connection, kind, owner, password.as_bytes()).await?;
    Ok(true)
}

/// What the stock client sends with an entry: a hash for a personal book and a password for a shared one.
#[derive(Deserialize)]
pub struct Sent {
    password: Option<String>,
    hash: Option<String>,
}

/// Saves what the client sent for an existing entry of a locked book. It is ignored while saving is off.
pub async fn save(connection: &mut PgConnection, keys: &Keys, user: &User, book: Uuid, device: &str, sent: &Sent) -> Result<(), ApiError> {
    if sent.password.is_none() && sent.hash.is_none() {
        return Ok(());
    }
    let (name, owner): (Option<String>, Uuid) =
        sqlx::query_as("SELECT b.name, p.secret_id FROM address_books b JOIN address_book_peers p ON p.book_id = b.id WHERE b.id = $1 AND p.rustdesk_id = $2")
            .bind(book)
            .bind(device)
            .fetch_one(&mut *connection)
            .await?;
    let value = if name.is_some() { &sent.password } else { &sent.hash };
    let Some(value) = value else { return Ok(()) };
    if !allowed(connection, name.is_some()).await? {
        return Ok(());
    }
    if !storable(value) {
        return Err(UNUSABLE);
    }
    if write(connection, keys, Kind::BookEntry, owner, value).await? {
        let actor = Some((user.id, user.username.as_str()));
        record(connection, actor, name.as_deref(), json!([device, value]), value.is_empty()).await?;
    }
    if value.is_empty() {
        note(connection, user, &[owner]).await?;
    }
    Ok(())
}

/// Records the passwords that go with these entries of a locked book.
pub async fn record_removal(connection: &mut PgConnection, user: &User, book: Uuid, devices: &[String]) -> sqlx::Result<()> {
    let devices: Vec<String> = sqlx::query_scalar("SELECT rustdesk_id FROM saved_passwords WHERE book_id = $1 AND rustdesk_id = ANY($2) ORDER BY 1")
        .bind(book)
        .bind(devices)
        .fetch_all(&mut *connection)
        .await?;
    if devices.is_empty() {
        return Ok(());
    }
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM address_books WHERE id = $1")
        .bind(book)
        .fetch_one(&mut *connection)
        .await?;
    record(connection, Some((user.id, &user.username)), name.as_deref(), json!(devices), true).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookPassword {
    password: String,
}

/// Saves one password for all devices of a shared book that have none of their own.
pub async fn set_for_book(
    staff: Staff,
    keys: Keys,
    State(pool): State<PgPool>,
    Path(id): Path<Uuid>,
    Input(input): Input<BookPassword>,
) -> Result<StatusCode, ApiError> {
    if input.password.is_empty() || !storable(&input.password) {
        return Err(UNUSABLE);
    }
    let mut transaction = pool.begin().await?;
    let name = shared_books::lock(&mut transaction, &staff, id).await?;
    if !allowed(&mut transaction, true).await? {
        return Err(NOT_ALLOWED);
    }
    if write(&mut transaction, &keys, Kind::Book, id, &input.password).await? {
        record(&mut transaction, staff.actor(), Some(&name), json!("all"), false).await?;
    }
    // An administrator can do this without access to the book, and then has none to lose.
    let has_access: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM address_book_access WHERE book_id = $1 AND user_id = $2)")
        .bind(id)
        .bind(staff.user.id)
        .fetch_one(&mut *transaction)
        .await?;
    if !has_access {
        note(&mut transaction, &staff.user, &[id]).await?;
    }
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove_for_book(staff: Staff, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let name = shared_books::lock(&mut transaction, &staff, id).await?;
    if !vault::remove(&mut transaction, Kind::Book, id).await? {
        return Err(ApiError::NotFound);
    }
    record(&mut transaction, staff.actor(), Some(&name), json!("all"), true).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// Reading

/// The passwords of these entries, or of these books. For shared books it notes that the user has got them.
pub async fn read(connection: &mut PgConnection, keys: &Keys, user: &User, kind: Kind, owners: &[Uuid]) -> Result<HashMap<Uuid, String>, ApiError> {
    let sealed: Vec<Uuid> = vault::existing(connection, kind, owners).await?;
    if sealed.is_empty() {
        return Ok(HashMap::new());
    }
    let Ok(keyring) = keyring(keys) else {
        tracing::error!("there are saved passwords, but no key to open them, so the client gets none");
        return Ok(HashMap::new());
    };
    let mut passwords = HashMap::new();
    for owner in &sealed {
        // It can be gone since, because the switch does not wait for readers.
        if let Some(password) = keyring.get(connection, kind, *owner).await? {
            passwords.insert(*owner, String::from_utf8(password).map_err(anyhow::Error::from)?);
        }
    }
    note(connection, user, &sealed).await?;
    Ok(passwords)
}

/// Notes that the user knows the current passwords of these entries or books, if they are shared.
/// In the order of the owners, so that two requests of one user never wait for each other.
async fn note(connection: &mut PgConnection, user: &User, owners: &[Uuid]) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO password_receipts (owner, user_id, received_at) \
         SELECT p.owner, $1::uuid, clock_timestamp() FROM saved_passwords p WHERE p.shared AND p.owner = ANY($2) \
         AND NOT EXISTS (SELECT FROM password_receipts r WHERE r.owner = p.owner AND r.user_id = $1 AND r.received_at >= p.changed_at) \
         ORDER BY p.owner ON CONFLICT (owner, user_id) DO UPDATE SET received_at = excluded.received_at",
    )
    .bind(user.id)
    .bind(owners)
    .execute(connection)
    .await?;
    Ok(())
}

#[derive(FromRow, Serialize)]
struct Saved {
    /// None for the password of the whole book.
    device: Option<String>,
    alias: String,
    #[serde(with = "time::serde::rfc3339")]
    changed_at: OffsetDateTime,
    /// Accounts that know this password and have no access any more, as far as the viewer may see their names.
    known_by: Vec<String>,
    /// How many more there are.
    known_by_others: i64,
}

/// Where a shared book has passwords. Those that somebody without access knows come first.
pub async fn list(staff: Staff, State(pool): State<PgPool>, Path(id): Path<Uuid>, page: Page) -> Result<Json<Value>, ApiError> {
    let mut transaction = pool.begin().await?;
    shared_books::lock(&mut transaction, &staff, id).await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM saved_passwords WHERE book_id = $1")
        .bind(id)
        .fetch_one(&mut *transaction)
        .await?;
    let in_view = in_view();
    let items: Vec<Saved> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT p.rustdesk_id AS device, p.alias, p.changed_at, k.known_by, k.known_by_others FROM saved_passwords p CROSS JOIN LATERAL ( \
             SELECT COALESCE(array_agg(u.username ORDER BY u.username) FILTER (WHERE {in_view} OR true), '{{}}') AS known_by, \
             count(*) FILTER (WHERE NOT {in_view}) AS known_by_others \
             FROM known_passwords k JOIN users u ON u.id = k.user_id WHERE k.kind = p.kind AND k.owner = p.owner \
         ) k WHERE p.book_id = $3 ORDER BY k.known_by = '{{}}' AND k.known_by_others = 0, p.rustdesk_id NULLS FIRST LIMIT $4 OFFSET $5"
    )))
    .bind(staff.limit())
    .bind(member_rights())
    .bind(id)
    .bind(page.limit)
    .bind(page.offset)
    .fetch_all(&mut *transaction)
    .await?;
    Ok(Json(json!({ "total": total, "items": items })))
}
