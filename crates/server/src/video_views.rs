//! `PeerTube`'s View activity uses an expiring lease for concurrent viewers and
//! an idempotent receipt for a play. All local reports use the instance signer.
use crate::{AppState, error::ApiError};
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

fn activity(domain: &str, key: &str, object: &str, expires: Option<OffsetDateTime>) -> Value {
    let actor = plamenu_ap::urls::InstanceActorUrls::new(domain).id;
    let mut activity = json!({"@context":["https://www.w3.org/ns/activitystreams",{
        "sc":"http://schema.org/","WatchAction":"sc:WatchAction","InteractionCounter":"sc:InteractionCounter",
        "interactionType":"sc:interactionType","userInteractionCount":"sc:userInteractionCount"}],
        "type":"View","actor":actor,"id":format!("{actor}/views/{key}"),"object":object,"to":["https://www.w3.org/ns/activitystreams#Public"]});
    if let Some(expires) = expires {
        activity["result"] = json!({"type":"InteractionCounter","interactionType":"WatchAction","userInteractionCount":1});
        activity["expires"] = json!(expires.format(&Rfc3339).expect("current time"));
    }
    activity
}

pub async fn local_playback(
    state: &AppState,
    media_id: i64,
    token: &str,
) -> Result<Option<i64>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let Some(row) = sqlx::query!(r#"SELECT m.live_state,p.status_id AS "status_id!",p.channel_id AS "channel_id!",s.account_id,s.visibility
        FROM public_native_videos p JOIN media_attachments m ON m.id=p.media_id JOIN statuses s ON s.id=p.status_id
        WHERE p.media_id=$1 AND (m.live_state IS NULL OR m.live_state='live')
        -- STUBFILTER: public_native_videos excludes tombstones"#,media_id)
        .fetch_optional(&mut *tx).await? else {return Ok(None)};
    let inserted = plamenu_db::video_audience::touch(&mut tx, media_id, token).await?;
    let total = if row.live_state.is_some() {
        sqlx::query_scalar!("SELECT live_viewer_count($1)", media_id)
            .fetch_one(&mut *tx)
            .await?
            .unwrap_or(0)
    } else {
        let plays = sqlx::query_scalar!("INSERT INTO video_audience(media_id,plays) VALUES($1,$2)
            ON CONFLICT(media_id) DO UPDATE SET plays=video_audience.plays+excluded.plays RETURNING plays",media_id,i64::from(inserted))
            .fetch_one(&mut *tx).await?;
        if inserted && matches!(row.visibility.as_str(), "public" | "unlisted") {
            let status = plamenu_db::status::find_by_id(&mut *tx, row.status_id)
                .await?
                .ok_or(ApiError::NotFound)?;
            let author = plamenu_db::account::find_by_id(&mut *tx, row.account_id)
                .await?
                .ok_or(ApiError::NotFound)?;
            let uri =
                crate::entities::status_uri_for_account(&state.config.domain, &status, &author);
            let key = crate::auth::hash_secret(&format!("{media_id}/{token}"));
            let report = activity(&state.config.domain, &key, &uri, None);
            send_to_followers(&mut tx, row.channel_id, row.account_id, &report, None).await?;
        }
        plays
    };
    tx.commit().await?;
    if row.live_state.is_some() {
        emit_summary(state, media_id).await?;
    }
    Ok(Some(total))
}

async fn send_to_followers(
    conn: &mut plamenu_db::PgConnection,
    channel: i64,
    account: i64,
    report: &Value,
    lease: Option<(&str, OffsetDateTime)>,
) -> Result<(), ApiError> {
    let mut inboxes = plamenu_db::follow::follower_inboxes(&mut *conn, channel).await?;
    inboxes.extend(plamenu_db::follow::follower_inboxes(&mut *conn, account).await?);
    inboxes.sort_unstable();
    inboxes.dedup();
    for inbox in inboxes {
        enqueue_report(conn, &inbox, report, lease).await?;
    }
    Ok(())
}

// All reports here use the instance signer. Aggregate keys identify a video;
// individual leases identify both the video and an anonymous viewer.
async fn enqueue_report(
    conn: &mut plamenu_db::PgConnection,
    inbox: &str,
    report: &Value,
    lease: Option<(&str, OffsetDateTime)>,
) -> Result<(), ApiError> {
    if let Some((identity, expires)) = lease {
        let key = crate::auth::hash_secret(&format!("{identity}\0{inbox}"));
        let replaced =
            plamenu_db::job::enqueue_expiring(conn, inbox, report, &key, expires, None).await?;
        tracing::debug!(inbox, ?replaced, "queued live view (None means suppressed)");
    } else {
        plamenu_db::job::enqueue_from_instance_tx(conn, inbox, report).await?;
    }
    Ok(())
}

fn viewer_expiry() -> OffsetDateTime {
    OffsetDateTime::now_utc() + time::Duration::seconds(45)
}

pub async fn remote_playback(
    state: &AppState,
    media: i64,
    token: &str,
) -> Result<Option<i64>, ApiError> {
    if plamenu_db::media::public_access_blocked(&state.pool, media).await? {
        return Err(ApiError::NotFound);
    }
    let mut tx = state.pool.begin().await?;
    let row=sqlx::query!("SELECT s.uri, a.inbox_url,m.live_state,r.plays,CASE WHEN r.viewers_until>now() THEN r.viewers END AS viewers
        FROM media_attachments m JOIN statuses s ON s.id=m.status_id JOIN remote_video_presentation r ON r.status_id=s.id JOIN accounts a ON a.id=s.account_id
        WHERE m.id=$1 AND s.uri IS NOT NULL AND s.visibility IN ('public','unlisted') AND s.deleted_at IS NULL
        AND (m.live_state IS NULL OR m.live_state='live')
        -- STUBFILTER: filter on the associated live status",media).fetch_optional(&mut *tx).await?.ok_or(ApiError::NotFound)?;
    let uri = row.uri.ok_or(ApiError::NotFound)?;
    // Refreshing a VOD heartbeat keeps its deduplication receipt alive.
    let first = plamenu_db::video_audience::touch(&mut tx, media, token).await?;
    let live = row.live_state.is_some();
    if live || first {
        let key = crate::auth::hash_secret(&format!("{media}/{token}"));
        let expires = live.then(viewer_expiry);
        let activity = activity(&state.config.domain, &key, &uri, expires);
        enqueue_report(
            &mut tx,
            &row.inbox_url,
            &activity,
            expires.map(|until| (key.as_str(), until)),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(if live { row.viewers } else { row.plays })
}

pub async fn emit_summary(state: &AppState, media: i64) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    let row=sqlx::query!(r#"SELECT p.status_id AS "status_id!",p.channel_id AS "channel_id!",s.account_id
        FROM public_native_videos p JOIN statuses s ON s.id=p.status_id JOIN native_live_broadcasts b USING(media_id)
        WHERE p.media_id=$1 AND b.state='live' AND s.visibility IN ('public','unlisted')
        -- STUBFILTER: public_native_videos excludes tombstones"#,media)
        .fetch_optional(&mut *tx).await?;
    let Some(row) = row else { return Ok(()) };
    if sqlx::query!("INSERT INTO video_audience(media_id,last_report) VALUES($1,now()) ON CONFLICT(media_id)
        DO UPDATE SET last_report=now() WHERE video_audience.last_report IS NULL OR video_audience.last_report<now()-interval '20 seconds'",media)
        .execute(&mut *tx).await?.rows_affected()==0{return Ok(());}
    let status = plamenu_db::status::find_by_id(&mut *tx, row.status_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let author = plamenu_db::account::find_by_id(&mut *tx, row.account_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let uri = crate::entities::status_uri_for_account(&state.config.domain, &status, &author);
    let count = sqlx::query_scalar!("SELECT live_viewer_count($1)", media)
        .fetch_one(&mut *tx)
        .await?
        .unwrap_or(0);
    let expires = viewer_expiry();
    let mut report = activity(
        &state.config.domain,
        &format!("{media}-{}", plamenu_db::id::next()),
        &uri,
        Some(expires),
    );
    report["result"] = json!({"type":"InteractionCounter","interactionType":"WatchAction","userInteractionCount":count});
    send_to_followers(
        &mut tx,
        row.channel_id,
        row.account_id,
        &report,
        Some((&format!("summary:{media}"), expires)),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Remote `PeerTube` watch pages read the origin's `Video.views`. Individual
/// View activities feed their time series. Batch the totals once per minute.
pub async fn flush_play_totals(state: &AppState) -> Result<(), ApiError> {
    let ids = sqlx::query_scalar!(r#"SELECT a.media_id FROM video_audience a
        JOIN public_native_videos p USING(media_id) JOIN statuses s ON s.id=p.status_id
        JOIN media_attachments m ON m.id=p.media_id
        WHERE a.plays<>a.reported_plays AND s.visibility IN ('public','unlisted') AND m.live_state IS NULL
        ORDER BY a.last_report NULLS FIRST,a.media_id LIMIT 32
        -- STUBFILTER: public_native_videos excludes tombstones"#).fetch_all(&state.pool).await?;
    for media in ids {
        if let Err(error) = flush_play_total(state, media).await {
            tracing::warn!(%error,media,"could not publish updated video play count");
        }
    }
    Ok(())
}

async fn flush_play_total(state: &AppState, media: i64) -> Result<(), ApiError> {
    let mut tx = state.pool.begin().await?;
    let Some(row)=sqlx::query!(r#"SELECT a.plays,p.status_id AS "status_id!",s.account_id
        FROM video_audience a JOIN public_native_videos p USING(media_id) JOIN statuses s ON s.id=p.status_id
        WHERE a.media_id=$1 AND a.plays<>a.reported_plays AND s.visibility IN ('public','unlisted')
        FOR UPDATE OF a SKIP LOCKED
        -- STUBFILTER: public_native_videos excludes tombstones"#,media).fetch_optional(&mut *tx).await? else {return Ok(())};
    let status = plamenu_db::status::find_by_id(&mut *tx, row.status_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let author = plamenu_db::account::find_by_id(&mut *tx, row.account_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    crate::actions::federate_note_update_conn(
        state,
        &mut tx,
        &author,
        &status,
        OffsetDateTime::now_utc(),
        Vec::new(),
    )
    .await?;
    sqlx::query!(
        "UPDATE video_audience SET reported_plays=$2,last_report=now() WHERE media_id=$1",
        media,
        row.plays
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn incoming(state: &AppState, actor: &str, raw: &Value) -> Result<(), ApiError> {
    let Some(uri) = raw["object"].as_str() else {
        return Ok(());
    };
    let Some(id) = raw["id"].as_str().filter(|id| id.len() <= 2048) else {
        return Ok(());
    };
    let origin = |v: &str| {
        url::Url::parse(v)
            .ok()
            .filter(|url| url.scheme() == "https")
            .map(|url| url.origin())
    };
    let Some(signer) = origin(actor) else {
        return Ok(());
    };
    if origin(id).as_ref() != Some(&signer) {
        return Ok(());
    }
    let now = OffsetDateTime::now_utc();
    let until = raw["expires"]
        .as_str()
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok());
    if raw.get("expires").is_some() && until.is_none_or(|t| t <= now) {
        return Ok(());
    }
    if let Some(expiry) = until
        && origin(uri).as_ref() == Some(&signer)
        && raw["result"]["type"] == "InteractionCounter"
        && raw["result"]["interactionType"] == "WatchAction"
        && let Some(count) = raw["result"]["userInteractionCount"].as_i64()
    {
        plamenu_db::video_audience::remote_viewers(
            &state.pool,
            uri,
            count.clamp(0, 1_000_000),
            expiry.min(now + time::Duration::minutes(5)),
        )
        .await?;
        return Ok(());
    }
    if origin(uri) != origin(&format!("https://{}", state.config.domain)) {
        return Ok(());
    }
    let Some(status) = crate::ingest::resolve_status_ref(state, uri).await? else {
        return Ok(());
    };
    if !matches!(status.visibility.as_str(), "public" | "unlisted") {
        return Ok(());
    }
    let mut tx = state.pool.begin().await?;
    let Some(row)=sqlx::query!(r#"SELECT p.media_id AS "media_id!",m.live_state FROM public_native_videos p JOIN media_attachments m ON m.id=p.media_id WHERE p.status_id=$1"#,status.id)
        .fetch_optional(&mut *tx).await? else{return Ok(())};
    if until.is_some() && row.live_state.as_deref() != Some("live") {
        return Ok(());
    }
    let hash = crate::auth::hash_secret(id);
    let expiry = until.map_or(now + time::Duration::days(1), |t| {
        t.min(now + time::Duration::minutes(5))
    });
    sqlx::query!("DELETE FROM remote_video_views WHERE expires_at<=now()")
        .execute(&mut *tx)
        .await?;
    let inserted=sqlx::query!("INSERT INTO remote_video_views(media_id,activity_hash,expires_at,viewer) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING",
        row.media_id,hash,expiry,until.is_some()).execute(&mut *tx).await?.rows_affected()==1;
    if until.is_some() && !inserted {
        sqlx::query!("UPDATE remote_video_views SET expires_at=$3 WHERE media_id=$1 AND activity_hash=$2 AND viewer",row.media_id,hash,expiry).execute(&mut *tx).await?;
    } else if until.is_none() && inserted {
        sqlx::query!("INSERT INTO video_audience(media_id,plays) VALUES($1,1) ON CONFLICT(media_id) DO UPDATE SET plays=video_audience.plays+1",row.media_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    if until.is_some() {
        emit_summary(state, row.media_id).await?;
    }
    Ok(())
}
