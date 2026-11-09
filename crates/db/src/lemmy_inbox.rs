//! Lemmy inbox projections over the shared native read state.

use sqlx::PgPool;

use crate::conversation::AccountConversation;
use crate::{DbError, notification::Notification};

pub use crate::notification_read::{mark_all_read, read_states, set_read};

pub async fn find_notification(
    pool: &PgPool,
    account_id: i64,
    notification_id: i64,
) -> Result<Option<Notification>, DbError> {
    sqlx::query_as::<_, Notification>(
        r"
        SELECT id, account_id, from_account_id, kind, status_id, collection_id,
               emoji, created_at, group_key, filtered, account_warning_id, report_id
        FROM notifications
        WHERE id = $1 AND account_id = $2 AND kind = 'mention' AND NOT filtered
        ",
    )
    .bind(notification_id)
    .bind(account_id)
    .fetch_optional(pool)
    .await
    .map_err(DbError::from)
}

/// The native conversation row through which `account_id` may see one direct
/// status. Lemmy addresses messages while Plamenu addresses threads; this is
/// the owner-scoped bridge used by PM edit/delete/read operations.
pub async fn conversation_for_status(
    pool: &PgPool,
    account_id: i64,
    status_id: i64,
) -> Result<Option<AccountConversation>, DbError> {
    sqlx::query_as::<_, AccountConversation>(
        r"
        SELECT id, account_id, conversation_id, participant_account_ids,
               status_ids, last_status_id, unread
        FROM account_conversations
        WHERE account_id = $1 AND status_ids @> ARRAY[$2::bigint]
        ORDER BY last_status_id DESC
        LIMIT 1
        ",
    )
    .bind(account_id)
    .bind(status_id)
    .fetch_optional(pool)
    .await
    .map_err(DbError::from)
}

#[derive(sqlx::FromRow)]
pub struct PrivateMessage {
    pub id: i64,
    pub account_id: i64,
    pub recipient_id: Option<i64>,
    pub uri: Option<String>,
    pub created_at: time::OffsetDateTime,
    pub edited_at: Option<time::OffsetDateTime>,
    pub source: String,
    pub read: bool,
}

/// A message can appear in several participant sets for the same viewer. Keep
/// the first eligible conversation in inbox order, then paginate distinct DMs.
pub async fn private_message_page(
    pool: &PgPool,
    viewer: i64,
    creator: Option<i64>,
    unread_only: bool,
    offset: i64,
    limit: i64,
) -> Result<Vec<PrivateMessage>, DbError> {
    Ok(sqlx::query_as(
        "WITH recent AS MATERIALIZED (
            SELECT id,last_status_id,status_ids,participant_account_ids[1] AS participant,unread
            FROM account_conversations WHERE account_id=$1 ORDER BY last_status_id DESC,id LIMIT 500
        ), messages AS (
            SELECT DISTINCT ON (item.id) item.id, r.participant, r.unread
            FROM recent r CROSS JOIN LATERAL unnest(r.status_ids) item(id)
            WHERE NOT $3 OR r.unread
            ORDER BY item.id,r.last_status_id DESC,r.id
        )
        SELECT s.id,s.account_id,CASE WHEN s.account_id=$1 THEN m.participant ELSE $1 END AS recipient_id,
               s.uri,s.created_at,s.edited_at,s.text AS source,NOT m.unread AS read
        FROM messages m JOIN statuses s ON s.id=m.id -- STUBKEEP: preserve conversation membership on a soft delete
        WHERE s.visibility='direct' AND ($2::bigint IS NULL OR s.account_id=$2)
        ORDER BY s.id DESC LIMIT $4 OFFSET $5"
    ).bind(viewer).bind(creator).bind(unread_only).bind(limit).bind(offset).fetch_all(pool).await?)
}
