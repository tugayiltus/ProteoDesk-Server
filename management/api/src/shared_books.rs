//! Management of shared address books: names, owners and shares. It never returns the entries of a book.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::{AssertSqlSafe, FromRow, PgConnection, PgPool};
use uuid::Uuid;

use crate::accounts;
use crate::audit::{self, Event};
use crate::groups::{self, member_rights};
use crate::http::{ApiError, Input, Page};
use crate::sessions::{Admin, Staff};

const NAME_TAKEN: ApiError = ApiError::Conflict("This address book name already exists");
/// Names that the stock client gives to its own books. It keeps books by name.
const CLIENT_BOOKS: [&str; 2] = ["my address book", "legacy address book"];

/// What a member may do with a book. The numbers are those of the client protocol.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[repr(i16)]
pub enum Rule {
    Read = 1,
    Write = 2,
    Full = 3,
}

/// The shared books that a console user may manage. `$1` is the limit of the user.
const MANAGED: &str = "b.name IS NOT NULL AND ($1 IS NULL OR b.id IN (\
     SELECT book_id FROM address_book_access WHERE user_id = $1 AND rule = 3))";

#[derive(FromRow)]
struct Book {
    id: Uuid,
    name: String,
    /// None when the viewer may not see the name.
    owner: Option<String>,
    entries: i64,
    shares: i64,
    saved_passwords: i64,
    /// Those that somebody without access knows.
    known_passwords: i64,
}

/// Reads books for the viewer `$1` with the rights `$2` of `member_rights`.
fn select_book() -> String {
    format!(
        "SELECT b.id, b.name, CASE WHEN {} THEN u.username END AS owner, \
         (SELECT count(*) FROM address_book_peers WHERE book_id = b.id) AS entries, \
         (SELECT count(*) FROM address_book_shares WHERE book_id = b.id) AS shares, \
         (SELECT count(*) FROM saved_passwords WHERE book_id = b.id) AS saved_passwords, \
         (SELECT count(DISTINCT (kind, owner)) FROM known_passwords WHERE book_id = b.id) AS known_passwords \
         FROM address_books b JOIN users u ON u.id = b.owner_id",
        accounts::in_view()
    )
}

impl Book {
    fn view(&self) -> Value {
        json!({
            "id": self.id, "name": self.name, "owner": self.owner, "entries": self.entries, "shares": self.shares,
            "saved_passwords": self.saved_passwords, "known_passwords": self.known_passwords,
        })
    }
}

fn valid_name(input: &str) -> Result<&str, ApiError> {
    let name = accounts::printable_name(input).ok_or(ApiError::BadRequest("The address book name must have 1 to 128 characters"))?;
    if CLIENT_BOOKS.contains(&name.to_lowercase().as_str()) {
        return Err(ApiError::BadRequest("The RustDesk client uses this name for its own address book"));
    }
    Ok(name)
}

/// Locks a shared book that this user may manage and returns its name.
pub async fn lock(connection: &mut PgConnection, staff: &Staff, id: Uuid) -> Result<String, ApiError> {
    sqlx::query("SELECT FROM address_books WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *connection)
        .await?;
    // A second statement sees the shares that changed while the first one waited.
    sqlx::query_scalar(AssertSqlSafe(format!("SELECT b.name FROM address_books b WHERE b.id = $2 AND {MANAGED}")))
        .bind(staff.limit())
        .bind(id)
        .fetch_optional(connection)
        .await?
        .ok_or(ApiError::NotFound)
}

async fn record(connection: &mut PgConnection, actor: Option<(Uuid, &str)>, action: &'static str, name: &str, changes: Value) -> sqlx::Result<()> {
    let event = Event {
        actor,
        action,
        scope: "address_books",
        target: name,
        changes,
    };
    audit::record(connection, event).await
}

pub async fn list(staff: Staff, State(pool): State<PgPool>, page: Page) -> Result<Json<Value>, ApiError> {
    let total: i64 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM address_books b WHERE {MANAGED}")))
        .bind(staff.limit())
        .fetch_one(&pool)
        .await?;
    let books: Vec<Book> = sqlx::query_as(AssertSqlSafe(format!(
        "{} WHERE {MANAGED} ORDER BY lower(b.name) LIMIT $3 OFFSET $4",
        select_book()
    )))
    .bind(staff.limit())
    .bind(member_rights())
    .bind(page.limit)
    .bind(page.offset)
    .fetch_all(&pool)
    .await?;
    Ok(Json(json!({ "total": total, "items": books.iter().map(Book::view).collect::<Vec<_>>() })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewBook {
    name: String,
}

pub async fn create(admin: Admin, State(pool): State<PgPool>, Input(input): Input<NewBook>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let name = valid_name(&input.name)?;
    let mut transaction = pool.begin().await?;
    let id: Uuid = sqlx::query_scalar("INSERT INTO address_books (id, owner_id, name) VALUES ($1, $2, $3) ON CONFLICT (lower(name)) DO NOTHING RETURNING id")
        .bind(Uuid::new_v4())
        .bind(admin.user().id)
        .bind(name)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(NAME_TAKEN)?;
    record(&mut transaction, admin.actor(), "address_book.create", name, json!({})).await?;
    let book = find(&mut transaction, None, id).await?;
    transaction.commit().await?;
    Ok((StatusCode::CREATED, Json(book.view())))
}

/// Reads a book as `viewer` may see it. NULL stands for a global administrator.
async fn find(connection: &mut PgConnection, viewer: Option<Uuid>, id: Uuid) -> sqlx::Result<Book> {
    sqlx::query_as(AssertSqlSafe(format!("{} WHERE b.id = $3", select_book())))
        .bind(viewer)
        .bind(member_rights())
        .bind(id)
        .fetch_one(connection)
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookChange {
    name: Option<String>,
    owner: Option<String>,
}

pub async fn update(staff: Staff, State(pool): State<PgPool>, Path(id): Path<Uuid>, Input(input): Input<BookChange>) -> Result<Json<Value>, ApiError> {
    let mut transaction = pool.begin().await?;
    lock(&mut transaction, &staff, id).await?;
    let mut book = find(&mut transaction, staff.limit(), id).await?;
    let mut changes = Map::new();
    if let Some(name) = &input.name {
        let name = valid_name(name)?;
        if name != book.name {
            let renamed = sqlx::query("UPDATE address_books SET name = $2 WHERE id = $1")
                .bind(id)
                .bind(name)
                .execute(&mut *transaction)
                .await;
            match renamed {
                Err(sqlx::Error::Database(error)) if error.is_unique_violation() => return Err(NAME_TAKEN),
                result => result?,
            };
            changes.insert("name".into(), json!({ "from": book.name, "to": name }));
            book.name = name.to_owned();
        }
    }
    if let Some(owner) = &input.owner {
        if staff.limit().is_some() {
            return Err(ApiError::Forbidden("Only a global administrator can change the owner"));
        }
        let (user, owner) = accounts::visible(&mut transaction, None, owner).await?.ok_or(ApiError::NotFound)?;
        if Some(&owner) != book.owner.as_ref() {
            sqlx::query("UPDATE address_books SET owner_id = $2 WHERE id = $1")
                .bind(id)
                .bind(user)
                .execute(&mut *transaction)
                .await?;
            changes.insert("owner".into(), json!({ "from": book.owner, "to": owner }));
            book.owner = Some(owner);
        }
    }
    if !changes.is_empty() {
        record(&mut transaction, staff.actor(), "address_book.update", &book.name, changes.into()).await?;
    }
    transaction.commit().await?;
    Ok(Json(book.view()))
}

pub async fn remove(admin: Admin, State(pool): State<PgPool>, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let name: String = sqlx::query_scalar("DELETE FROM address_books WHERE id = $1 AND name IS NOT NULL RETURNING name")
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ApiError::NotFound)?;
    record(&mut transaction, admin.actor(), "address_book.delete", &name, json!({})).await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// Shares

#[derive(FromRow, Serialize)]
struct Share {
    id: Uuid,
    /// `user`, `user_group` or `everyone`.
    kind: String,
    name: String,
    rule: Rule,
}

const SHARE: &str = "SELECT s.id, s.rule, \
     CASE WHEN s.everyone THEN 'everyone' WHEN s.user_id IS NOT NULL THEN 'user' ELSE 'user_group' END AS kind, \
     COALESCE(u.username, g.name, 'Everyone') AS name";

const SHARES: &str = "address_book_shares s LEFT JOIN users u ON u.id = s.user_id LEFT JOIN user_groups g ON g.id = s.user_group_id";

/// Shares whose account or group the viewer `$1` may know, with the rights `$2` of `member_rights`.
fn share_in_view() -> String {
    format!(
        "(CASE WHEN s.everyone THEN TRUE WHEN s.user_id IS NOT NULL THEN {} ELSE {} END)",
        accounts::in_view(),
        groups::IN_SCOPE
    )
}

/// The shares that the viewer may see, and how many others there are.
pub async fn shares(staff: Staff, State(pool): State<PgPool>, Path(id): Path<Uuid>, page: Page) -> Result<Json<Value>, ApiError> {
    let mut transaction = pool.begin().await?;
    lock(&mut transaction, &staff, id).await?;
    let in_view = share_in_view();
    let (total, others): (i64, i64) = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT count(*) FILTER (WHERE {in_view}), count(*) FILTER (WHERE NOT {in_view}) FROM {SHARES} WHERE s.book_id = $3"
    )))
    .bind(staff.limit())
    .bind(member_rights())
    .bind(id)
    .fetch_one(&mut *transaction)
    .await?;
    let shares: Vec<Share> = sqlx::query_as(AssertSqlSafe(format!(
        "{SHARE} FROM {SHARES} WHERE s.book_id = $3 AND {in_view} ORDER BY kind, lower(COALESCE(u.username, g.name)) LIMIT $4 OFFSET $5"
    )))
    .bind(staff.limit())
    .bind(member_rights())
    .bind(id)
    .bind(page.limit)
    .bind(page.offset)
    .fetch_all(&mut *transaction)
    .await?;
    Ok(Json(json!({ "total": total, "others": others, "items": shares })))
}

/// Exactly one of `username`, `user_group_id` and `everyone: true` names the target.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewShare {
    username: Option<String>,
    user_group_id: Option<Uuid>,
    everyone: Option<bool>,
    rule: Rule,
}

const NOT_FOR_EVERYONE: ApiError = ApiError::Forbidden("Only a global administrator can share a book with everyone");

/// Shares a book, or changes the rule of an existing share.
pub async fn share(staff: Staff, State(pool): State<PgPool>, Path(id): Path<Uuid>, Input(input): Input<NewShare>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let book = lock(&mut transaction, &staff, id).await?;
    let (user, group, name) = match (&input.username, input.user_group_id, input.everyone) {
        (Some(username), None, None) => {
            let (user, name) = accounts::visible(&mut transaction, staff.limit(), username).await?.ok_or(ApiError::NotFound)?;
            (Some(user), None, name)
        }
        (None, Some(group), None) => {
            if !staff.has(&mut transaction, group, &member_rights()).await? {
                return Err(ApiError::NotFound);
            }
            let name: Option<String> = sqlx::query_scalar("SELECT name FROM user_groups WHERE id = $1 FOR KEY SHARE")
                .bind(group)
                .fetch_optional(&mut *transaction)
                .await?;
            (None, Some(group), name.ok_or(ApiError::NotFound)?)
        }
        (None, None, Some(true)) => {
            if staff.limit().is_some() {
                return Err(NOT_FOR_EVERYONE);
            }
            (None, None, "Everyone".to_owned())
        }
        _ => return Err(ApiError::BadRequest("Name one account, one user group or everyone")),
    };
    let before: Option<Rule> = sqlx::query_scalar(
        "SELECT rule FROM address_book_shares WHERE book_id = $1 AND user_id IS NOT DISTINCT FROM $2 AND user_group_id IS NOT DISTINCT FROM $3",
    )
    .bind(id)
    .bind(user)
    .bind(group)
    .fetch_optional(&mut *transaction)
    .await?;
    if before != Some(input.rule) {
        sqlx::query(
            "INSERT INTO address_book_shares (id, book_id, user_id, user_group_id, everyone, rule) VALUES ($1, $2, $3, $4, $5, $6) \
             ON CONFLICT (book_id, user_id, user_group_id) DO UPDATE SET rule = EXCLUDED.rule",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(user)
        .bind(group)
        .bind(input.everyone == Some(true))
        .bind(input.rule)
        .execute(&mut *transaction)
        .await?;
        let changes = json!({ "with": name, "rule": { "from": before, "to": input.rule } });
        record(&mut transaction, staff.actor(), "address_book.share", &book, changes).await?;
    }
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareChange {
    rule: Rule,
}

pub async fn change_share(
    staff: Staff,
    State(pool): State<PgPool>,
    Path((id, share)): Path<(Uuid, Uuid)>,
    Input(input): Input<ShareChange>,
) -> Result<StatusCode, ApiError> {
    alter(&staff, &pool, id, share, Some(input.rule)).await
}

pub async fn unshare(staff: Staff, State(pool): State<PgPool>, Path((id, share)): Path<(Uuid, Uuid)>) -> Result<StatusCode, ApiError> {
    alter(&staff, &pool, id, share, None).await
}

/// Changes an existing share, or ends it when there is no rule. The user need not see the account or group.
async fn alter(staff: &Staff, pool: &PgPool, id: Uuid, share: Uuid, rule: Option<Rule>) -> Result<StatusCode, ApiError> {
    let mut transaction = pool.begin().await?;
    let book = lock(&mut transaction, staff, id).await?;
    let before: Option<Share> = sqlx::query_as(AssertSqlSafe(format!("{SHARE} FROM {SHARES} WHERE s.book_id = $1 AND s.id = $2")))
        .bind(id)
        .bind(share)
        .fetch_optional(&mut *transaction)
        .await?;
    let before = before.ok_or(ApiError::NotFound)?;
    if before.kind == "everyone" && staff.limit().is_some() {
        return Err(NOT_FOR_EVERYONE);
    }
    if rule != Some(before.rule) {
        let (query, action) = match rule {
            Some(_) => ("UPDATE address_book_shares SET rule = $2 WHERE id = $1", "address_book.share"),
            None => ("DELETE FROM address_book_shares WHERE id = $1 AND $2::smallint IS NULL", "address_book.unshare"),
        };
        sqlx::query(query).bind(share).bind(rule).execute(&mut *transaction).await?;
        let changes = json!({ "with": before.name, "rule": { "from": before.rule, "to": rule } });
        record(&mut transaction, staff.actor(), action, &book, changes).await?;
    }
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
