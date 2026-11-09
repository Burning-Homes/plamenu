//! Channel authority, independent of a Video's immutable author identity.
//! Every authority mutation locks the channel exclusively; content mutations
//! retain a shared lock through commit, fencing revocation and owner transfer.
use std::collections::HashMap;

use crate::{DbError, video::Channel};
use sqlx::{FromRow, PgConnection, PgExecutor, PgPool};

#[derive(Debug, Clone, FromRow)]
pub struct Grant {
    pub channel_id: i64,
    pub account_id: i64,
    pub role: String,
    pub accepted: bool,
}

// Both the per-channel gate and the batched post menu must resolve current,
// accepted authority among active identities, including after a transfer.
macro_rules! active_channel_roles {
    () => {
        "
    SELECT c.account_id AS channel_id, CASE WHEN c.owner_account_id=$1 THEN 'owner' ELSE g.role END AS role
    FROM video_channels c
    JOIN accounts ca ON ca.id=c.account_id
    JOIN accounts o ON o.id=c.owner_account_id
    JOIN accounts a ON a.id=$1
    LEFT JOIN video_channel_grants g ON g.channel_id=c.account_id AND g.account_id=$1 AND g.accepted
    WHERE ca.suspended_at IS NULL AND o.suspended_at IS NULL AND a.suspended_at IS NULL
      AND ca.deleted_at IS NULL AND o.deleted_at IS NULL AND a.deleted_at IS NULL
      AND (c.owner_account_id=$1 OR g.account_id IS NOT NULL)"
    };
}

pub async fn role<'e, E: PgExecutor<'e>>(
    conn: E,
    channel: i64,
    actor: i64,
) -> Result<Option<String>, DbError> {
    let query = concat!(
        "SELECT role FROM (",
        active_channel_roles!(),
        ") r WHERE channel_id=$2"
    );
    Ok(sqlx::query_scalar(query)
        .bind(actor)
        .bind(channel)
        .fetch_optional(conn)
        .await?)
}

pub async fn lock_access(
    conn: &mut PgConnection,
    channel: i64,
    actor: i64,
) -> Result<Option<String>, DbError> {
    // Take the channel lock BEFORE reading grants. In READ COMMITTED a revoked
    // grant cannot survive a wait behind the revoker's exclusive lock.
    let found: Option<i64> =
        sqlx::query_scalar("SELECT account_id FROM video_channels WHERE account_id=$1 FOR SHARE")
            .bind(channel)
            .fetch_optional(&mut *conn)
            .await?;
    if found.is_none() {
        return Ok(None);
    }
    // Account moderation uses row locks, so hold active identities too.
    sqlx::query("SELECT a.id FROM accounts a JOIN video_channels c ON c.account_id=$1 WHERE a.id IN (c.account_id,c.owner_account_id,$2) ORDER BY a.id FOR SHARE OF a")
        .bind(channel).bind(actor).fetch_all(&mut *conn).await?;
    role(conn, channel, actor).await
}

pub async fn available(pool: &PgPool, actor: i64) -> Result<Vec<Channel>, DbError> {
    Ok(sqlx::query_as::<_, Channel>(
        "SELECT c.account_id,c.owner_account_id FROM video_channels c
         JOIN accounts ca ON ca.id=c.account_id JOIN accounts o ON o.id=c.owner_account_id
         WHERE ca.suspended_at IS NULL AND o.suspended_at IS NULL AND
           (c.owner_account_id=$1 OR EXISTS(SELECT 1 FROM video_channel_grants g
              WHERE g.channel_id=c.account_id AND g.account_id=$1 AND g.accepted))
         ORDER BY c.account_id",
    )
    .bind(actor)
    .fetch_all(pool)
    .await?)
}

pub async fn roles(pool: &PgPool, actor: i64) -> Result<HashMap<i64, String>, DbError> {
    let rows: Vec<(i64, String)> = sqlx::query_as(active_channel_roles!())
        .bind(actor)
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().collect())
}

pub async fn grants(pool: &PgPool, channel: i64) -> Result<Vec<Grant>, DbError> {
    Ok(sqlx::query_as("SELECT channel_id,account_id,role,accepted FROM video_channel_grants WHERE channel_id=$1 ORDER BY account_id")
        .bind(channel).fetch_all(pool).await?)
}
pub async fn invitations(pool: &PgPool, actor: i64) -> Result<Vec<i64>, DbError> {
    Ok(sqlx::query_scalar("SELECT c.account_id FROM video_channels c JOIN accounts ca ON ca.id=c.account_id JOIN accounts o ON o.id=c.owner_account_id WHERE ca.suspended_at IS NULL AND o.suspended_at IS NULL AND (c.transfer_to=$1 OR EXISTS(SELECT 1 FROM video_channel_grants g WHERE g.channel_id=c.account_id AND g.account_id=$1 AND NOT g.accepted)) ORDER BY c.account_id")
        .bind(actor).fetch_all(pool).await?)
}

fn may_manage_publication(role: Option<&str>, is_author: bool) -> bool {
    matches!(role, Some("owner" | "editor")) || (role == Some("publisher") && is_author)
}

#[derive(Clone, Copy)]
pub enum ManagementTarget {
    Video { media_id: i64 },
    Live { status_id: i64 },
}

#[derive(FromRow)]
struct PublicationRole {
    status_id: i64,
    media_id: i64,
    role: String,
    author_id: i64,
    broadcast_owner: Option<i64>,
    published: bool,
}

/// Resolve links for a whole page. The live dashboard checks its immutable
/// broadcast owner as well as channel authority. The general manager accepts
/// public and unlisted publications and requires read:media.
pub async fn management_targets(
    pool: &PgPool,
    actor: i64,
    statuses: &[i64],
    read_media: bool,
) -> Result<HashMap<i64, ManagementTarget>, DbError> {
    if statuses.is_empty() {
        return Ok(HashMap::new());
    }
    let query = concat!(
        "SELECT v.status_id, v.media_id, r.role, s.account_id AS author_id,
                b.owner_account_id AS broadcast_owner, s.visibility IN ('public','unlisted') AS published
         FROM video_publications v
         JOIN (", active_channel_roles!(), ") r ON r.channel_id=v.channel_id
         JOIN statuses s ON s.id=v.status_id
         LEFT JOIN native_live_broadcasts b ON b.status_id=v.status_id
         WHERE v.status_id=ANY($2) AND s.uri IS NULL AND s.deleted_at IS NULL
         -- STUBFILTER: only management destinations for current local publications"
    );
    let rows = sqlx::query_as::<_, PublicationRole>(query)
        .bind(actor)
        .bind(statuses)
        .fetch_all(pool)
        .await?;
    let mut targets = HashMap::new();
    for row in rows {
        let is_author = row.author_id == actor;
        if may_manage_publication(Some(&row.role), is_author) {
            if is_author && row.broadcast_owner == Some(actor) {
                targets.insert(
                    row.status_id,
                    ManagementTarget::Live {
                        status_id: row.status_id,
                    },
                );
            } else if read_media && row.published {
                targets.insert(
                    row.status_id,
                    ManagementTarget::Video {
                        media_id: row.media_id,
                    },
                );
            }
        }
    }
    Ok(targets)
}

/// Must be held through a content mutation. Publishers can manage only their
/// own channel posts; owners/editors can manage every publication in the channel.
pub async fn lock_publication(
    conn: &mut PgConnection,
    media: i64,
    actor: i64,
) -> Result<bool, DbError> {
    let row: Option<(i64,i64)> = sqlx::query_as("SELECT v.channel_id,s.account_id FROM video_publications v JOIN statuses s ON s.id=v.status_id WHERE v.media_id=$1 AND s.deleted_at IS NULL\n-- STUBFILTER: exclude deleted statuses directly or through public_native_videos")
        .bind(media).fetch_optional(&mut *conn).await?;
    let Some((channel, author)) = row else {
        return Ok(false);
    };
    let role = lock_access(conn, channel, actor).await?;
    Ok(may_manage_publication(role.as_deref(), author == actor))
}

pub async fn publication_author(
    pool: &PgPool,
    status: i64,
    actor: i64,
) -> Result<Option<i64>, DbError> {
    let row: Option<(i64,i64)> = sqlx::query_as("SELECT v.channel_id,s.account_id FROM video_publications v JOIN statuses s ON s.id=v.status_id WHERE v.status_id=$1 AND s.deleted_at IS NULL\n-- STUBFILTER: exclude deleted statuses directly or through public_native_videos")
        .bind(status).fetch_optional(pool).await?;
    let Some((channel, author)) = row else {
        return Ok(None);
    };
    let role = role(pool, channel, actor).await?;
    Ok(may_manage_publication(role.as_deref(), author == actor).then_some(author))
}
