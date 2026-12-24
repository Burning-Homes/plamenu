//! Owner-scoped Wrapstodon snapshots. The monthly counts are private inputs
//! to the web chart. Mastodon's schema 2 API carries a single December total.
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, types::Json};

use crate::{DbError, id};

#[derive(Debug, Serialize, Deserialize)]
pub struct Summary {
    pub months: Vec<i64>,
    pub followers: i64,
    pub archetype: String,
    pub top_status: Option<i64>,
    pub hashtag: Option<String>,
    pub tag_count: i64,
}

#[derive(sqlx::FromRow)]
pub struct Report {
    pub year: i32,
    pub share_key: String,
    pub data: Json<Summary>,
    pub unread: bool,
}

pub async fn reports(
    pool: &PgPool,
    owner: i64,
    year: Option<i32>,
    pending_only: bool,
) -> Result<Vec<Report>, DbError> {
    Ok(sqlx::query_as(
        "SELECT year, share_key, data, viewed_at IS NULL AS unread FROM annual_reports
        WHERE account_id=$1 AND ($2::int IS NULL OR year=$2) AND data IS NOT NULL
          AND (NOT $3 OR viewed_at IS NULL) ORDER BY year DESC",
    )
    .bind(owner)
    .bind(year)
    .bind(pending_only)
    .fetch_all(pool)
    .await?)
}

pub async fn mark_read(pool: &PgPool, owner: i64, year: i32) -> Result<bool, DbError> {
    Ok(sqlx::query(
        "UPDATE annual_reports SET viewed_at=COALESCE(viewed_at,now())
        WHERE account_id=$1 AND year=$2 AND data IS NOT NULL",
    )
    .bind(owner)
    .bind(year)
    .execute(pool)
    .await?
    .rows_affected()
        > 0)
}

pub async fn eligible(pool: &PgPool, owner: i64, year: i32) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT
        EXISTS (SELECT 1 FROM statuses s WHERE s.account_id=$1 AND s.deleted_at IS NULL -- STUBFILTER
          AND s.visibility IN ('public','unlisted')
          AND s.created_at >= make_timestamptz($2,1,1,0,0,0,'UTC')
          AND s.created_at < make_timestamptz($2+1,1,1,0,0,0,'UTC'))
        AND EXISTS (SELECT 1 FROM statuses s JOIN status_tags t ON t.status_id=s.id
          WHERE s.account_id=$1 AND s.deleted_at IS NULL -- STUBFILTER
          AND s.created_at >= make_timestamptz($2,1,1,0,0,0,'UTC')
          AND s.created_at < make_timestamptz($2+1,1,1,0,0,0,'UTC'))",
    )
    .bind(owner)
    .bind(year)
    .fetch_one(pool)
    .await?)
}

/// Mark only the reports actually displayed in the archive. A concurrent
/// generation must stay pending until the member sees it.
pub async fn viewed(pool: &PgPool, owner: i64, years: &[i32]) -> Result<(), DbError> {
    if !years.is_empty() {
        sqlx::query(
            "UPDATE annual_reports SET viewed_at=now()
            WHERE account_id=$1 AND year=ANY($2) AND viewed_at IS NULL AND data IS NOT NULL",
        )
        .bind(owner)
        .bind(years)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// A dead worker can be replaced after five minutes. Its old handle cannot
/// overwrite the replacement or cause a second notification.
pub async fn claim(pool: &PgPool, owner: i64, year: i32, refresh: &str) -> Result<bool, DbError> {
    Ok(sqlx::query("INSERT INTO annual_reports (account_id,year,refresh_id) VALUES ($1,$2,$3)
        ON CONFLICT (account_id,year) DO UPDATE SET refresh_id=$3, requested_at=now()
        WHERE annual_reports.data IS NULL AND annual_reports.requested_at < now()-interval '5 minutes'")
        .bind(owner).bind(year).bind(refresh).execute(pool).await?.rows_affected()>0)
}

pub async fn progress(
    pool: &PgPool,
    owner: i64,
    year: i32,
) -> Result<Option<(String, bool)>, DbError> {
    Ok(sqlx::query_as("SELECT refresh_id, data IS NOT NULL FROM annual_reports
        WHERE account_id=$1 AND year=$2 AND (data IS NOT NULL OR requested_at >= now()-interval '5 minutes')")
        .bind(owner).bind(year).fetch_optional(pool).await?)
}

pub async fn refreshed(pool: &PgPool, owner: i64, refresh: &str) -> Result<Option<bool>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT data IS NOT NULL FROM annual_reports
        WHERE account_id=$1 AND refresh_id=$2 AND requested_at >= now()-interval '5 minutes'",
    )
    .bind(owner)
    .bind(refresh)
    .fetch_optional(pool)
    .await?)
}

pub async fn release(pool: &PgPool, refresh: &str) -> Result<(), DbError> {
    sqlx::query("DELETE FROM annual_reports WHERE refresh_id=$1 AND data IS NULL")
        .bind(refresh)
        .execute(pool)
        .await?;
    Ok(())
}

// Mastodon AnnualReport::Archetype, in priority order.
fn archetype(posts: i64, replies: i64, boosts: i64, polls: i64) -> &'static str {
    if posts + replies + boosts < 113 {
        "lurker"
    } else if boosts > 2 * posts {
        "booster"
    } else if polls * 10 > posts {
        "pollster"
    } else if replies > 2 * posts {
        "replier"
    } else {
        "oracle"
    }
}

#[derive(sqlx::FromRow)]
struct Stats {
    months: Vec<i64>,
    followers: i64,
    posts: i64,
    replies: i64,
    boosts: i64,
    polls: i64,
    top_status: Option<i64>,
    hashtag: Option<String>,
    tag_count: i64,
}

pub async fn generate(
    pool: &PgPool,
    owner: i64,
    year: i32,
    refresh: &str,
    share: &str,
) -> Result<(), DbError> {
    // A single snapshot, even if a post is edited while we are counting.
    let stats: Stats = sqlx::query_as(r"
        WITH span AS (SELECT make_timestamptz($2,1,1,0,0,0,'UTC') start_at,
                             make_timestamptz($2+1,1,1,0,0,0,'UTC') end_at),
        authored AS MATERIALIZED (
            SELECT s.id, s.visibility, s.reblog_of_id IS NOT NULL AS boost,
                   s.in_reply_to_id IS NOT NULL AND parent.account_id IS DISTINCT FROM $1 AS reply,
                   extract(month FROM s.created_at AT TIME ZONE 'UTC')::int AS month
            FROM statuses s LEFT JOIN statuses parent ON parent.id=s.in_reply_to_id, span
            WHERE s.account_id=$1 AND s.deleted_at IS NULL -- STUBFILTER
              AND s.created_at >= start_at AND s.created_at < end_at
        ), monthly AS (SELECT month,count(*) AS n FROM authored GROUP BY month),
        top_tag AS (
            SELECT coalesce(t.display_name,t.name) AS name,count(*) AS n
            FROM authored a JOIN status_tags st ON st.status_id=a.id JOIN tags t ON t.id=st.tag_id
            GROUP BY 1 HAVING count(*)>1 ORDER BY n DESC,name LIMIT 1
        )
        SELECT ARRAY(SELECT coalesce(n,0) FROM generate_series(1,12) m(month)
                     LEFT JOIN monthly USING(month) ORDER BY m.month) AS months,
            (SELECT count(*) FROM follows,span WHERE target_account_id=$1 AND NOT pending
                AND created_at >= start_at AND created_at < end_at) AS followers,
            count(*) FILTER (WHERE NOT reply AND NOT boost) AS posts,
            count(*) FILTER (WHERE reply) AS replies, count(*) FILTER (WHERE boost) AS boosts,
            count(*) FILTER (WHERE EXISTS (SELECT 1 FROM polls p WHERE p.status_id=a.id)) AS polls,
            (SELECT top.id FROM authored top WHERE top.visibility IN ('public','unlisted') AND NOT top.boost
                ORDER BY (SELECT count(*) FROM statuses b WHERE b.reblog_of_id=top.id AND b.deleted_at IS NULL) DESC,
                top.id DESC LIMIT 1) AS top_status,
            (SELECT name FROM top_tag) AS hashtag, coalesce((SELECT n FROM top_tag),0) AS tag_count
        FROM authored a")
        .bind(owner).bind(year).fetch_one(pool).await?;
    let data = Summary {
        months: stats.months,
        followers: stats.followers,
        archetype: archetype(stats.posts, stats.replies, stats.boosts, stats.polls).into(),
        top_status: stats.top_status,
        hashtag: stats.hashtag,
        tag_count: stats.tag_count,
    };
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE annual_reports SET data=$4,share_key=$5
        WHERE account_id=$1 AND year=$2 AND refresh_id=$3 AND data IS NULL",
    )
    .bind(owner)
    .bind(year)
    .bind(refresh)
    .bind(Json(data))
    .bind(share)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() > 0 {
        // Use the campaign request timestamp so a worker finishing after
        // midnight on New Year's Eve still links to the correct year.
        sqlx::query(
            "INSERT INTO notifications (id,account_id,from_account_id,kind,reasons,created_at)
             SELECT $1,account_id,account_id,'annual_report',ARRAY['annual_report'],requested_at
             FROM annual_reports WHERE refresh_id=$2",
        )
        .bind(id::next())
        .bind(refresh)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mastodon_archetypes_and_boundaries() {
        assert_eq!(archetype(0, 0, 112, 0), "lurker");
        assert_eq!(archetype(10, 0, 103, 4), "booster");
        assert_eq!(archetype(40, 90, 0, 5), "pollster");
        assert_eq!(archetype(40, 90, 0, 4), "replier");
        assert_eq!(archetype(40, 80, 0, 4), "oracle");
    }
}
