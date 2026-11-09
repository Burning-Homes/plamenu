//! Page-sized projections for Lemmy post views. The caller has already selected
//! visible posts and their communities; this is not a visibility predicate.
use std::collections::HashMap;

use crate::{DbError, PgPool};

#[allow(clippy::struct_excessive_bools)] // independent fields in the Lemmy wire view
pub struct PostDetails {
    pub status_id: i64,
    pub text: Option<String>,
    pub locked: bool,
    pub featured: bool,
    pub permissions: Option<i64>,
    pub creator_affiliation: Option<String>,
    pub viewer_banned: bool,
    pub follow_pending: Option<bool>,
    pub sensitive_group: bool,
    pub posting_policy: Option<String>,
    pub saved: bool,
    pub vote: Option<i32>,
    pub read: bool,
}

pub struct PostKey {
    pub status: i64,
    pub group: i64,
    pub creator: i64,
}

/// Pairs are keyed by post ID: a feed has already deduplicated each original
/// and chosen a single community for it. Separate users may see different
/// vote, subscription, ban, bookmark and read values on the very same page.
pub async fn details(
    pool: &PgPool,
    pairs: &[PostKey],
    viewer: Option<i64>,
) -> Result<HashMap<i64, PostDetails>, DbError> {
    if pairs.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<_> = pairs.iter().map(|p| p.status).collect();
    let groups: Vec<_> = pairs.iter().map(|p| p.group).collect();
    let authors: Vec<_> = pairs.iter().map(|p| p.creator).collect();
    let rows = sqlx::query_as!(
        PostDetails,
        r#"
        SELECT p.id AS "status_id!", s.text AS "text?",
               EXISTS (SELECT 1 FROM group_locked_posts l
                       WHERE l.group_account_id=p.community AND l.status_id=p.id) AS "locked!",
               EXISTS (SELECT 1 FROM status_pins pin
                       WHERE pin.account_id=p.community AND pin.status_id=p.id) AS "featured!",
               role.permissions AS "permissions?", author.affiliation AS "creator_affiliation?",
               coalesce(member.affiliation='outcast', false) AS "viewer_banned!",
               f.pending AS "follow_pending?", coalesce(g.sensitive,false) AS "sensitive_group!",
               g.posting_policy AS "posting_policy?",
               s.deleted_at IS NULL AND EXISTS (
                   SELECT 1 FROM bookmarks bm WHERE bm.account_id=$4
                   AND bm.status_id=coalesce(s.reblog_of_id,p.id)) AS "saved!",
               CASE WHEN s.deleted_at IS NOT NULL THEN NULL
                    WHEN EXISTS (SELECT 1 FROM favourites fav WHERE fav.account_id=$4
                                 AND fav.status_id=coalesce(s.reblog_of_id,p.id)) THEN 1
                    WHEN EXISTS (SELECT 1 FROM status_dislikes d WHERE d.account_id=$4
                                 AND d.status_id=coalesce(s.reblog_of_id,p.id)) THEN -1 END AS "vote?",
               EXISTS (SELECT 1 FROM post_reads rd WHERE rd.account_id=$4 AND rd.status_id=p.id) AS "read!"
        FROM unnest($1::bigint[], $2::bigint[], $3::bigint[]) p(id,community,creator)
        LEFT JOIN statuses s ON s.id=p.id -- STUBKEEP: deleted responses retain their community and creator
        LEFT JOIN groups g ON g.account_id=p.community
        LEFT JOIN users u ON u.account_id=p.creator
        LEFT JOIN user_roles role ON role.id=u.role_id
        LEFT JOIN group_affiliations author ON author.group_account_id=p.community AND author.account_id=p.creator
               AND (author.expires_at IS NULL OR author.expires_at>now())
        LEFT JOIN group_affiliations member ON member.group_account_id=p.community AND member.account_id=$4
               AND (member.expires_at IS NULL OR member.expires_at>now())
        LEFT JOIN follows f ON f.account_id=$4 AND f.target_account_id=p.community
        "#, &ids, &groups, &authors, viewer,
    ).fetch_all(pool).await?;
    Ok(rows.into_iter().map(|r| (r.status_id, r)).collect())
}

#[derive(sqlx::FromRow)]
pub struct CommentPath {
    pub leaf: i64,
    pub ids: Vec<i64>,
    pub complete: bool,
    pub stored: bool,
}

/// Walk the parents of one page together. A deleted leaf can still be returned
/// by the delete endpoint, which supplies its last known parent.
pub async fn comment_paths(
    pool: &PgPool,
    leaves: &[i64],
    parents: &[i64],
) -> Result<HashMap<i64, CommentPath>, DbError> {
    if leaves.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query_as::<_, CommentPath>(
        "WITH RECURSIVE path(leaf,id,parent,depth) AS (
            SELECT DISTINCT leaf,leaf,parent,0 FROM unnest($1::bigint[], $2::bigint[]) input(leaf,parent)
            UNION ALL
            SELECT path.leaf,s.id,s.in_reply_to_id,depth+1
            FROM path JOIN statuses s ON s.id=path.parent WHERE depth<40
        ) SELECT leaf,array_agg(id ORDER BY depth DESC) AS ids,bool_or(parent IS NULL) AS complete,
              EXISTS(SELECT 1 FROM statuses s WHERE s.id=leaf) AS stored
          FROM path GROUP BY leaf
          -- STUBKEEP: a tombstone remains a node in a comment's path",
    )
    .bind(leaves)
    .bind(parents)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| (r.leaf, r)).collect())
}
