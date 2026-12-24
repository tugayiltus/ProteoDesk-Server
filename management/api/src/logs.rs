//! Reads a log as a page or as a CSV file. Both use one statement, so they hold the same rows (ADR-0015).

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Json;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::Query;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, FromRow, PgPool};
use tokio::sync::{Semaphore, mpsc};
use tokio::time::timeout;
use uuid::Uuid;

use crate::http::{ApiError, Page};

/// Rows that are read from the database at once for a file.
const CSV_ROWS: usize = 500;
/// How long a slow reader may keep a database connection waiting.
const CSV_WAIT: Duration = Duration::from_secs(30);
/// The time for a whole file, also when the reader always takes the next part just in time.
const CSV_TIME: Duration = Duration::from_secs(600);
/// Each file holds a database connection, and everything else needs some too.
static CSV_FILES: Semaphore = Semaphore::const_new(3);
/// How long a new file waits for the end of another one.
const CSV_QUEUE: Duration = Duration::from_secs(5);

/// Which rows of a log are wanted.
#[derive(Deserialize)]
pub struct Filter {
    /// The RustDesk ID of a device, or the target of an administrative action.
    device: Option<String>,
}

pub type Wanted = Query<Filter>;

/// A log with its rows as JSON objects.
pub trait Log: for<'r> FromRow<'r, PgRow> + Serialize + Send + Unpin + 'static {
    const NAME: &'static str;
    /// The fields of a row in the order of the file.
    const COLUMNS: &'static [&'static str];
    /// Selects the ordered rows for the limited administrator or NULL in `$1` and the wanted device or NULL in `$2`.
    fn statement() -> String;
}

pub async fn page<L: Log>(pool: &PgPool, limit: Option<Uuid>, filter: &Filter, page: &Page) -> Result<Json<Value>, ApiError> {
    let statement = L::statement();
    let total: i64 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM ({statement}) log")))
        .bind(limit)
        .bind(&filter.device)
        .fetch_one(pool)
        .await?;
    let items: Vec<L> = sqlx::query_as(AssertSqlSafe(format!("{statement} LIMIT $3 OFFSET $4")))
        .bind(limit)
        .bind(&filter.device)
        .bind(page.limit)
        .bind(page.offset)
        .fetch_all(pool)
        .await?;
    Ok(Json(json!({ "total": total, "items": items })))
}

/// Sends all rows. A failure breaks the download off, so that a part never looks like the whole file.
pub async fn csv<L: Log>(pool: PgPool, limit: Option<Uuid>, filter: Filter) -> Result<Response, ApiError> {
    let permit = timeout(CSV_QUEUE, CSV_FILES.acquire()).await.map_err(|_| ApiError::TooManyRequests)?;
    let permit = permit.map_err(anyhow::Error::from)?;
    let (sender, receiver) = mpsc::channel(1);
    tokio::spawn(async move {
        let written = timeout(CSV_TIME, write::<L>(&pool, limit, &filter, &sender)).await;
        drop(permit);
        if let Err(error) = written.unwrap_or_else(|late| Err(late.into())) {
            tracing::error!(%error, log = L::NAME, "the file was broken off");
            // Nobody reads this any more after a closed download.
            sender.send(Err(error)).await.ok();
        }
    });
    let headers = [
        (CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
        (CONTENT_DISPOSITION, format!("attachment; filename=\"{}.csv\"", L::NAME)),
    ];
    Ok((headers, Body::new(Parts(receiver))).into_response())
}

struct Parts(mpsc::Receiver<anyhow::Result<Bytes>>);

impl HttpBody for Parts {
    type Data = Bytes;
    type Error = anyhow::Error;

    fn poll_frame(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<anyhow::Result<http_body::Frame<Bytes>>>> {
        self.0.poll_recv(context).map(|part| part.map(|part| part.map(http_body::Frame::data)))
    }
}

async fn write<L: Log>(pool: &PgPool, limit: Option<Uuid>, filter: &Filter, sender: &mpsc::Sender<anyhow::Result<Bytes>>) -> anyhow::Result<()> {
    let mut transaction = pool.begin().await?;
    sqlx::query(AssertSqlSafe(format!("DECLARE rows NO SCROLL CURSOR FOR {}", L::statement())))
        .bind(limit)
        .bind(&filter.device)
        .execute(&mut *transaction)
        .await?;
    let mut text = L::COLUMNS.join(",") + "\r\n";
    loop {
        // The text is the same for all logs, but the columns are not. A kept statement would mix them up.
        let rows: Vec<L> = sqlx::query_as(AssertSqlSafe(format!("FETCH {CSV_ROWS} FROM rows")))
            .persistent(false)
            .fetch_all(&mut *transaction)
            .await?;
        let last = rows.len() < CSV_ROWS;
        for row in rows {
            let row = serde_json::to_value(row)?;
            let cells: Vec<String> = L::COLUMNS.iter().map(|column| cell(&row[column])).collect();
            text += &(cells.join(",") + "\r\n");
        }
        sender.send_timeout(Ok(std::mem::take(&mut text).into()), CSV_WAIT).await?;
        if last {
            return Ok(());
        }
    }
}

/// A spreadsheet runs a cell that starts like a formula, so such a text gets an apostrophe. Depending on the
/// language of the computer it splits the file at another character than the comma, so each part counts.
fn cell(value: &Value) -> String {
    let text = match value {
        Value::Null => return String::new(),
        Value::String(text) => text.clone(),
        Value::Number(number) => return format!("\"{number}\""),
        other => other.to_string(),
    };
    let mut cell = String::from("\"");
    let mut starts = true;
    for character in text.chars() {
        match character {
            ',' | ';' | '\t' | '\r' | '\n' => starts = true,
            '"' => cell.push('"'),
            '=' | '+' | '-' | '@' | '＝' | '＋' | '－' | '＠' if starts => {
                cell.push('\'');
                starts = false;
            }
            other => starts &= other.is_whitespace(),
        }
        cell.push(character);
    }
    cell + "\""
}
