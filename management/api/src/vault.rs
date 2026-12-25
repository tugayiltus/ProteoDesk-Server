//! Secrets that the service must read again, sealed with a key from a file (ADR-0016).

use std::path::Path;

use anyhow::{Context, anyhow, bail, ensure};
use aws_lc_rs::aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::secrets;

pub const KEY_FILE: &str = "PROTEODESK_SECRETS_KEY_FILE";
const KEY_BYTES: usize = 32;
const KEY_ID_CHARS: usize = 16;

#[derive(Clone, Copy)]
pub enum Kind {
    Totp,
    /// A key that no code has confirmed yet.
    NewTotp,
    Smtp,
    /// The secret of this service at an identity provider.
    Oidc,
    /// The password of the account that searches the directory.
    Directory,
    /// The device password for a whole shared address book.
    Book,
    /// The device password, or its hash, of one entry of an address book.
    BookEntry,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Totp => "totp",
            Self::NewTotp => "totp-new",
            Self::Smtp => "smtp",
            Self::Oidc => "oidc",
            Self::Directory => "directory",
            Self::Book => "book",
            Self::BookEntry => "book_entry",
        }
    }
}

struct Key {
    id: String,
    key: RandomizedNonceKey,
}

/// The first key seals. The others only open values from before a key change.
pub struct Keyring {
    current: Key,
    old: Vec<Key>,
}

/// A new key as one line of the key file.
pub fn new_key() -> anyhow::Result<String> {
    secrets::new_token()
}

fn key(line: &str) -> anyhow::Result<Key> {
    ensure!(line.len() == 2 * KEY_BYTES && line.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let line = line.to_ascii_lowercase();
    let bytes = (0..KEY_BYTES)
        .map(|at| u8::from_str_radix(&line[2 * at..2 * at + 2], 16))
        .collect::<Result<Vec<_>, _>>()?;
    let mut id = secrets::hex(&secrets::digest(&format!("key id:{line}")));
    id.truncate(KEY_ID_CHARS);
    let key = RandomizedNonceKey::new(&AES_256_GCM, &bytes).map_err(|_| anyhow!("unusable key"))?;
    Ok(Key { id, key })
}

/// Binds a value to its place, so that it cannot be moved to another row.
fn place(kind: &str, owner: Uuid, key_id: &str) -> Aad<String> {
    Aad::from(format!("proteodesk:{kind}:{owner}:{key_id}"))
}

fn seal(key: &Key, kind: &str, owner: Uuid, secret: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut data = secret.to_vec();
    let nonce = key
        .key
        .seal_in_place_append_tag(place(kind, owner, &key.id), &mut data)
        .map_err(|_| anyhow!("sealing failed"))?;
    Ok([nonce.as_ref().as_slice(), &data].concat())
}

/// Tells whether there was one. Needs no key.
pub async fn remove(connection: &mut PgConnection, kind: Kind, owner: Uuid) -> sqlx::Result<bool> {
    let removed = sqlx::query("DELETE FROM sealed_secrets WHERE kind = $1 AND owner = $2")
        .bind(kind.name())
        .bind(owner)
        .execute(connection)
        .await?;
    Ok(removed.rows_affected() > 0)
}

/// Those of the owners that have a secret. Needs no key.
pub async fn existing(connection: &mut PgConnection, kind: Kind, owners: &[Uuid]) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar("SELECT owner FROM sealed_secrets WHERE kind = $1 AND owner = ANY($2)")
        .bind(kind.name())
        .bind(owners)
        .fetch_all(connection)
        .await
}

impl Keyring {
    pub fn read(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        Self::parse(&text)
    }

    /// One key per line, the current one first.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let mut keys: Vec<Key> = Vec::new();
        for (at, line) in text.lines().enumerate() {
            let key = key(line.trim()).with_context(|| format!("line {} is not a key of {} hexadecimal digits", at + 1, 2 * KEY_BYTES))?;
            ensure!(keys.iter().all(|other| other.id != key.id), "line {} repeats a key", at + 1);
            keys.push(key);
        }
        ensure!(!keys.is_empty(), "the file has no key");
        let current = keys.remove(0);
        Ok(Self { current, old: keys })
    }

    fn open(&self, kind: &str, owner: Uuid, key_id: &str, sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
        let key = std::iter::once(&self.current)
            .chain(&self.old)
            .find(|key| key.id == key_id)
            .with_context(|| format!("the key {key_id} is not in the key file"))?;
        let (nonce, data) = sealed.split_at_checked(NONCE_LEN).context("a sealed value is too short")?;
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| anyhow!("unusable nonce"))?;
        let mut data = data.to_vec();
        let secret = key
            .key
            .open_in_place(nonce, place(kind, owner, key_id), &mut data)
            .map_err(|_| anyhow!("the sealed {kind} value of {owner} was changed or moved"))?;
        Ok(secret.to_vec())
    }

    pub async fn put(&self, connection: &mut PgConnection, kind: Kind, owner: Uuid, secret: &[u8]) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO sealed_secrets (kind, owner, key_id, sealed) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (kind, owner) DO UPDATE SET key_id = excluded.key_id, sealed = excluded.sealed, changed_at = clock_timestamp()",
        )
        .bind(kind.name())
        .bind(owner)
        .bind(&self.current.id)
        .bind(seal(&self.current, kind.name(), owner, secret)?)
        .execute(connection)
        .await?;
        Ok(())
    }

    pub async fn get(&self, connection: &mut PgConnection, kind: Kind, owner: Uuid) -> anyhow::Result<Option<Vec<u8>>> {
        let row: Option<(String, Vec<u8>)> = sqlx::query_as("SELECT key_id, sealed FROM sealed_secrets WHERE kind = $1 AND owner = $2")
            .bind(kind.name())
            .bind(owner)
            .fetch_optional(connection)
            .await?;
        row.map(|(key_id, sealed)| self.open(kind.name(), owner, &key_id, &sealed)).transpose()
    }

    /// Fails when the database has values of a key that is not in the file.
    pub async fn check(&self, pool: &PgPool) -> anyhow::Result<()> {
        let known: Vec<&str> = std::iter::once(&self.current).chain(&self.old).map(|key| key.id.as_str()).collect();
        let missing: Vec<String> = sqlx::query_scalar("SELECT DISTINCT key_id FROM sealed_secrets WHERE key_id <> ALL($1)")
            .bind(known)
            .fetch_all(pool)
            .await?;
        if !missing.is_empty() {
            bail!("the database has secrets sealed with keys that are not in the key file: {}", missing.join(", "));
        }
        Ok(())
    }

    /// Seals every value of an old key with the current one. Each value is saved on
    /// its own, so a run that stopped can be started again.
    pub async fn reseal(&self, pool: &PgPool) -> anyhow::Result<u64> {
        self.check(pool).await?;
        let mut count = 0;
        loop {
            let mut transaction = pool.begin().await?;
            let row: Option<(String, Uuid, String, Vec<u8>)> =
                sqlx::query_as("SELECT kind, owner, key_id, sealed FROM sealed_secrets WHERE key_id <> $1 LIMIT 1 FOR UPDATE")
                    .bind(&self.current.id)
                    .fetch_optional(&mut *transaction)
                    .await?;
            let Some((kind, owner, key_id, sealed)) = row else {
                return Ok(count);
            };
            let secret = self.open(&kind, owner, &key_id, &sealed)?;
            sqlx::query("UPDATE sealed_secrets SET key_id = $3, sealed = $4 WHERE kind = $1 AND owner = $2")
                .bind(&kind)
                .bind(owner)
                .bind(&self.current.id)
                .bind(seal(&self.current, &kind, owner, &secret)?)
                .execute(&mut *transaction)
                .await?;
            transaction.commit().await?;
            count += 1;
        }
    }
}
