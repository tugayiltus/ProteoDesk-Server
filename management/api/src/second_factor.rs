//! What an account manages itself: its second factor and its sessions. Also who needs a second factor (ADR-0017).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::accounts::{self, User};
use crate::audit::{self, Event};
use crate::directory::{self, Access};
use crate::http::{ApiError, Input};
use crate::mail::{self, Mailer};
use crate::secrets;
use crate::sessions::{self, Admin, Member};
use crate::totp;
use crate::vault::{self, Keyring, Kind};

/// Absent when the service has no key file.
pub type Keys = Option<Extension<Arc<Keyring>>>;

const KEY_BYTES: usize = 20;
const RECOVERY_CODES: usize = 10;
const RECOVERY_BYTES: usize = 10;
const RECOVERY_GROUP: usize = 4;
const NO_KEY: ApiError = ApiError::Conflict("The service has no key for secrets, so codes of an app do not work. Ask an administrator.");
const NOT_SET_UP: ApiError = ApiError::Conflict("This account has no second factor");
const MUST_KEEP_ONE: ApiError = ApiError::Conflict("This account must have a second factor. You can set up a new one instead.");
const WRONG_PASSWORD: ApiError = ApiError::Forbidden("The password is wrong");

pub fn keyring(keys: &Keys) -> Result<&Keyring, ApiError> {
    keys.as_ref().map(|Extension(keyring)| &**keyring).ok_or(NO_KEY)
}

/// RFC 4648 without padding, as authenticator apps expect it.
fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let bit = |at: usize| bytes.get(at / 8).map_or(0, |byte| byte >> (7 - at % 8) & 1);
    (0..(bytes.len() * 8).div_ceil(5))
        .map(|letter| (0..5).fold(0, |value, at| value << 1 | bit(letter * 5 + at)))
        .map(|value| char::from(ALPHABET[usize::from(value)]))
        .collect()
}

/// People type codes with spaces, dashes and capital letters.
fn plain(code: &str) -> String {
    code.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_uppercase()
}

/// Checks a code of the app or, where allowed, uses up a recovery code. The account must be locked.
pub async fn use_code(connection: &mut PgConnection, keys: &Keys, user: &User, code: &str, recovery: bool) -> Result<bool, ApiError> {
    let code = plain(code);
    if recovery && code.len() != totp::DIGITS {
        let used = sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1 AND code_hash = $2")
            .bind(user.id)
            .bind(secrets::digest(&code))
            .execute(connection)
            .await?;
        return Ok(used.rows_affected() == 1);
    }
    let Some(key) = keyring(keys)?.get(connection, Kind::Totp, user.id).await? else {
        return Ok(false);
    };
    let Some(step) = totp::accept(&key, &code, OffsetDateTime::now_utc().unix_timestamp(), user.totp_step) else {
        return Ok(false);
    };
    sqlx::query("UPDATE users SET totp_step = $2 WHERE id = $1")
        .bind(user.id)
        .bind(step)
        .execute(connection)
        .await?;
    Ok(true)
}

/// Removes every second factor with everything that belongs to it.
pub async fn clear(connection: &mut PgConnection, user: Uuid) -> sqlx::Result<()> {
    clear_app(&mut *connection, user).await?;
    sqlx::query("UPDATE users SET email = NULL WHERE id = $1")
        .bind(user)
        .execute(connection)
        .await?;
    Ok(())
}

async fn clear_app(connection: &mut PgConnection, user: Uuid) -> sqlx::Result<()> {
    for kind in [Kind::Totp, Kind::NewTotp] {
        vault::remove(connection, kind, user).await?;
    }
    sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1")
        .bind(user)
        .execute(&mut *connection)
        .await?;
    sqlx::query("UPDATE users SET totp_since = NULL WHERE id = $1")
        .bind(user)
        .execute(connection)
        .await?;
    Ok(())
}

async fn new_recovery_codes(connection: &mut PgConnection, user: Uuid) -> Result<Vec<String>, ApiError> {
    sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1")
        .bind(user)
        .execute(&mut *connection)
        .await?;
    let mut codes = Vec::with_capacity(RECOVERY_CODES);
    for _ in 0..RECOVERY_CODES {
        let code = base32(&secrets::random::<RECOVERY_BYTES>()?);
        sqlx::query("INSERT INTO recovery_codes (user_id, code_hash) VALUES ($1, $2)")
            .bind(user)
            .bind(secrets::digest(&code))
            .execute(&mut *connection)
            .await?;
        let groups: Vec<&str> = (0..code.len()).step_by(RECOVERY_GROUP).map(|at| &code[at..at + RECOVERY_GROUP]).collect();
        codes.push(groups.join("-").to_ascii_lowercase());
    }
    Ok(codes)
}

async fn record(connection: &mut PgConnection, user: &User, action: &'static str) -> sqlx::Result<()> {
    let event = Event {
        actor: Some((user.id, &user.username)),
        action,
        scope: "users",
        target: &user.username,
        changes: json!({}),
    };
    audit::record(connection, event).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Password {
    password: String,
}

/// Asks for the password again and then locks the account.
async fn confirmed(pool: &PgPool, access: &Access, member: &Member, input: Password) -> Result<(Transaction<'static, Postgres>, User), ApiError> {
    let directory = directory::responsible(pool, Some(&member.user)).await?;
    if member.user.provider_id.is_some() && directory.is_none() {
        // There is no password to ask for, so the sign-in at the provider must be recent.
        if !sessions::is_recent(pool, &member.token).await? {
            return Err(ApiError::Forbidden(
                "Sign in again at your provider first. You can then change this for ten minutes.",
            ));
        }
    } else {
        let key = secrets::digest(&format!("password\n{}", member.user.id));
        sessions::count_attempt(pool, &key).await?;
        let right = match directory {
            Some(directory) => directory::is_password(pool, access, &directory, &member.user, &input.password).await?,
            None => secrets::verify_password(input.password, member.user.password_hash.clone()).await?,
        };
        if !right {
            return Err(WRONG_PASSWORD);
        }
        sessions::forget_attempts(pool, &key).await?;
    }
    let mut transaction = pool.begin().await?;
    let user = accounts::lock_user(&mut transaction, member.user.id).await?;
    // The account may have been recovered or disabled since the password was checked.
    if user.password_hash != member.user.password_hash
        || user.provider_id != member.user.provider_id
        || user.subject != member.user.subject
        || user.disabled_at.is_some()
    {
        return Err(sessions::SIGNED_OUT);
    }
    Ok((transaction, user))
}

pub async fn show(member: Member, keys: Keys, mailer: Mailer, State(pool): State<PgPool>) -> Result<Json<Value>, ApiError> {
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM recovery_codes WHERE user_id = $1")
        .bind(member.user.id)
        .fetch_one(&pool)
        .await?;
    let provider: Option<String> = sqlx::query_scalar("SELECT name FROM identity_providers WHERE id = $1 AND issuer IS NOT NULL")
        .bind(member.user.provider_id)
        .fetch_optional(&pool)
        .await?;
    let mut body = accounts::view(&member.user);
    body["provider"] = provider.into();
    body["recovery_codes"] = left.into();
    body["required"] = member.factor_required.into();
    body["available"] = keys.is_some().into();
    body["app"] = member.user.totp_since.is_some().into();
    body["email"] = member.user.email.clone().into();
    body["mail"] = mailer.is_ready().await?.into();
    Ok(Json(body))
}

/// Makes a key that counts only after a code of it was entered.
pub async fn start(member: Member, keys: Keys, access: Access, State(pool): State<PgPool>, Input(input): Input<Password>) -> Result<Json<Value>, ApiError> {
    let keyring = keyring(&keys)?;
    let (mut transaction, user) = confirmed(&pool, &access, &member, input).await?;
    let key = secrets::random::<KEY_BYTES>()?;
    keyring.put(&mut transaction, Kind::NewTotp, user.id, &key).await?;
    transaction.commit().await?;
    let key = base32(&key);
    let uri = format!("otpauth://totp/ProteoDesk:{}?secret={key}&issuer=ProteoDesk", user.username);
    Ok(Json(json!({ "key": key, "uri": uri })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Code {
    code: String,
}

pub async fn confirm(member: Member, keys: Keys, State(pool): State<PgPool>, Input(input): Input<Code>) -> Result<Json<Value>, ApiError> {
    let keyring = keyring(&keys)?;
    let attempts = secrets::digest(&format!("set-up\n{}", member.user.id));
    sessions::count_attempt(&pool, &attempts).await?;
    let mut transaction = pool.begin().await?;
    let user = accounts::lock_user(&mut transaction, member.user.id).await?;
    let Some(key) = keyring.get(&mut transaction, Kind::NewTotp, user.id).await? else {
        return Err(ApiError::Conflict("Start the set-up again"));
    };
    let Some(step) = totp::accept(&key, &plain(&input.code), OffsetDateTime::now_utc().unix_timestamp(), 0) else {
        return Err(ApiError::Forbidden("The code is wrong. Check the clock of the device with the app."));
    };
    clear_app(&mut transaction, user.id).await?;
    keyring.put(&mut transaction, Kind::Totp, user.id, &key).await?;
    sqlx::query("UPDATE users SET totp_since = now(), totp_step = $2 WHERE id = $1")
        .bind(user.id)
        .bind(step)
        .execute(&mut *transaction)
        .await?;
    let codes = new_recovery_codes(&mut transaction, user.id).await?;
    keep_only(&mut transaction, &member, true).await?;
    record(&mut transaction, &user, "user.second_factor_set").await?;
    transaction.commit().await?;
    sessions::forget_attempts(&pool, &attempts).await?;
    Ok(Json(json!({ "recovery_codes": codes })))
}

/// Ends the other sessions and notes whether the own one now counts as signed in with a second factor.
async fn keep_only(connection: &mut PgConnection, member: &Member, second_factor: bool) -> Result<(), ApiError> {
    let own = secrets::digest(&member.token);
    accounts::revoke_sessions(connection, member.user.id, Some(&own)).await?;
    let kept = sqlx::query("UPDATE sessions SET second_factor = $2 WHERE token_hash = $1 AND revoked_at IS NULL")
        .bind(own)
        .bind(second_factor)
        .execute(connection)
        .await?;
    // The session ended while this request was running.
    if kept.rows_affected() == 0 {
        return Err(sessions::SIGNED_OUT);
    }
    Ok(())
}

pub async fn replace_recovery_codes(
    member: Member,
    access: Access,
    State(pool): State<PgPool>,
    Input(input): Input<Password>,
) -> Result<Json<Value>, ApiError> {
    let (mut transaction, user) = confirmed(&pool, &access, &member, input).await?;
    if user.totp_since.is_none() {
        return Err(NOT_SET_UP);
    }
    let codes = new_recovery_codes(&mut transaction, user.id).await?;
    keep_only(&mut transaction, &member, true).await?;
    record(&mut transaction, &user, "user.recovery_codes").await?;
    transaction.commit().await?;
    Ok(Json(json!({ "recovery_codes": codes })))
}

pub async fn remove(member: Member, access: Access, State(pool): State<PgPool>, Input(input): Input<Password>) -> Result<StatusCode, ApiError> {
    let (mut transaction, user) = confirmed(&pool, &access, &member, input).await?;
    if user.totp_since.is_none() {
        return Err(NOT_SET_UP);
    }
    if member.factor_required && user.email.is_none() {
        return Err(MUST_KEEP_ONE);
    }
    clear_app(&mut transaction, user.id).await?;
    keep_only(&mut transaction, &member, user.email.is_some()).await?;
    record(&mut transaction, &user, "user.second_factor_remove").await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewAddress {
    password: String,
    address: String,
}

/// The kind of a step that verifies an address. It opens no session.
const EMAIL_STEP: &str = "email";

/// Sends a code to an address, which counts only after the code was entered.
pub async fn ask_email(
    member: Member,
    mailer: Mailer,
    access: Access,
    State(pool): State<PgPool>,
    Input(input): Input<NewAddress>,
) -> Result<Json<Value>, ApiError> {
    let address = mail::valid_address(&input.address)?;
    let (mut transaction, user) = confirmed(&pool, &access, &member, Password { password: input.password }).await?;
    let reference = secrets::new_token()?;
    let code = mail::new_code()?;
    sqlx::query("DELETE FROM sign_in_steps WHERE user_id = $1 AND kind = $2")
        .bind(user.id)
        .bind(EMAIL_STEP)
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        "INSERT INTO sign_in_steps (reference_hash, user_id, kind, expires_at, code_hash, address) \
         VALUES ($1, $2, $3, now() + make_interval(secs => $4), $5, $6)",
    )
    .bind(secrets::digest(&reference))
    .bind(user.id)
    .bind(EMAIL_STEP)
    .bind(f64::from(sessions::STEP_SECONDS))
    .bind(mail::code_hash(&reference, &code))
    .bind(&input.address)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    let text = mail::code_text("confirm this address in ProteoDesk", &code);
    mailer.send(user.id, address, "Confirm your email address", text).await?;
    Ok(Json(json!({ "reference": reference })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddressCode {
    reference: String,
    code: String,
}

pub async fn confirm_email(member: Member, State(pool): State<PgPool>, Input(input): Input<AddressCode>) -> Result<StatusCode, ApiError> {
    const WRONG_CODE: ApiError = ApiError::Forbidden("The code is wrong or no longer valid. Ask for a new one if this stays so.");
    if sessions::take_try(&pool, &input.reference, EMAIL_STEP).await? != Some(member.user.id) {
        return Err(WRONG_CODE);
    }
    let mut transaction = pool.begin().await?;
    let user = accounts::lock_user(&mut transaction, member.user.id).await?;
    let address: String = sqlx::query_scalar("DELETE FROM sign_in_steps WHERE reference_hash = $1 AND code_hash = $2 RETURNING address")
        .bind(secrets::digest(&input.reference))
        .bind(mail::code_hash(&input.reference, &input.code))
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(WRONG_CODE)?;
    sqlx::query("UPDATE users SET email = $2 WHERE id = $1")
        .bind(user.id)
        .bind(address)
        .execute(&mut *transaction)
        .await
        .map_err(|error| match error {
            sqlx::Error::Database(cause) if cause.is_unique_violation() => ApiError::Conflict("Another account uses this address"),
            other => other.into(),
        })?;
    keep_only(&mut transaction, &member, true).await?;
    record(&mut transaction, &user, "user.email_set").await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove_email(member: Member, access: Access, State(pool): State<PgPool>, Input(input): Input<Password>) -> Result<StatusCode, ApiError> {
    let (mut transaction, user) = confirmed(&pool, &access, &member, input).await?;
    if user.email.is_none() {
        return Err(ApiError::Conflict("This account has no email address"));
    }
    if member.factor_required && user.totp_since.is_none() {
        return Err(MUST_KEEP_ONE);
    }
    sqlx::query("UPDATE users SET email = NULL WHERE id = $1")
        .bind(user.id)
        .execute(&mut *transaction)
        .await?;
    keep_only(&mut transaction, &member, user.totp_since.is_some()).await?;
    record(&mut transaction, &user, "user.email_remove").await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Lets someone who lost the app and the recovery codes sign in with the password alone.
pub async fn reset(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    if admin.user().id == id {
        return Err(ApiError::Conflict("Use My account for your own second factor"));
    }
    let mut transaction = pool.begin().await?;
    let user = accounts::lock_user(&mut transaction, id).await?;
    if user.factor().is_none() {
        return Err(NOT_SET_UP);
    }
    clear(&mut transaction, id).await?;
    accounts::revoke_sessions(&mut transaction, id, None).await?;
    let event = Event {
        actor: admin.actor(),
        action: "user.second_factor_reset",
        scope: "users",
        target: &user.username,
        changes: json!({}),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(FromRow)]
struct OwnSession {
    id: Uuid,
    kind: String,
    created_at: OffsetDateTime,
    expires_at: OffsetDateTime,
    current: bool,
}

pub async fn own_sessions(member: Member, State(pool): State<PgPool>) -> Result<Json<Value>, ApiError> {
    let sessions: Vec<OwnSession> = sqlx::query_as(
        "SELECT id, kind, created_at, expires_at, token_hash = $2 AS current FROM sessions \
         WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > now() ORDER BY created_at DESC, id",
    )
    .bind(member.user.id)
    .bind(secrets::digest(&member.token))
    .fetch_all(&pool)
    .await?;
    let view = |session: &OwnSession| {
        json!({
            "id": session.id,
            "kind": session.kind,
            "created_at": session.created_at.format(&Rfc3339).ok(),
            "expires_at": session.expires_at.format(&Rfc3339).ok(),
            "current": session.current,
        })
    };
    Ok(Json(json!({ "items": sessions.iter().map(view).collect::<Vec<_>>() })))
}

pub async fn end_own_session(member: Member, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let ended = sqlx::query("UPDATE sessions SET revoked_at = now() WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL")
        .bind(id)
        .bind(member.user.id)
        .execute(&mut *transaction)
        .await?;
    if ended.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    sessions::record_end(&mut transaction, &member.user).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
enum Needed {
    Nobody,
    Administrators,
    Everyone,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    second_factor: Needed,
}

pub async fn settings(_: Admin, State(pool): State<PgPool>) -> Result<Json<Settings>, ApiError> {
    let second_factor = sqlx::query_scalar("SELECT second_factor FROM sign_in_settings").fetch_one(&pool).await?;
    Ok(Json(Settings { second_factor }))
}

pub async fn set_settings(admin: Admin, State(pool): State<PgPool>, Input(wanted): Input<Settings>) -> Result<StatusCode, ApiError> {
    if wanted.second_factor != Needed::Nobody && !admin.has_second_factor() {
        return Err(ApiError::Conflict("Set up your own second factor under My account first"));
    }
    let mut transaction = pool.begin().await?;
    let before: Needed = sqlx::query_scalar("SELECT second_factor FROM sign_in_settings FOR UPDATE")
        .fetch_one(&mut *transaction)
        .await?;
    sqlx::query("UPDATE sign_in_settings SET second_factor = $1")
        .bind(wanted.second_factor)
        .execute(&mut *transaction)
        .await?;
    let ended = sqlx::query(
        "UPDATE sessions SET revoked_at = now() WHERE revoked_at IS NULL AND NOT second_factor \
         AND user_id IN (SELECT user_id FROM second_factor_required)",
    )
    .execute(&mut *transaction)
    .await?;
    let event = Event {
        actor: admin.actor(),
        action: "sign_in.settings",
        scope: "sessions",
        target: "second factor",
        changes: json!({ "before": before, "after": wanted.second_factor, "ended": ended.rows_affected() }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::base32;

    /// RFC 4648, section 10, without the padding.
    #[test]
    fn base32_matches_the_standard() {
        for (bytes, text) in [
            ("", ""),
            ("f", "MY"),
            ("fo", "MZXQ"),
            ("foo", "MZXW6"),
            ("foob", "MZXW6YQ"),
            ("fooba", "MZXW6YTB"),
        ] {
            assert_eq!(base32(bytes.as_bytes()), text);
        }
    }
}
