//! Takes over the devices that an earlier server knows. Only someone with a shell on the server can ask for it.
//!
//! That server never checked what a device said about itself. So its list says which IDs exist and nothing more: the
//! devices stay unverified, without key, group and policy, until they are enrolled and prove their key (ADR-0010).

use std::fmt;

use anyhow::{Context, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::audit::{self, Event};
use crate::devices::{MAX_ID_BYTES, MAX_UUID_BYTES, usable};

const FIELDS: &str = "a line must be the ID and the machine code in hexadecimal and the time in seconds, separated by |";

struct Line {
    rustdesk_id: String,
    /// In the form in which the client sends it to the service.
    uuid: String,
    registered: u32,
}

/// What happened to the devices of the list.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub added: usize,
    /// The same machine is already there. It stays as it is.
    pub known: usize,
    /// Another machine has this ID, or the ID is kept for one. Nothing changes.
    pub taken: Vec<String>,
    /// IDs and machine codes that no client can send.
    pub unusable: Vec<String>,
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for id in &self.taken {
            writeln!(f, "not imported, the ID belongs to another machine: {id}")?;
        }
        for id in &self.unusable {
            writeln!(f, "not imported, not a usable ID or machine code: {id}")?;
        }
        let (taken, unusable) = (self.taken.len(), self.unusable.len());
        write!(f, "added={} known={} taken={taken} unusable={unusable}", self.added, self.known)
    }
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.chars().map(|c| c.to_digit(16).and_then(|d| u8::try_from(d).ok())).collect::<Option<_>>()?;
    let (pairs, rest) = digits.as_chunks::<2>();
    rest.is_empty().then(|| pairs.iter().map(|[high, low]| (high << 4) | low).collect())
}

fn parse(line: &str) -> Option<Line> {
    let mut fields = line.split('|');
    let line = Line {
        rustdesk_id: String::from_utf8_lossy(&from_hex(fields.next()?)?).into_owned(),
        uuid: STANDARD.encode(from_hex(fields.next()?)?),
        registered: fields.next()?.parse().ok()?,
    };
    fields.next().is_none().then_some(line)
}

/// Adds the devices of the list to the account of a global administrator, all or none. With `rehearsal` it only tells
/// what would happen. A second run adds nothing twice.
pub async fn devices(pool: &PgPool, owner: &str, list: &str, rehearsal: bool) -> anyhow::Result<Outcome> {
    let mut lines = Vec::new();
    for (number, line) in list.lines().enumerate() {
        lines.push(parse(line).with_context(|| format!("line {}: {FIELDS}", number + 1))?);
    }
    let mut transaction = pool.begin().await?;
    let owner: Option<(Uuid, String)> =
        sqlx::query_as("SELECT id, username FROM users WHERE username = lower($1) AND is_admin AND disabled_at IS NULL FOR UPDATE")
            .bind(owner)
            .fetch_optional(&mut *transaction)
            .await?;
    let Some((owner, owner_name)) = owner else {
        bail!("there is no active global administrator with this user name");
    };
    // Nobody adds a device or changes an ID meanwhile. One lock for each ID would be too many for a long list.
    sqlx::query("LOCK TABLE devices, device_id_changes, former_device_ids IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *transaction)
        .await?;
    let mut outcome = Outcome::default();
    for line in lines {
        if !usable(&line.rustdesk_id, MAX_ID_BYTES) || !usable(&line.uuid, MAX_UUID_BYTES) {
            outcome.unusable.push(line.rustdesk_id.escape_debug().to_string());
            continue;
        }
        // The old server saw the device then. The service has not seen it yet.
        let added = sqlx::query(
            "INSERT INTO devices (id, rustdesk_id, uuid, owner_id, last_seen_at) \
             SELECT $1, $2, $3, $4, least(to_timestamp($5), now()) \
             WHERE NOT EXISTS (SELECT FROM former_device_ids WHERE rustdesk_id = $2) \
             AND NOT EXISTS (SELECT FROM device_id_changes WHERE new_id = $2 AND state = 'waiting' AND expires_at > now()) \
             ON CONFLICT (rustdesk_id) DO NOTHING",
        )
        .bind(Uuid::new_v4())
        .bind(&line.rustdesk_id)
        .bind(&line.uuid)
        .bind(owner)
        .bind(f64::from(line.registered))
        .execute(&mut *transaction)
        .await?;
        if added.rows_affected() == 0 {
            let same: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM devices WHERE rustdesk_id = $1 AND uuid = $2)")
                .bind(&line.rustdesk_id)
                .bind(&line.uuid)
                .fetch_one(&mut *transaction)
                .await?;
            if same {
                outcome.known += 1;
            } else {
                outcome.taken.push(line.rustdesk_id);
            }
            continue;
        }
        let event = Event {
            actor: None,
            action: "device.import",
            scope: "devices",
            target: &line.rustdesk_id,
            changes: json!({ "verified": false, "owner": owner_name }),
        };
        audit::record_own(&mut transaction, event).await?;
        outcome.added += 1;
    }
    if rehearsal {
        transaction.rollback().await?;
    } else {
        transaction.commit().await?;
    }
    Ok(outcome)
}
