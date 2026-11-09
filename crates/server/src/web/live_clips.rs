//! A viewer clip pins closed HLS segments, so it also works on live-only streams.
use super::{
    session::{WebUser, csrf_rejection},
    settings::{field, form_pairs, redirect_to},
};
use crate::{AppState, error::ApiError, routes::native_live_hls};
use axum::{
    body::Bytes,
    extract::{Path, State},
    response::Response,
};
use plamenu_db::{id, video_storage};

const MAX_BYTES: u64 = 64 * 1024 * 1024;
fn internal(error: std::io::Error) -> ApiError {
    ApiError::Internal(Box::new(error))
}
fn unavailable() -> ApiError {
    ApiError::Conflict(
        crate::web::i18n::Locale::current()
            .plain("web-error-wait-for-a-few-more-seconds-of-live-video"),
    )
}
pub async fn create(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    user: WebUser,
    body: Bytes,
) -> Result<Response, ApiError> {
    let pairs = form_pairs(&body).map_err(ApiError::BadRequest)?;
    if !user.csrf_ok(field(&pairs, "csrf").unwrap_or_default()) {
        return Ok(csrf_rejection());
    }
    user.current.require_scope("write:media")?;
    let mut status = plamenu_db::status::find_by_id(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let room=sqlx::query!("SELECT b.media_id,b.owner_account_id FROM native_live_broadcasts b JOIN public_native_videos p USING(media_id)
        WHERE b.status_id=$1 AND b.clips_enabled AND b.state='live'",id).fetch_optional(&state.pool).await?.ok_or(ApiError::NotFound)?;
    status.visibility = "unlisted".into();
    let viewer = user.current.account.id;
    if !crate::entities::can_view(&state.pool, &status, Some(viewer)).await? {
        return Err(ApiError::NotFound);
    }
    let session = plamenu_db::native_live::public_session(&state.pool, room.media_id)
        .await?
        .ok_or_else(unavailable)?;
    let directory = native_live_hls::playlist_directory(&state, room.media_id, &session)
        .await
        .ok_or_else(unavailable)?;
    let _permit = state
        .video_resources
        .try_reserve_temporary(MAX_BYTES * 2)
        .ok_or(ApiError::TooManyRequests)?;
    let snapshot = crate::storage_mirror::rewind::pin_window(&directory, 0, 30.0)
        .await
        .map_err(internal)?
        .ok_or_else(unavailable)?;
    let playlist = tokio::fs::read_to_string(&snapshot.playlist)
        .await
        .map_err(internal)?;
    let last = playlist
        .lines()
        .rfind(|name| native_live_hls::valid_segment(name))
        .ok_or_else(unavailable)?;
    let clip = id::next();
    let key = format!("{clip}.liveclip.mp4");
    let mut tx = state.pool.begin().await?;
    video_storage::lock(&mut tx).await?;
    if let Some(existing)=sqlx::query!("SELECT file_name,ready FROM live_clips WHERE media_id=$1 AND session_id=$2 AND last_segment=$3",
        room.media_id,session,last).fetch_optional(&mut *tx).await? {
        return if existing.ready {Ok(redirect_to(&format!("/media/{}",existing.file_name)))} else {Err(ApiError::Conflict(crate::web::i18n::Locale::current().plain("web-error-clip-is-processing")))};
    }
    let limits=sqlx::query!("SELECT count(*) AS total, count(*) FILTER(WHERE creator_id=$2 AND created_at>now()-interval '30 seconds') AS recent
        FROM live_clips WHERE media_id=$1",room.media_id,viewer).fetch_one(&mut *tx).await?;
    if limits.total.unwrap_or(0) >= 100 || limits.recent.unwrap_or(0) > 0 {
        return Err(ApiError::TooManyRequests);
    }
    if !video_storage::reserve_locked(
        &mut tx,
        room.owner_account_id,
        room.media_id,
        std::slice::from_ref(&key),
        &[64 * 1024 * 1024],
        &state.config.native_video.storage_limits(),
    )
    .await?
    {
        return Err(ApiError::Conflict(
            crate::web::i18n::Locale::current().plain("web-error-clip-storage-is-full"),
        ));
    }
    sqlx::query!("INSERT INTO live_clips(id,media_id,session_id,last_segment,file_name,creator_id,cleanup_job_id)
        VALUES($1,$2,$3,$4,$5,$6,$7)",clip,room.media_id,session,last,key,viewer,id::next()).execute(&mut *tx).await?;
    tx.commit().await?;
    let result = encode_clip(&state, &snapshot, clip, &key).await;
    if result.is_err() {
        sqlx::query!("DELETE FROM live_clips WHERE id=$1 AND NOT ready", clip)
            .execute(&state.pool)
            .await?;
    }
    result
}
async fn encode_clip(
    state: &AppState,
    snapshot: &crate::storage::LiveRewindSource,
    clip: i64,
    key: &str,
) -> Result<Response, ApiError> {
    let path = snapshot.directory.path().join("clip.mp4");
    let process = tokio::process::Command::new(&state.config.ffmpeg_path)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-protocol_whitelist",
            "file",
            "-i",
        ])
        .arg(&snapshot.playlist)
        .args([
            "-t",
            "30",
            "-c",
            "copy",
            "-movflags",
            "+faststart",
            "-fs",
            "67108864",
        ])
        .arg(&path)
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(std::time::Duration::from_secs(20), process)
        .await
        .map_err(|_| unavailable())?
        .map_err(internal)?;
    let len = tokio::fs::metadata(&path).await.map_err(internal)?.len();
    if !output.status.success() || !(1024..MAX_BYTES).contains(&len) {
        return Err(unavailable());
    }
    let mut tx = state.pool.begin().await?;
    sqlx::query!("SELECT id FROM live_clips WHERE id=$1 FOR UPDATE", clip)
        .fetch_one(&mut *tx)
        .await?;
    state.media.put_file(key, &path).await.map_err(internal)?;
    sqlx::query!("UPDATE live_clips SET ready=true WHERE id=$1", clip)
        .execute(&mut *tx)
        .await?;
    video_storage::shrink(&mut tx, key, i64::try_from(len).unwrap_or(i64::MAX)).await?;
    tx.commit().await?;
    Ok(redirect_to(&format!("/media/{key}")))
}
pub async fn delete(
    State(state): State<AppState>,
    Path((id, clip)): Path<(i64, i64)>,
    user: WebUser,
    body: Bytes,
) -> Result<Response, ApiError> {
    let pairs = form_pairs(&body).map_err(ApiError::BadRequest)?;
    if !user.csrf_ok(field(&pairs, "csrf").unwrap_or_default()) {
        return Ok(csrf_rejection());
    }
    user.current.require_scope("write:media")?;
    let mut tx = state.pool.begin().await?;
    let media = sqlx::query_scalar!(
        "SELECT media_id FROM native_live_broadcasts WHERE status_id=$1",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if !plamenu_db::video_channel_access::lock_publication(&mut tx, media, user.current.account.id)
        .await?
    {
        return Err(ApiError::NotFound);
    }
    sqlx::query!(
        "DELETE FROM live_clips WHERE id=$1 AND media_id=$2",
        clip,
        media
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(redirect_to(&format!("/videos/live/{id}")))
}
