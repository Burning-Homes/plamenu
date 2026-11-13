//! Capture once per publisher, never per viewer. The durable JPEG outlives the
//! sliding HLS window, even for broadcasts which do not record a replay.

use crate::{AppState, error::ApiError, routes::native_live_hls};
use plamenu_db::{account, id, media_cleanup, status, video_storage};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::sync::oneshot;

const REFRESH: Duration = Duration::from_secs(300);
const STARTUP_RETRY: Duration = Duration::from_secs(2);

pub(super) fn start(
    state: AppState,
    media: i64,
    session: String,
) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let (stop, mut stopped) = oneshot::channel();
    let worker = tokio::spawn(async move {
        let mut previous = None;
        let mut delay = STARTUP_RETRY;
        loop {
            let finishing = tokio::select! {
                result = &mut stopped => {
                    if result.is_err() { return; }
                    true
                }
                () = tokio::time::sleep(delay) => false,
                () = state.shutdown.cancelled() => return,
            };
            // FFmpeg may close the first playable segment only while flushing
            // a short stream. Try once more before finish() removes its window.
            match capture(&state, media, &session, previous.as_deref(), !finishing).await {
                Ok(Some(segment)) => {
                    previous = Some(segment);
                    delay = REFRESH;
                }
                Ok(None) => delay = STARTUP_RETRY,
                Err(error) => {
                    tracing::warn!(media, error = %error.chain(), "could not capture live preview");
                    delay = Duration::from_secs(30);
                }
            }
            if finishing {
                return;
            }
        }
    });
    (stop, worker)
}

/// Also used to repair an already-running stream without restarting ingest.
pub async fn refresh(state: &AppState, media: i64) -> Result<(), ApiError> {
    let session = plamenu_db::native_live::public_session(&state.pool, media)
        .await?
        .ok_or(ApiError::NotFound)?;
    capture(state, media, &session, None, true)
        .await?
        .ok_or_else(|| ApiError::Conflict("No complete video segment yet".into()))?;
    Ok(())
}

async fn capture(
    state: &AppState,
    media: i64,
    session: &str,
    previous: Option<&str>,
    announce: bool,
) -> Result<Option<String>, ApiError> {
    let Some(directory) = native_live_hls::playlist_directory(state, media, session).await else {
        return Ok(None);
    };
    let Some(path) = native_live_hls::latest_segment(&directory).await else {
        return Ok(None);
    };
    let segment = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(ApiError::NotFound)?;
    if Some(segment) != previous {
        let bytes = frame(&state.config.ffmpeg_path, &path).await?;
        publish(state, media, session, bytes, announce).await?;
    }
    Ok(Some(segment.to_owned()))
}

async fn frame(ffmpeg: &str, segment: &Path) -> Result<Vec<u8>, ApiError> {
    // Force a local MPEG-TS demuxer. Never let a publisher supply a playlist
    // or a network URL to ffmpeg. One fixed-size frame also bounds pipe output.
    let mut command = tokio::process::Command::new(ffmpeg);
    command.args(["-nostdin", "-loglevel", "error", "-threads", "1", "-filter_threads", "1",
        "-protocol_whitelist", "file", "-f", "mpegts", "-max_pixels", "33554432", "-i"])
        .arg(segment)
        .args(["-map", "0:v:0", "-frames:v", "1", "-an", "-vf",
            "scale=w='max(2,trunc(min(640,360*dar)/2)*2)':h='max(2,trunc(min(360,640/dar)/2)*2)',setsar=1,pad=640:360:(ow-iw)/2:(oh-ih)/2",
            "-map_metadata", "-1", "-threads", "1", "-c:v", "mjpeg", "-q:v", "4", "-f", "image2pipe", "pipe:1"])
        .kill_on_drop(true).stdin(Stdio::null()).stderr(Stdio::null()).stdout(Stdio::piped());
    let output = tokio::time::timeout(Duration::from_secs(8), command.output())
        .await
        .map_err(|_| ApiError::Unprocessable("Live preview decode timed out".into()))?
        .map_err(|error| ApiError::Internal(Box::new(error)))?;
    if !output.status.success()
        || !output.stdout.starts_with(&[0xff, 0xd8])
        || !output.stdout.ends_with(&[0xff, 0xd9])
    {
        return Err(ApiError::Unprocessable(
            "No decodable live video frame".into(),
        ));
    }
    Ok(output.stdout)
}

async fn publish(
    state: &AppState,
    media: i64,
    session: &str,
    bytes: Vec<u8>,
    announce: bool,
) -> Result<(), ApiError> {
    let size = i64::try_from(bytes.len()).map_err(|_| ApiError::PayloadTooLarge)?;
    let key = reserve(state, media, size).await?;

    let mut tx = state.pool.begin().await?;
    let current = sqlx::query!(
        r#"SELECT m.small_file_name, p.status_id AS "status_id!"
        FROM native_live_sessions ls JOIN public_native_videos p ON p.media_id=ls.media_id
        JOIN media_attachments m ON m.id=p.media_id
        WHERE ls.media_id=$1 AND ls.session_id=$2 AND ls.ended_at IS NULL
            AND m.live_state='live' AND m.file_name IS NULL FOR UPDATE OF ls,m"#,
        media,
        session
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    // Fence storage writes against cleanup, including a delayed finalizer.
    let journal = sqlx::query!(
        "DELETE FROM media_cleanup_jobs WHERE file_name=$1 AND attempts=0",
        key
    )
    .execute(&mut *tx)
    .await?;
    if journal.rows_affected() != 1 {
        return Err(ApiError::Conflict("Live preview expired".into()));
    }
    state
        .media
        .put(&key, bytes)
        .await
        .map_err(|error| ApiError::Internal(Box::new(error)))?;
    sqlx::query!(
        "UPDATE media_attachments SET small_file_name=$2,thumbnail_file_size=$3,
        small_width=640,small_height=360 WHERE id=$1",
        media,
        key,
        size
    )
    .execute(&mut *tx)
    .await?;
    let first_poster = current.small_file_name.is_none();
    if let Some(old) = current.small_file_name {
        media_cleanup::enqueue_many(&mut *tx, &[old]).await?;
    }
    let status_id = current.status_id;
    if announce && first_poster {
        let edited_at = time::OffsetDateTime::now_utc();
        let updated = status::find_by_id(&mut *tx, status_id)
            .await?
            .ok_or(ApiError::NotFound)?;
        let author = account::find_by_id(&mut *tx, updated.account_id)
            .await?
            .ok_or(ApiError::NotFound)?;
        crate::actions::federate_note_update_conn(
            state,
            &mut tx,
            &author,
            &updated,
            edited_at,
            Vec::new(),
        )
        .await?;
    }
    // PeerTube caches remote images locally. An hourly Update lets it
    // invalidate its cached UUID.jpg, while ordinary captures only rotate
    // our JPEG. The first frame is also delivered to ordinary followers.
    if announce {
        let due = sqlx::query!(
            "UPDATE media_attachments SET live_poster_announced_at=now()
             WHERE id=$1 AND (live_poster_announced_at IS NULL OR live_poster_announced_at <= now()-interval '1 hour')",
            media
        ).execute(&mut *tx).await?.rows_affected() == 1;
        if due && !first_poster {
            announce_poster(state, &mut tx, status_id, session).await?;
        }
    }
    tx.commit().await?;
    if announce && first_poster {
        crate::streaming::status_edited(state, status_id).await;
    }
    Ok(())
}

async fn announce_poster(
    state: &AppState,
    conn: &mut plamenu_db::PgConnection,
    status_id: i64,
    session: &str,
) -> Result<(), ApiError> {
    let status = status::find_by_id(&mut *conn, status_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if !matches!(status.visibility.as_str(), "public" | "unlisted") {
        return Ok(());
    }
    let author = account::find_by_id(&mut *conn, status.account_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let subscribers = crate::video::follower_inboxes(conn, status_id).await?;
    let inboxes = crate::actions::fan_out_inboxes(&mut *conn, &author, &subscribers).await?;
    if inboxes.is_empty() {
        return Ok(());
    }
    let batch = crate::note::NoteBatch::load_conn(state, conn, &[&status]).await?;
    let note = crate::note::note_in_batch(state, &status, &author, &batch)?;
    let now = time::OffsetDateTime::now_utc();
    let stamp = now
        .format(&time::format_description::well_known::Rfc3339)
        .expect("current UTC time");
    let update =
        plamenu_ap::activity::update_note(&state.config.domain, &author.username, note, &stamp);
    let expires = now + time::Duration::seconds(45);
    let snapshot = plamenu_db::job::PosterSnapshot {
        signer: author.id,
        status: status_id,
        revision: status.updated_at,
        session,
    };
    for inbox in inboxes {
        let key = crate::auth::hash_secret(&format!("poster:{}:{status_id}\0{inbox}", author.id));
        plamenu_db::job::enqueue_expiring(conn, &inbox, &update, &key, expires, Some(&snapshot))
            .await?;
    }
    Ok(())
}

async fn reserve(state: &AppState, media: i64, size: i64) -> Result<String, ApiError> {
    let key = format!(
        "{}.liveposter.jpg",
        crate::media_processing::storage_stem(media)
    );
    // Reserve before writing. A crash leaves the new file private and its
    // cleanup journal intact; the current preview remains valid.
    let mut tx = state.pool.begin().await?;
    video_storage::lock(&mut tx).await?;
    let owner = sqlx::query_scalar!(
        "SELECT owner_account_id FROM native_live_broadcasts WHERE media_id=$1",
        media
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if !video_storage::reserve_locked(
        &mut tx,
        owner,
        media,
        std::slice::from_ref(&key),
        &[size],
        &state.config.native_video.storage_limits(),
    )
    .await?
    {
        return Err(ApiError::Conflict("Live preview storage is full".into()));
    }
    sqlx::query!(
        "INSERT INTO media_cleanup_jobs(id,file_name,run_at) VALUES($1,$2,now()+interval '1 hour')",
        id::next(),
        key
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(key)
}
