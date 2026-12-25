//! Random codes and password hashing.

use anyhow::{Context, anyhow};
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{Error, PasswordHasher, PasswordVerifier};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

const TOKEN_BYTES: usize = 32;

/// Each Argon2id run needs about 19 MiB, so parallel runs are limited.
static HASHING: Semaphore = Semaphore::const_new(4);

/// Returns a random 256-bit value as text. Only its `digest` may be stored.
pub fn new_token() -> anyhow::Result<String> {
    Ok(hex(&random::<TOKEN_BYTES>()?))
}

pub fn random<const N: usize>() -> anyhow::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|error| anyhow!("no secure random data: {error}"))?;
    Ok(bytes)
}

pub fn digest(value: &str) -> Vec<u8> {
    Sha256::digest(value.as_bytes()).to_vec()
}

/// The CSRF token belongs to one session and does not reveal the session token.
pub fn csrf_token(session_token: &str) -> String {
    hex(&digest(&format!("csrf:{session_token}")))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub async fn hash_password(password: String) -> anyhow::Result<String> {
    let _permit = HASHING.acquire().await?;
    let hash = tokio::task::spawn_blocking(move || Argon2::default().hash_password(password.as_bytes()).map(|hash| hash.to_string())).await?;
    hash.context("password hashing failed")
}

/// Checks a password. Without a stored hash it does the same amount of work and
/// returns false, so the response time does not show which accounts exist.
pub async fn verify_password(password: String, stored: Option<String>) -> anyhow::Result<bool> {
    let _permit = HASHING.acquire().await?;
    let result = tokio::task::spawn_blocking(move || -> Result<bool, Error> {
        let argon2 = Argon2::default();
        let Some(stored) = stored else {
            argon2.hash_password(password.as_bytes())?;
            return Ok(false);
        };
        match argon2.verify_password(password.as_bytes(), &PasswordHash::new(&stored)?) {
            Ok(()) => Ok(true),
            Err(Error::PasswordInvalid) => Ok(false),
            Err(error) => Err(error),
        }
    })
    .await?;
    result.context("password check failed")
}
