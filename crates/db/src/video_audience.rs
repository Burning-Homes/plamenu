//! Anonymous playback sessions and origin-declared video metadata.
use crate::DbError;
use sqlx::PgPool;

pub async fn store_remote(
    pool: &PgPool,
    id: i64,
    url: Option<&str>,
    plays: Option<i64>,
) -> Result<(), DbError> {
    sqlx::query!("INSERT INTO remote_video_presentation(status_id,discussion_url,plays) VALUES($1,$2,$3)
        ON CONFLICT(status_id) DO UPDATE SET discussion_url=excluded.discussion_url, plays=excluded.plays",id,url,plays)
        .execute(pool).await?;
    Ok(())
}

pub async fn remote_viewers(
    pool: &PgPool,
    uri: &str,
    viewers: i64,
    until: time::OffsetDateTime,
) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE remote_video_presentation r SET viewers=$2,viewers_until=$3 FROM statuses s
        WHERE r.status_id=s.id AND s.uri=$1 AND s.deleted_at IS NULL AND s.object_type='Video'
        AND (r.viewers_until IS NULL OR r.viewers_until <= $3)",
        uri,
        viewers,
        until
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn touch(
    conn: &mut sqlx::PgConnection,
    media_id: i64,
    token: &str,
) -> Result<bool, DbError> {
    let inserted = sqlx::query!(
        "INSERT INTO video_playback_sessions(media_id,token) VALUES ($1,$2)
        ON CONFLICT DO NOTHING",
        media_id,
        token
    )
    .execute(&mut *conn)
    .await?
    .rows_affected()
        == 1;
    if !inserted {
        sqlx::query!(
            "UPDATE video_playback_sessions SET last_seen=now() WHERE media_id=$1 AND token=$2",
            media_id,
            token
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(inserted)
}

pub async fn expire(pool: &PgPool) -> Result<(), DbError> {
    sqlx::query!("DELETE FROM video_playback_sessions WHERE last_seen<now()-interval '2 minutes'")
        .execute(pool)
        .await?;
    sqlx::query!("DELETE FROM remote_video_views WHERE expires_at<=now()")
        .execute(pool)
        .await?;
    sqlx::query!("DELETE FROM live_chat_messages WHERE created_at<now()-interval '7 days'")
        .execute(pool)
        .await?;
    sqlx::query!("DELETE FROM live_chat_images WHERE refreshed_at<now()-interval '40 days'")
        .execute(pool)
        .await?;
    sqlx::query!("DELETE FROM live_chat_profiles WHERE refreshed_at<now()-interval '31 days'
        AND NOT EXISTS (SELECT 1 FROM live_chat_messages m WHERE m.author_key=live_chat_profiles.subject_key)
        AND NOT EXISTS (SELECT 1 FROM live_chat_logins l WHERE l.subject_key=live_chat_profiles.subject_key AND l.expires_at>now())")
        .execute(pool).await?;
    sqlx::query!("DELETE FROM live_chat_logins WHERE expires_at<=now()")
        .execute(pool)
        .await?;
    sqlx::query!(
        "DELETE FROM live_clips WHERE NOT ready AND created_at<now()-interval '10 minutes'"
    )
    .execute(pool)
    .await?;
    Ok(())
}
