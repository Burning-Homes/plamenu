//! Curated post references. Neither bookmarks nor account starter kits are
//! exposed here. Every route goes through the same read and mutation checks.
mod federation;
pub(crate) mod remote;
pub(crate) use federation::{document, index_ap};
pub(crate) use remote::{discover, incoming, ingest, record_source, refresh};

use crate::{AppState, entities, error::ApiError, instance_policy};
use plamenu_db::{
    account::{self, Account},
    account_domain_block, block, id,
    status::{self, Status},
};
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::collections::HashMap;
use time::OffsetDateTime;

const MAX_POSTS: i64 = 200;
const MAX_LISTS: i64 = 100;
const MAX_PINS: i64 = 6;
pub const PAGE: usize = 20;

#[allow(clippy::struct_excessive_bools, reason = "independent database flags")]
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Collection {
    pub id: i64,
    pub owner_id: i64,
    pub uri: String,
    pub title: String,
    pub description: String,
    pub local: bool,
    pub published: bool,
    pub pinned: bool,
    pub sensitive: bool,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub refreshed_at: Option<OffsetDateTime>,
}

impl Collection {
    pub fn path(&self) -> String {
        format!("/post-collections/{}", self.id)
    }
    pub fn summary(&self) -> Value {
        json!({"id":self.id.to_string(),"account_id":self.owner_id.to_string(),"uri":self.uri,
            "title":self.title,"description":self.description,"local":self.local,
            "visibility":if self.published {"public"}else{"private"},"pinned":self.pinned,"sensitive":self.sensitive})
    }
}

pub async fn owner(
    state: &AppState,
    owner_id: i64,
    viewer: Option<i64>,
) -> Result<Account, ApiError> {
    let a = account::find_by_id(&state.pool, owner_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if a.suspended()
        || a.is_group()
        || !instance_policy::public_account_visible(&state.pool, &state.config.domain, &a).await?
    {
        return Err(ApiError::NotFound);
    }
    if viewer != Some(owner_id) {
        if a.locked {
            return Err(ApiError::NotFound);
        }
        if let Some(v) = viewer
            && (block::exists(&state.pool, v, owner_id).await?
                || block::exists(&state.pool, owner_id, v).await?
                || account_domain_block::blocks_account_domain(&state.pool, v, owner_id).await?
                || account_domain_block::blocks_account_domain(&state.pool, owner_id, v).await?)
        {
            return Err(ApiError::NotFound);
        }
    }
    Ok(a)
}

pub async fn find(
    state: &AppState,
    id: i64,
    viewer: Option<i64>,
) -> Result<(Collection, Account), ApiError> {
    let c = sqlx::query_as::<_, Collection>(
        "SELECT * FROM post_collections WHERE id=$1 AND (published OR owner_id=$2)",
    )
    .bind(id)
    .bind(viewer)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::NotFound)?;
    let a = owner(state, c.owner_id, viewer).await?;
    Ok((c, a))
}

pub async fn list(
    state: &AppState,
    account: &Account,
    viewer: Option<i64>,
) -> Result<Vec<Collection>, ApiError> {
    Ok(sqlx::query_as(
        "SELECT * FROM post_collections WHERE owner_id=$1 AND (published OR owner_id=$2)
        AND (local OR $2 IS NOT NULL OR refreshed_at > now() - interval '15 minutes')
        ORDER BY pinned DESC,id DESC LIMIT $3",
    )
    .bind(account.id)
    .bind(viewer)
    .bind(MAX_LISTS)
    .fetch_all(&state.pool)
    .await?)
}

// Public originals only. Check both the curator and reader on every render,
// including AP page requests. A deleted stub or a visibility change must
// immediately disappear even when the collection metadata is still cached.
async fn visible_ids(
    conn: &mut PgConnection,
    collection: &Collection,
    viewer: Option<i64>,
) -> Result<Vec<i64>, ApiError> {
    let ids=sqlx::query_scalar::<_,i64>(r"
        SELECT s.id FROM post_collection_items i
        JOIN statuses s ON s.id=i.status_id -- STUBFILTER
        JOIN accounts a ON a.id=s.account_id
        LEFT JOIN post_collection_sources src ON src.account_id=a.id
        WHERE i.collection_id=$1 AND s.visibility='public' AND s.deleted_at IS NULL
          AND s.reblog_of_id IS NULL AND a.suspended_at IS NULL AND (a.portable OR instance_domain_allowed(a.domain))
          AND NOT EXISTS (SELECT 1 FROM users u WHERE u.account_id=a.id AND (NOT u.approved OR u.confirmed_at IS NULL))
          AND (a.id=$2 OR src.collect_policy IS NULL OR src.collect_policy='public'
            OR (src.collect_policy='followers' AND EXISTS(
              SELECT 1 FROM follows WHERE account_id=$2 AND target_account_id=a.id AND NOT pending)))
          AND NOT EXISTS (SELECT 1 FROM post_collection_withdrawals w WHERE w.collection_id=$1 AND w.status_id=s.id)
          AND NOT EXISTS (SELECT 1 FROM blocks b WHERE
            (b.account_id IN ($2,$3) AND b.target_account_id=a.id)
            OR (b.target_account_id IN ($2,$3) AND b.account_id=a.id))
          AND NOT EXISTS (SELECT 1 FROM account_domain_blocks b
            JOIN accounts v ON v.id IN ($2,$3)
            WHERE (b.account_id=v.id AND b.domain=a.domain) OR (b.account_id=a.id AND b.domain=v.domain))
          AND NOT EXISTS (SELECT 1 FROM mutes m WHERE m.account_id=$3 AND m.target_account_id=a.id
            AND (m.expires_at IS NULL OR m.expires_at>now()))
        ORDER BY i.position LIMIT $4")
        .bind(collection.id).bind(collection.owner_id).bind(viewer).bind(MAX_POSTS).fetch_all(conn).await?;
    Ok(ids)
}

pub async fn posts(
    state: &AppState,
    c: &Collection,
    viewer: Option<i64>,
) -> Result<Vec<Status>, ApiError> {
    let ids = visible_ids(&mut *state.pool.acquire().await?, c, viewer).await?;
    let mut rows = status::find_by_ids(&state.pool, &ids).await?;
    rows.retain(|s| s.visibility == "public");
    let order: HashMap<_, _> = ids.into_iter().enumerate().map(|(i, id)| (id, i)).collect();
    rows.sort_by_key(|s| order[&s.id]);
    Ok(rows)
}

pub async fn post_uris(state: &AppState, rows: &[Status]) -> Result<Vec<String>, ApiError> {
    let authors: Vec<_> = rows.iter().map(|s| s.account_id).collect();
    let map: HashMap<_, _> = account::find_by_ids(&state.pool, &authors)
        .await?
        .into_iter()
        .map(|a| (a.id, a))
        .collect();
    Ok(rows
        .iter()
        .filter_map(|s| {
            map.get(&s.account_id)
                .map(|a| entities::status_uri_for_account(&state.config.domain, s, a))
        })
        .collect())
}

#[derive(Default, serde::Deserialize)]
pub struct Edit {
    pub title: Option<String>,
    pub description: Option<String>,
    pub visibility: Option<String>,
    pub pinned: Option<Value>,
    pub sensitive: Option<Value>,
    pub status_id: Option<String>,
}

pub enum Change {
    Edit(Edit),
    Add(i64),
    Remove(i64),
    Move(i64, bool),
    Delete,
}

fn flag(input: &Value) -> Result<bool, ApiError> {
    match input {
        Value::Bool(value) => Ok(*value),
        Value::String(s) => Ok(crate::routes::params::truthy(Some(s))),
        _ => Err(invalid()),
    }
}

fn invalid() -> ApiError {
    ApiError::Unprocessable("Invalid post collection or unavailable post".into())
}

async fn insert_post(
    state: &AppState,
    conn: &mut PgConnection,
    c: &Collection,
    sid: i64,
) -> Result<(String, Account), ApiError> {
    let s = status::find_by_id(&mut *conn, sid)
        .await?
        .ok_or(ApiError::NotFound)?;
    let author = account::find_by_id(&mut *conn, s.account_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if s.visibility != "public" || s.reblog_of_id.is_some() || author.suspended() {
        return Err(invalid());
    }
    let uri = entities::status_uri_for_account(&state.config.domain, &s, &author);
    let inserted=sqlx::query("INSERT INTO post_collection_items(collection_id,status_id,uri,position)
        SELECT $1,$2,$3,COALESCE(max(position),0)+1 FROM post_collection_items WHERE collection_id=$1
        HAVING count(*)<$4 ON CONFLICT (collection_id,uri) DO NOTHING")
        .bind(c.id).bind(sid).bind(&uri).bind(MAX_POSTS).execute(&mut *conn).await?;
    if inserted.rows_affected() != 1
        || !visible_ids(conn, c, Some(c.owner_id)).await?.contains(&sid)
    {
        return Err(invalid());
    }
    Ok((uri, author))
}

async fn edit(
    conn: &mut PgConnection,
    c: &mut Collection,
    fields: Edit,
    owner: &Account,
) -> Result<(), ApiError> {
    if let Some(title) = fields.title {
        c.title = title.trim().to_string();
    }
    if let Some(description) = fields.description {
        c.description = description.trim().to_string();
    }
    if c.title.is_empty() || c.title.chars().count() > 100 || c.description.chars().count() > 1000 {
        return Err(invalid());
    }
    if let Some(value) = fields.visibility {
        c.published = match value.as_str() {
            "public" if !owner.locked => true,
            "private" => false,
            _ => return Err(invalid()),
        };
    }
    if let Some(value) = fields.sensitive {
        c.sensitive = flag(&value)?;
    }
    if let Some(value) = fields.pinned {
        c.pinned = flag(&value)?;
    }
    c.pinned &= c.published;
    let (count,pins):(i64,i64)=sqlx::query_as("SELECT count(*),count(*) FILTER(WHERE pinned) FROM post_collections WHERE owner_id=$1 AND id<>$2")
        .bind(owner.id).bind(c.id).fetch_one(conn).await?;
    if count >= MAX_LISTS || (c.pinned && pins >= MAX_PINS) {
        return Err(invalid());
    }
    Ok(())
}

async fn move_post(
    conn: &mut PgConnection,
    collection: &Collection,
    sid: i64,
    up: bool,
) -> Result<(), ApiError> {
    // Use the same neighbors as the curator's controls. A mute or author
    // policy can hide an intervening post without deleting its membership.
    let ids = visible_ids(conn, collection, Some(collection.owner_id)).await?;
    let pair = ids
        .windows(2)
        .find(|pair| if up { pair[1] == sid } else { pair[0] == sid })
        .ok_or_else(invalid)?;
    let moved = sqlx::query(
        "UPDATE post_collection_items AS item SET position = other.position
         FROM post_collection_items AS other
         WHERE item.collection_id=$1 AND other.collection_id=$1
           AND item.status_id IN ($2,$3) AND other.status_id IN ($2,$3)
           AND item.status_id <> other.status_id",
    )
    .bind(collection.id)
    .bind(pair[0])
    .bind(pair[1])
    .execute(conn)
    .await?;
    if moved.rows_affected() != 2 {
        return Err(invalid());
    }
    Ok(())
}

pub async fn change(
    state: &AppState,
    actor: &Account,
    key: Option<i64>,
    op: Change,
) -> Result<Collection, ApiError> {
    if key.is_none() && !matches!(op, Change::Edit(_)) {
        return Err(invalid());
    }
    if !actor.is_local() || actor.suspended() || actor.is_group() {
        return Err(ApiError::NotFound);
    }
    let mut tx = state.pool.begin().await?;
    // Serialize the per-owner quotas and order changes with the outbox writes.
    sqlx::query("SELECT id FROM accounts WHERE id=$1 FOR UPDATE")
        .bind(actor.id)
        .execute(&mut *tx)
        .await?;
    let mut c = if let Some(key) = key {
        sqlx::query_as::<_, Collection>(
            "SELECT * FROM post_collections WHERE id=$1 AND owner_id=$2 AND local FOR UPDATE",
        )
        .bind(key)
        .bind(actor.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::NotFound)?
    } else {
        let id = id::next();
        let uri = format!("https://{}/post-collections/{id}", state.config.domain);
        sqlx::query_as("INSERT INTO post_collections(id,owner_id,uri,title,local) VALUES ($1,$2,$3,'',true) RETURNING *")
          .bind(id).bind(actor.id).bind(uri).fetch_one(&mut *tx).await?
    };
    let old = c.clone();
    let mut membership = None;
    let deleting = matches!(op, Change::Delete);
    match op {
        Change::Edit(fields) => {
            let initial = fields
                .status_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::parse::<i64>)
                .transpose()
                .map_err(|_| invalid())?;
            edit(&mut tx, &mut c, fields, actor).await?;
            if let Some(sid) = initial {
                membership = Some(("Add", insert_post(state, &mut tx, &c, sid).await?));
            }
        }
        Change::Add(sid) => membership = Some(("Add", insert_post(state, &mut tx, &c, sid).await?)),
        Change::Remove(sid) => {
            let uri:String=sqlx::query_scalar("DELETE FROM post_collection_items WHERE collection_id=$1 AND status_id=$2 RETURNING uri")
                .bind(c.id).bind(sid).fetch_optional(&mut *tx).await?.ok_or(ApiError::NotFound)?;
            let s = status::find_by_id(&mut *tx, sid)
                .await?
                .ok_or(ApiError::NotFound)?;
            let author = account::find_by_id(&mut *tx, s.account_id)
                .await?
                .ok_or(ApiError::NotFound)?;
            membership = Some(("Remove", (uri, author)));
        }
        Change::Move(sid, up) => move_post(&mut tx, &c, sid, up).await?,
        Change::Delete => {
            c.published = false;
            c.pinned = false;
        }
    }
    if actor.locked {
        c.published = false;
        c.pinned = false;
    }
    if deleting {
        sqlx::query("DELETE FROM post_collections WHERE id=$1")
            .bind(c.id)
            .execute(&mut *tx)
            .await?;
    } else {
        c.updated_at=sqlx::query_scalar("UPDATE post_collections SET title=$2,description=$3,published=$4,pinned=$5,sensitive=$6,updated_at=now() WHERE id=$1 RETURNING updated_at")
          .bind(c.id).bind(&c.title).bind(&c.description).bind(c.published).bind(c.pinned).bind(c.sensitive).fetch_one(&mut *tx).await?;
    }
    federation::send_changes(state, &mut tx, actor, &old, &c, membership).await?;
    tx.commit().await?;
    Ok(c)
}

/// A post's author can revoke membership without being the curator.
pub async fn withdraw(
    state: &AppState,
    actor: &Account,
    key: i64,
    sid: i64,
) -> Result<(), ApiError> {
    let (mut c, curator) = find(state, key, Some(actor.id)).await?;
    if c.owner_id == actor.id {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    // Lock in the same order as curator edits. Recheck publication before
    // sending an update so a concurrent privacy change wins.
    c = sqlx::query_as::<_, Collection>(
        "SELECT * FROM post_collections WHERE id=$1 AND published FOR UPDATE",
    )
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let uri: String=sqlx::query_scalar("SELECT i.uri FROM post_collection_items i
        JOIN statuses s ON s.id=i.status_id -- STUBKEEP: withdrawal can remove a reference to a deleted post
        WHERE i.collection_id=$1 AND i.status_id=$2 AND s.account_id=$3 FOR UPDATE OF i")
        .bind(key).bind(sid).bind(actor.id).fetch_optional(&mut *tx).await?.ok_or(ApiError::NotFound)?;
    sqlx::query("INSERT INTO post_collection_withdrawals VALUES($1,$2) ON CONFLICT DO NOTHING")
        .bind(key)
        .bind(sid)
        .execute(&mut *tx)
        .await?;
    if c.local {
        sqlx::query("DELETE FROM post_collection_items WHERE collection_id=$1 AND status_id=$2")
            .bind(key)
            .bind(sid)
            .execute(&mut *tx)
            .await?;
        c.updated_at = sqlx::query_scalar(
            "UPDATE post_collections SET updated_at=now() WHERE id=$1 RETURNING updated_at",
        )
        .bind(key)
        .fetch_one(&mut *tx)
        .await?;
        federation::send_changes(
            state,
            &mut tx,
            &curator,
            &c,
            &c,
            Some(("Remove", (uri, actor.clone()))),
        )
        .await?;
    } else {
        let s = status::find_by_id(&mut *tx, sid)
            .await?
            .ok_or(ApiError::NotFound)?;
        let event = federation::activity(
            &entities::account_uri(&state.config.domain, actor),
            "Remove",
            json!(entities::status_uri_for_account(
                &state.config.domain,
                &s,
                actor
            )),
            Some(&c.uri),
        );
        plamenu_db::job::enqueue(&mut *tx, actor.id, curator.preferred_inbox(), &event).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn policy(conn: &mut PgConnection, account: i64) -> Result<String, ApiError> {
    Ok(sqlx::query_scalar("SELECT COALESCE((SELECT collect_policy FROM post_collection_sources WHERE account_id=$1),'public')")
        .bind(account).fetch_one(conn).await?)
}

pub async fn set_policy(state: &AppState, actor: &Account, rule: &str) -> Result<(), ApiError> {
    if !matches!(rule, "public" | "followers" | "self") || !actor.is_local() {
        return Err(invalid());
    }
    let mut tx = state.pool.begin().await?;
    sqlx::query(
        "INSERT INTO post_collection_sources(account_id,collect_policy) VALUES ($1,$2)
         ON CONFLICT (account_id) DO UPDATE SET collect_policy=excluded.collect_policy",
    )
    .bind(actor.id)
    .bind(rule)
    .execute(&mut *tx)
    .await?;
    crate::profile::fan_out_actor_update_conn(state, &mut tx, actor).await?;
    tx.commit().await?;
    Ok(())
}
