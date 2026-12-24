//! Notes on connections. Everybody in the scope of a connection reads them, and each author changes only their own (ADR-0015).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::audit::{self, Event};
use crate::devices;
use crate::http::ApiError;
use crate::sessions::Staff;

const MAX_NOTE_CHARS: usize = 2000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    /// An empty text deletes the note.
    text: String,
}

pub async fn write(staff: Staff, State(pool): State<PgPool>, Path(id): Path<Uuid>, Json(note): Json<Note>) -> Result<StatusCode, ApiError> {
    let text = note.text.trim();
    if text.chars().count() > MAX_NOTE_CHARS {
        return Err(ApiError::BadRequest("The note is too long"));
    }
    let mut transaction = pool.begin().await?;
    let device: String = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT c.rustdesk_id FROM connections c WHERE c.id = $2 AND {} FOR KEY SHARE",
        devices::in_scope("c.device_id")
    )))
    .bind(staff.limit())
    .bind(id)
    .fetch_optional(&mut *transaction)
    .await?
    .ok_or(ApiError::NotFound)?;
    if text.is_empty() {
        sqlx::query("DELETE FROM connection_notes WHERE connection_id = $1 AND author_id = $2")
            .bind(id)
            .bind(staff.user.id)
            .execute(&mut *transaction)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO connection_notes (connection_id, author_id, author_name, text) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (connection_id, author_id) DO UPDATE SET text = EXCLUDED.text, author_name = EXCLUDED.author_name, changed_at = now()",
        )
        .bind(id)
        .bind(staff.user.id)
        .bind(&staff.user.username)
        .bind(text)
        .execute(&mut *transaction)
        .await?;
    }
    let event = Event {
        actor: staff.actor(),
        action: "connection.note",
        scope: "connections",
        target: &device,
        changes: json!({ "connection": id, "deleted": text.is_empty() }),
    };
    audit::record(&mut transaction, event).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
