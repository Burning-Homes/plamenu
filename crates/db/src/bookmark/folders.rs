//! Private, optional groupings of existing bookmark rows.

use sqlx::{PgConnection, PgPool};
use std::collections::HashMap;

use super::BookmarkEntry;
use crate::{DbError, id};

pub const NAME_LIMIT: usize = 80;

pub struct Folder {
    pub id: i64,
    pub name: String,
    pub selected: bool,
}

/// With a status, also fetch its checked boxes in the same query.
pub async fn list(pool: &PgPool, owner: i64, status: Option<i64>) -> Result<Vec<Folder>, DbError> {
    Ok(sqlx::query_as!(
        Folder,
        r#"SELECT f.id, f.name, (m.status_id IS NOT NULL) AS "selected!"
           FROM bookmark_folders f LEFT JOIN bookmark_folder_memberships m
             ON m.account_id = f.account_id AND m.folder_id = f.id AND m.status_id = $2
           WHERE f.account_id = $1 ORDER BY lower(f.name), f.id"#,
        owner,
        status
    )
    .fetch_all(pool)
    .await?)
}

/// Folder ids for the bookmarked posts in one rendered page, keyed by status id.
pub async fn memberships(
    pool: &PgPool,
    owner: i64,
    statuses: &[i64],
) -> Result<HashMap<String, String>, DbError> {
    if statuses.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query!(
        r#"SELECT status_id, string_agg(folder_id::text, ' ' ORDER BY folder_id) AS "folders!"
           FROM bookmark_folder_memberships
           WHERE account_id = $1 AND status_id = ANY($2) GROUP BY status_id"#,
        owner,
        statuses
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.status_id.to_string(), row.folders))
        .collect())
}

pub async fn entries(
    pool: &PgPool,
    owner: i64,
    folder: i64,
    max_id: Option<i64>,
    limit: i64,
) -> Result<Vec<BookmarkEntry>, DbError> {
    Ok(sqlx::query_as!(
        BookmarkEntry,
        "SELECT b.id AS row_id, b.status_id FROM bookmark_folder_memberships m
         JOIN bookmarks b USING (account_id, status_id)
         WHERE m.account_id = $1 AND m.folder_id = $2 AND ($3::bigint IS NULL OR b.id < $3)
         ORDER BY b.id DESC LIMIT $4",
        owner,
        folder,
        max_id,
        limit
    )
    .fetch_all(pool)
    .await?)
}

async fn insert(conn: &mut PgConnection, owner: i64, name: &str) -> Result<i64, DbError> {
    Ok(sqlx::query_scalar!(
        "INSERT INTO bookmark_folders (account_id, id, name) VALUES ($1, $2, $3) RETURNING id",
        owner,
        id::next(),
        name
    )
    .fetch_one(conn)
    .await?)
}

pub async fn create(pool: &PgPool, owner: i64, name: &str) -> Result<i64, DbError> {
    insert(&mut *pool.acquire().await?, owner, name).await
}

pub async fn rename(pool: &PgPool, owner: i64, folder: i64, name: &str) -> Result<bool, DbError> {
    Ok(sqlx::query!(
        "UPDATE bookmark_folders SET name = $3 WHERE account_id = $1 AND id = $2",
        owner,
        folder,
        name
    )
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

pub async fn delete(pool: &PgPool, owner: i64, folder: i64) -> Result<bool, DbError> {
    Ok(sqlx::query!(
        "DELETE FROM bookmark_folders WHERE account_id = $1 AND id = $2",
        owner,
        folder
    )
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

/// Save once and replace its memberships, preserving the bookmark's original
/// pagination key. Stale or foreign folder ids reject the whole submission.
pub async fn save(
    pool: &PgPool,
    owner: i64,
    status: i64,
    mut selected: Vec<i64>,
    new_name: Option<&str>,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    // Concurrent edits (including a plain unbookmark) serialize on this row.
    super::upsert(&mut tx, owner, status).await?;
    selected.sort_unstable();
    selected.dedup();
    let available = sqlx::query_scalar!(
        "SELECT id FROM bookmark_folders WHERE account_id = $1 AND id = ANY($2)
         ORDER BY id FOR KEY SHARE",
        owner,
        &selected
    )
    .fetch_all(&mut *tx)
    .await?;
    if available != selected {
        return Ok(false);
    }
    if let Some(name) = new_name {
        selected.push(insert(&mut tx, owner, name).await?);
    }
    sqlx::query!(
        "DELETE FROM bookmark_folder_memberships WHERE account_id = $1 AND status_id = $2
         AND NOT (folder_id = ANY($3))",
        owner,
        status,
        &selected
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "INSERT INTO bookmark_folder_memberships (account_id, status_id, folder_id)
         SELECT $1, $2, unnest($3::bigint[]) ON CONFLICT DO NOTHING",
        owner,
        status,
        &selected
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// A single menu action only changes the chosen folder. In particular, an
/// old menu cannot clear a different folder or resurrect a removed bookmark.
pub enum Change<'a> {
    Membership { folder: i64, selected: bool },
    Create(&'a str),
}

pub async fn change(
    pool: &PgPool,
    owner: i64,
    status: i64,
    edit: Change<'_>,
) -> Result<Option<i64>, DbError> {
    let mut tx = pool.begin().await?;
    if sqlx::query_scalar!(
        "SELECT id FROM bookmarks WHERE account_id = $1 AND status_id = $2 FOR UPDATE",
        owner,
        status
    )
    .fetch_optional(&mut *tx)
    .await?
    .is_none()
    {
        return Ok(None);
    }
    let (folder, selected) = match edit {
        Change::Create(name) => (insert(&mut tx, owner, name).await?, true),
        Change::Membership { folder, selected } => {
            if sqlx::query_scalar!(
                "SELECT id FROM bookmark_folders WHERE account_id = $1 AND id = $2 FOR KEY SHARE",
                owner,
                folder
            )
            .fetch_optional(&mut *tx)
            .await?
            .is_none()
            {
                return Ok(None);
            }
            (folder, selected)
        }
    };
    if selected {
        sqlx::query!(
            "INSERT INTO bookmark_folder_memberships (account_id, status_id, folder_id)
                      VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
            owner,
            status,
            folder
        )
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query!("DELETE FROM bookmark_folder_memberships WHERE account_id = $1 AND status_id = $2 AND folder_id = $3",
                     owner, status, folder).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Some(folder))
}
