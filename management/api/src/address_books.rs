//! Address books of the stock client: the personal one of each account and the shared ones.

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::accounts::{User, printable_name};
use crate::client::{Caller, ClientPage};
use crate::devices::{MAX_ID_BYTES, usable};
use crate::http::{ApiError, Input};
use crate::saved_passwords::{self, Sent};
use crate::second_factor::Keys;
use crate::shared_books::Rule;
use crate::vault::Kind;

const MAX_TEXT_CHARS: usize = 1000;
/// ARGB, a neutral grey. People can change it in the client.
const NEW_TAG_COLOR: i64 = 0xFF60_7D8B;
/// The same answer for an unknown book, so it does not show which books exist.
const NO_ACCESS: ApiError = ApiError::Forbidden("This address book is not available");

/// The most entries one book may have. Without it a book has no limit.
#[derive(Clone, Copy)]
pub struct EntryLimit(pub u32);

pub async fn settings(_: Caller, limit: Option<Extension<EntryLimit>>) -> Json<Value> {
    Json(json!({ "max_peer_one_ab": limit.map_or(0, |Extension(EntryLimit(limit))| limit) }))
}

/// Returns the caller's book and creates it on first use.
pub async fn personal(caller: Caller, State(pool): State<PgPool>) -> Result<Json<Value>, ApiError> {
    sqlx::query("INSERT INTO address_books (id, owner_id) VALUES ($1, $2) ON CONFLICT (owner_id) WHERE name IS NULL DO NOTHING")
        .bind(Uuid::new_v4())
        .bind(caller.user.id)
        .execute(&pool)
        .await?;
    let guid: Uuid = sqlx::query_scalar("SELECT id FROM address_books WHERE owner_id = $1 AND name IS NULL")
        .bind(caller.user.id)
        .fetch_one(&pool)
        .await?;
    Ok(Json(json!({ "guid": guid })))
}

pub async fn shared(caller: Caller, keys: Keys, State(pool): State<PgPool>, ClientPage(page): ClientPage) -> Result<Json<Value>, ApiError> {
    let mut transaction = pool.begin().await?;
    // As in `lock`, for all books of the user and always in the same order.
    let locked: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM address_books WHERE id IN (SELECT book_id FROM address_book_access WHERE user_id = $1 AND shared) ORDER BY id")
            .bind(caller.user.id)
            .fetch_all(&mut *transaction)
            .await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM address_book_access WHERE user_id = $1 AND shared AND book_id = ANY($2)")
        .bind(caller.user.id)
        .bind(&locked)
        .fetch_one(&mut *transaction)
        .await?;
    let books: Vec<(Uuid, String, String, i16)> = sqlx::query_as(
        "SELECT b.id, b.name, u.username, a.rule FROM address_book_access a JOIN address_books b ON b.id = a.book_id \
         JOIN users u ON u.id = b.owner_id WHERE a.user_id = $1 AND a.shared AND b.id = ANY($4) ORDER BY lower(b.name) LIMIT $2 OFFSET $3",
    )
    .bind(caller.user.id)
    .bind(page.limit)
    .bind(page.offset)
    .bind(&locked)
    .fetch_all(&mut *transaction)
    .await?;
    let ids: Vec<Uuid> = books.iter().map(|book| book.0).collect();
    let passwords = saved_passwords::read(&mut transaction, &keys, &caller.user, Kind::Book, &ids).await?;
    transaction.commit().await?;
    let data: Vec<Value> = books
        .iter()
        .map(|(guid, name, owner, rule)| {
            let mut book = json!({ "guid": guid, "name": name, "owner": owner, "rule": rule });
            if let Some(password) = passwords.get(guid) {
                book["info"] = json!({ "password": password });
            }
            book
        })
        .collect();
    Ok(Json(json!({ "total": total, "data": data })))
}

/// Starts a transaction on a book where this user has at least the rule `need`.
/// The lock runs changes to one book in turn.
async fn lock(pool: &PgPool, user: &User, guid: &str, need: Rule) -> Result<(Transaction<'static, Postgres>, Uuid), ApiError> {
    let book = Uuid::parse_str(guid).map_err(|_| NO_ACCESS)?;
    let mut transaction = pool.begin().await?;
    let query = if need == Rule::Read {
        "SELECT FROM address_books WHERE id = $1 FOR SHARE"
    } else {
        "SELECT FROM address_books WHERE id = $1 FOR UPDATE"
    };
    sqlx::query(query).bind(book).execute(&mut *transaction).await?;
    // A second statement sees the shares that changed while the first one waited.
    let rule: Option<Rule> = sqlx::query_scalar("SELECT rule FROM address_book_access WHERE book_id = $1 AND user_id = $2")
        .bind(book)
        .bind(user.id)
        .fetch_optional(&mut *transaction)
        .await?;
    match rule {
        None => Err(NO_ACCESS),
        Some(rule) if rule < need => Err(ApiError::Forbidden("You can only read this address book")),
        Some(_) => Ok((transaction, book)),
    }
}

#[derive(Deserialize)]
pub struct BookQuery {
    ab: String,
}

#[derive(FromRow)]
struct Entry {
    rustdesk_id: String,
    alias: String,
    username: String,
    hostname: String,
    platform: String,
    note: String,
    tags: Vec<String>,
    secret_id: Uuid,
}

pub async fn peers(
    caller: Caller,
    keys: Keys,
    State(pool): State<PgPool>,
    ClientPage(page): ClientPage,
    Query(query): Query<BookQuery>,
) -> Result<Json<Value>, ApiError> {
    let (mut transaction, book) = lock(&pool, &caller.user, &query.ab, Rule::Read).await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM address_book_peers WHERE book_id = $1")
        .bind(book)
        .fetch_one(&mut *transaction)
        .await?;
    let entries: Vec<Entry> = sqlx::query_as("SELECT * FROM address_book_peers WHERE book_id = $1 ORDER BY rustdesk_id LIMIT $2 OFFSET $3")
        .bind(book)
        .bind(page.limit)
        .bind(page.offset)
        .fetch_all(&mut *transaction)
        .await?;
    let secrets: Vec<Uuid> = entries.iter().map(|entry| entry.secret_id).collect();
    let passwords = saved_passwords::read(&mut transaction, &keys, &caller.user, Kind::BookEntry, &secrets).await?;
    let is_shared: bool = sqlx::query_scalar("SELECT name IS NOT NULL FROM address_books WHERE id = $1")
        .bind(book)
        .fetch_one(&mut *transaction)
        .await?;
    transaction.commit().await?;
    let password_field = if is_shared { "password" } else { "hash" };
    let data: Vec<Value> = entries
        .iter()
        .map(|entry| {
            let mut data = json!({
                "id": entry.rustdesk_id,
                "alias": entry.alias,
                "username": entry.username,
                "hostname": entry.hostname,
                "platform": entry.platform,
                "note": entry.note,
                "tags": entry.tags,
            });
            if let Some(password) = passwords.get(&entry.secret_id) {
                data[password_field] = json!(password);
            }
            data
        })
        .collect();
    Ok(Json(json!({ "total": total, "data": data })))
}

/// A new entry, or the changed fields of an existing one. Other fields are ignored.
#[derive(Deserialize)]
pub struct EntryInput {
    id: String,
    alias: Option<String>,
    username: Option<String>,
    hostname: Option<String>,
    platform: Option<String>,
    note: Option<String>,
    tags: Option<Vec<String>>,
    #[serde(flatten)]
    secret: Sent,
}

pub fn storable(text: &str) -> bool {
    text.chars().count() <= MAX_TEXT_CHARS && !text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

impl EntryInput {
    fn check(&self) -> Result<(), ApiError> {
        let texts = [&self.alias, &self.username, &self.hostname, &self.platform, &self.note];
        let tags = self.tags.iter().flatten();
        if usable(&self.id, MAX_ID_BYTES) && texts.into_iter().flatten().chain(tags).all(|text| storable(text)) {
            return Ok(());
        }
        Err(ApiError::BadRequest("The entry has an ID or text that cannot be stored"))
    }
}

/// Adds an empty entry to a locked address book, and tells whether the ID is new there.
async fn insert(connection: &mut PgConnection, book: Uuid, rustdesk_id: &str, limit: Option<EntryLimit>) -> Result<bool, ApiError> {
    let added = sqlx::query("INSERT INTO address_book_peers (book_id, rustdesk_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(book)
        .bind(rustdesk_id)
        .execute(&mut *connection)
        .await?;
    if added.rows_affected() == 0 {
        return Ok(false);
    }
    if let Some(EntryLimit(limit)) = limit {
        let entries: i64 = sqlx::query_scalar("SELECT count(*) FROM address_book_peers WHERE book_id = $1")
            .bind(book)
            .fetch_one(connection)
            .await?;
        if entries > i64::from(limit) {
            return Err(ApiError::Conflict("This address book is full"));
        }
    }
    Ok(true)
}

/// An entry that an API token puts into a shared address book.
pub struct Assigned<'a> {
    pub id: &'a str,
    pub alias: Option<&'a str>,
    pub note: Option<&'a str>,
    pub tag: Option<&'a str>,
}

/// Adds or changes the entry. What the call does not name stays, and so do the other tags.
pub async fn assign(connection: &mut PgConnection, book: &str, entry: &Assigned<'_>, limit: Option<EntryLimit>) -> Result<(), ApiError> {
    const UNKNOWN: ApiError = ApiError::Unknown("There is no shared address book with this name");
    if ![entry.alias, entry.note].into_iter().flatten().all(storable) {
        return Err(ApiError::BadRequest("The entry has text that cannot be stored"));
    }
    if let Some(tag) = entry.tag {
        check_tag_name(tag)?;
    }
    let name = printable_name(book).ok_or(UNKNOWN)?;
    let book: Uuid = sqlx::query_scalar("SELECT id FROM address_books WHERE lower(name) = lower($1) FOR UPDATE")
        .bind(name)
        .fetch_optional(&mut *connection)
        .await?
        .ok_or(UNKNOWN)?;
    insert(connection, book, entry.id, limit).await?;
    if let Some(tag) = entry.tag {
        sqlx::query("INSERT INTO address_book_tags (book_id, name, color) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
            .bind(book)
            .bind(tag)
            .bind(NEW_TAG_COLOR)
            .execute(&mut *connection)
            .await?;
    }
    sqlx::query(
        "UPDATE address_book_peers SET alias = COALESCE($3, alias), note = COALESCE($4, note), \
         tags = CASE WHEN $5 IS NULL OR $5 = ANY(tags) THEN tags ELSE ARRAY(SELECT unnest(tags || $5) ORDER BY 1) END \
         WHERE book_id = $1 AND rustdesk_id = $2",
    )
    .bind(book)
    .bind(entry.id)
    .bind(entry.alias)
    .bind(entry.note)
    .bind(entry.tag)
    .execute(connection)
    .await?;
    Ok(())
}

pub async fn add_peer(
    caller: Caller,
    keys: Keys,
    State(pool): State<PgPool>,
    limit: Option<Extension<EntryLimit>>,
    Path(guid): Path<String>,
    Input(entry): Input<EntryInput>,
) -> Result<(), ApiError> {
    entry.check()?;
    let (mut transaction, book) = lock(&pool, &caller.user, &guid, Rule::Write).await?;
    if !insert(&mut transaction, book, &entry.id, limit.map(|Extension(limit)| limit)).await? {
        return Err(ApiError::Conflict("This ID is already in the address book"));
    }
    store(transaction, &keys, &caller.user, book, &entry).await
}

pub async fn update_peer(
    caller: Caller,
    keys: Keys,
    State(pool): State<PgPool>,
    Path(guid): Path<String>,
    Input(entry): Input<EntryInput>,
) -> Result<(), ApiError> {
    entry.check()?;
    let (transaction, book) = lock(&pool, &caller.user, &guid, Rule::Write).await?;
    store(transaction, &keys, &caller.user, book, &entry).await
}

/// Writes the sent fields of an existing entry and commits. Tags unknown to the book are dropped.
async fn store(mut transaction: Transaction<'static, Postgres>, keys: &Keys, user: &User, book: Uuid, entry: &EntryInput) -> Result<(), ApiError> {
    let updated = sqlx::query(
        "UPDATE address_book_peers SET alias = COALESCE($3, alias), username = COALESCE($4, username), \
         hostname = COALESCE($5, hostname), platform = COALESCE($6, platform), note = COALESCE($7, note), \
         tags = CASE WHEN $8::text[] IS NULL THEN tags \
         ELSE ARRAY(SELECT name FROM address_book_tags WHERE book_id = $1 AND name = ANY($8) ORDER BY name) END \
         WHERE book_id = $1 AND rustdesk_id = $2",
    )
    .bind(book)
    .bind(&entry.id)
    .bind(&entry.alias)
    .bind(&entry.username)
    .bind(&entry.hostname)
    .bind(&entry.platform)
    .bind(&entry.note)
    .bind(&entry.tags)
    .execute(&mut *transaction)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    saved_passwords::save(&mut transaction, keys, user, book, &entry.id, &entry.secret).await?;
    Ok(transaction.commit().await?)
}

pub async fn delete_peers(caller: Caller, State(pool): State<PgPool>, Path(guid): Path<String>, Input(ids): Input<Vec<String>>) -> Result<(), ApiError> {
    if !ids.iter().all(|id| storable(id)) {
        return Err(ApiError::BadRequest("The list has an ID that cannot exist"));
    }
    let (mut transaction, book) = lock(&pool, &caller.user, &guid, Rule::Write).await?;
    saved_passwords::record_removal(&mut transaction, &caller.user, book, &ids).await?;
    sqlx::query("DELETE FROM address_book_peers WHERE book_id = $1 AND rustdesk_id = ANY($2)")
        .bind(book)
        .bind(&ids)
        .execute(&mut *transaction)
        .await?;
    Ok(transaction.commit().await?)
}

pub async fn tags(caller: Caller, State(pool): State<PgPool>, Path(guid): Path<String>) -> Result<Json<Value>, ApiError> {
    let (mut transaction, book) = lock(&pool, &caller.user, &guid, Rule::Read).await?;
    let tags: Vec<(String, i64)> = sqlx::query_as("SELECT name, color FROM address_book_tags WHERE book_id = $1 ORDER BY name")
        .bind(book)
        .fetch_all(&mut *transaction)
        .await?;
    Ok(Json(tags.iter().map(|(name, color)| json!({ "name": name, "color": color })).collect()))
}

#[derive(Deserialize)]
pub struct Tag {
    name: String,
    color: i64,
}

fn check_tag_name(name: &str) -> Result<(), ApiError> {
    if name.is_empty() || !storable(name) {
        return Err(ApiError::BadRequest("The tag name cannot be stored"));
    }
    Ok(())
}

/// Adds a tag. An existing tag gets the new color.
pub async fn add_tag(caller: Caller, State(pool): State<PgPool>, Path(guid): Path<String>, Input(tag): Input<Tag>) -> Result<(), ApiError> {
    check_tag_name(&tag.name)?;
    let (mut transaction, book) = lock(&pool, &caller.user, &guid, Rule::Write).await?;
    sqlx::query("INSERT INTO address_book_tags (book_id, name, color) VALUES ($1, $2, $3) ON CONFLICT (book_id, name) DO UPDATE SET color = EXCLUDED.color")
        .bind(book)
        .bind(&tag.name)
        .bind(tag.color)
        .execute(&mut *transaction)
        .await?;
    Ok(transaction.commit().await?)
}

pub async fn update_tag(caller: Caller, State(pool): State<PgPool>, Path(guid): Path<String>, Input(tag): Input<Tag>) -> Result<(), ApiError> {
    check_tag_name(&tag.name)?;
    let (mut transaction, book) = lock(&pool, &caller.user, &guid, Rule::Write).await?;
    let updated = sqlx::query("UPDATE address_book_tags SET color = $3 WHERE book_id = $1 AND name = $2")
        .bind(book)
        .bind(&tag.name)
        .bind(tag.color)
        .execute(&mut *transaction)
        .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(transaction.commit().await?)
}

#[derive(Deserialize)]
pub struct Rename {
    old: String,
    new: String,
}

pub async fn rename_tag(caller: Caller, State(pool): State<PgPool>, Path(guid): Path<String>, Input(rename): Input<Rename>) -> Result<(), ApiError> {
    check_tag_name(&rename.old)?;
    check_tag_name(&rename.new)?;
    let (mut transaction, book) = lock(&pool, &caller.user, &guid, Rule::Write).await?;
    let taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM address_book_tags WHERE book_id = $1 AND name = $2)")
        .bind(book)
        .bind(&rename.new)
        .fetch_one(&mut *transaction)
        .await?;
    if taken {
        return Err(ApiError::Conflict("A tag with this name already exists"));
    }
    let renamed = sqlx::query("UPDATE address_book_tags SET name = $3 WHERE book_id = $1 AND name = $2")
        .bind(book)
        .bind(&rename.old)
        .bind(&rename.new)
        .execute(&mut *transaction)
        .await?;
    if renamed.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    sqlx::query("UPDATE address_book_peers SET tags = array_replace(tags, $2, $3) WHERE book_id = $1")
        .bind(book)
        .bind(&rename.old)
        .bind(&rename.new)
        .execute(&mut *transaction)
        .await?;
    Ok(transaction.commit().await?)
}

pub async fn delete_tags(caller: Caller, State(pool): State<PgPool>, Path(guid): Path<String>, Input(names): Input<Vec<String>>) -> Result<(), ApiError> {
    for name in &names {
        check_tag_name(name)?;
    }
    let (mut transaction, book) = lock(&pool, &caller.user, &guid, Rule::Write).await?;
    sqlx::query("DELETE FROM address_book_tags WHERE book_id = $1 AND name = ANY($2)")
        .bind(book)
        .bind(&names)
        .execute(&mut *transaction)
        .await?;
    for name in &names {
        sqlx::query("UPDATE address_book_peers SET tags = array_remove(tags, $2) WHERE book_id = $1")
            .bind(book)
            .bind(name)
            .execute(&mut *transaction)
            .await?;
    }
    Ok(transaction.commit().await?)
}
