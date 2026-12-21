//! Caching HLS reverse-proxy for HLS-native remote video (`PeerTube`).
//!
//! `PeerTube` publishes a `Video` as an HLS master playlist plus, per rendition,
//! a single fragmented mp4 addressed by `#EXT-X-BYTERANGE` (segments are byte
//! ranges into that one file). Rather than download whole files, we mirror the
//! actual wire structure: fetch + rewrite the playlists so every child URI
//! points back through this instance, and serve each segment's byte range from
//! a per-range cache. That means a viewer who disengages after 5 s only ever
//! caused the handful of segments they watched to be fetched, and N viewers of
//! the same segment share ONE origin fetch — strictly less origin load than
//! watching on `PeerTube` directly. See `PEERTUBE_HLS_DESIGN.md`.
//!
//! The playlists we serve are plain multi-segment HLS: `PeerTube`'s
//! `#EXT-X-BYTERANGE` is folded into each segment's proxied URL (as `s`/`l`
//! query params), so the browser fetches distinct, immutable, cacheable segment
//! URLs and we never need the origin's total file length.
//!
//! A **live** broadcast comes through the same routes but is the opposite
//! shape in every respect that matters here: standalone MPEG-TS segment files
//! instead of byte ranges into one fMP4, a sliding window whose older segments
//! the origin deletes, and a playlist that is rewritten every few seconds
//! instead of being fixed for the life of the video. Each layer therefore
//! branches on [`Lane::live`]: range-less segment requests are accepted,
//! playlists are barely memoized and never client-cached, and segments go to
//! the ephemeral in-memory cache in [`super::hls_live`] rather than the
//! permanent on-disk ledger.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use data_encoding::BASE64URL_NOPAD as B64;
use plamenu_db::{media, media_fetch_failure, native_video_hls, remote_hls_peers};
use serde::Deserialize;

use super::{hls_ladder, hls_live, hls_reload};
use crate::error::ApiError;
use crate::state::AppState;
use crate::sync::RecoverableMutex as _;

/// Cache policy for a rewritten playlist: short — the ladder is stable but the
/// rewrite is cheap and a stale one must not outlive an origin change.
const PLAYLIST_CACHE: &str = "public, max-age=60";
/// Cache policy for a *live* playlist. A live media playlist is a sliding
/// window rewritten by the origin every few seconds, and a player that is told
/// to reuse a stale one falls off the end of the window and stalls.
const LIVE_PLAYLIST_CACHE: &str = "no-store";
/// Cache policy for a served segment: immutable — a byte range never changes.
const SEGMENT_CACHE: &str = "public, max-age=31536000, immutable";
/// `application/vnd.apple.mpegurl` — the HLS playlist media type hls.js expects.
const M3U8: &str = "application/vnd.apple.mpegurl";
/// Ceiling on ONE segment's byte range. A segment is a few seconds of video (a
/// few MB even at high bitrate); this bounds a malicious/buggy origin that
/// advertises a giant `#EXT-X-BYTERANGE` from making us fetch + store a huge
/// "segment" (disk/bandwidth `DoS`).
const MAX_SEGMENT_BYTES: u64 = 64 * 1024 * 1024;
/// Many viewers request the same checksums. Keep at most 64 documents (512 KiB
/// each): one minute for immutable VOD and one second for rolling live hashes.
/// A larger document still works but never fills the in-process cache.
type ChecksumCache = Mutex<HashMap<String, (Instant, Vec<u8>, bool)>>;
static SHA_CACHE: LazyLock<ChecksumCache> = LazyLock::new(|| Mutex::new(HashMap::new()));
type ChecksumFlights = Mutex<HashMap<String, (Instant, Arc<tokio::sync::Mutex<()>>)>>;
static SHA_FLIGHTS: LazyLock<ChecksumFlights> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// One origin checksum fetch per URL at a time. A burst of live viewers sees
/// the same short-lived manifest instead of stampeding `PeerTube` every second.
fn checksum_flight(url: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut flights = SHA_FLIGHTS.lock_or_recover();
    flights.retain(|_, (at, lock)| {
        at.elapsed() < Duration::from_secs(60) || Arc::strong_count(lock) > 1
    });
    if let Some((at, lock)) = flights.get_mut(url) {
        *at = Instant::now();
        return Arc::clone(lock);
    }
    if flights.len() >= 64
        && let Some(oldest) = flights
            .iter()
            .filter(|(_, (_, lock))| Arc::strong_count(lock) == 1)
            .min_by_key(|(_, (at, _))| at)
            .map(|(key, _)| key.clone())
    {
        flights.remove(&oldest);
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    if flights.len() < 64 {
        flights.insert(url.to_owned(), (Instant::now(), Arc::clone(&lock)));
    }
    lock
}

fn checksum_cache_get(url: &str, live: bool) -> Option<Vec<u8>> {
    let ttl = if live {
        Duration::from_secs(1)
    } else {
        Duration::from_secs(60)
    };
    SHA_CACHE
        .lock_or_recover()
        .get(url)
        .and_then(|(at, bytes, cached_live)| {
            (*cached_live == live && at.elapsed() < ttl).then(|| bytes.clone())
        })
}

fn checksum_cache_put(url: &str, bytes: &[u8], live: bool) {
    if bytes.len() > 512 * 1024 {
        return;
    }
    let mut cache = SHA_CACHE.lock_or_recover();
    cache.retain(|_, (at, _, cached_live)| {
        at.elapsed()
            < if *cached_live {
                Duration::from_secs(1)
            } else {
                Duration::from_secs(60)
            }
    });
    if cache.len() >= 64
        && let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, (at, _, _))| at)
            .map(|(key, _)| key.clone())
    {
        cache.remove(&oldest);
    }
    cache.insert(url.to_owned(), (Instant::now(), bytes.to_vec(), live));
}

// ---------------------------------------------------------------------------
// Single-flight: concurrent first-plays of the SAME segment coalesce to one
// origin fetch. Keyed by the cache key string. (Never construct/drop the guard
// while holding the lock — the freeze lesson; `then` is lazy.)
// ---------------------------------------------------------------------------
static SEG_INFLIGHT: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

struct SegGuard(String);

impl SegGuard {
    fn begin(key: &str) -> Option<Self> {
        let inserted = SEG_INFLIGHT.lock_or_recover().insert(key.to_owned());
        inserted.then(|| Self(key.to_owned()))
    }
    fn running(key: &str) -> bool {
        SEG_INFLIGHT.lock_or_recover().contains(key)
    }
}

impl Drop for SegGuard {
    fn drop(&mut self) {
        SEG_INFLIGHT.lock_or_recover().remove(&self.0);
    }
}

// ---------------------------------------------------------------------------
// Persistent dead-origin suppression. Each HLS lane has a finite lifetime
// failure budget; process restarts do not reset it, and no timer retries after
// exhaustion.
// ---------------------------------------------------------------------------
const HLS_FAIL_COOLDOWN: Duration = Duration::from_secs(30);

async fn hls_suppressed(state: &AppState, kind: &str, media_id: i64) -> Result<bool, ApiError> {
    // An already acknowledged mirror doesn't contact the failed origin and
    // doesn't consume/reset its persistent failure budget.
    if state.config.video_redundancy.is_some()
        && let Some(item) = media::find_by_ids(&state.pool, &[media_id])
            .await?
            .into_iter()
            .next()
        && let Some(master) = item.hls_master_url
        && crate::video_mirrors::source::available(state, media_id, &master).await?
    {
        return Ok(false);
    }
    Ok(
        media_fetch_failure::is_cooling_down(&state.pool, kind, media_id, HLS_FAIL_COOLDOWN)
            .await?,
    )
}

pub(super) async fn note_hls_result(state: &AppState, kind: &str, media_id: i64, success: bool) {
    if state.config.video_redundancy.is_some()
        && let Ok(items) = media::find_by_ids(&state.pool, &[media_id]).await
        && let Some(master) = items
            .first()
            .and_then(|item| item.hls_master_url.as_deref())
        && crate::video_mirrors::source::available(state, media_id, master)
            .await
            .unwrap_or(false)
    {
        return;
    }
    let result = if success {
        media_fetch_failure::clear(&state.pool, kind, media_id).await
    } else {
        media_fetch_failure::record(&state.pool, kind, media_id).await
    };
    if let Err(error) = result {
        tracing::warn!(%error, kind, media = media_id, "failed to persist HLS fetch outcome");
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct PlQuery {
    u: String,
    #[serde(flatten)]
    reload: hls_reload::Directives,
}

#[derive(Deserialize)]
pub struct SegQuery {
    u: String,
    s: Option<u64>,
    l: Option<u64>,
}

#[derive(Deserialize)]
pub struct CaptionQuery {
    u: String,
    p: String,
}

/// `GET /media/hls/{media_id}/master.m3u8` — the player's entry point: fetch
/// the origin master playlist and serve a rewritten copy whose rendition and
/// audio-group URIs all point back through this proxy.
#[derive(Default, Deserialize)]
pub struct ContentRevision {
    rev: Option<i64>,
}

pub async fn master(
    State(state): State<AppState>,
    Path(media_id): Path<i64>,
    Query(revision): Query<ContentRevision>,
) -> Result<Response, ApiError> {
    if let Some(response) = super::native_live_hls::master(&state, media_id).await? {
        return Ok(response);
    }
    let native =
        native_video_hls::public_ladder_revision(&state.pool, media_id, revision.rev).await?;
    if !native.is_empty() {
        let mut body = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n");
        for rendition in native {
            use std::fmt::Write as _;
            writeln!(
                body,
                "#EXT-X-STREAM-INF:BANDWIDTH={},RESOLUTION={}x{}",
                rendition.bandwidth, rendition.width, rendition.height
            )
            .expect("writing to a String cannot fail");
            writeln!(
                body,
                "/media/hls/{media_id}/native/{}/index.m3u8{}",
                rendition.height,
                revision
                    .rev
                    .map_or_else(String::new, |r| format!("?rev={r}"))
            )
            .expect("writing to a String cannot fail");
        }
        return Ok((
            [
                (header::CONTENT_TYPE, M3U8),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response());
    }
    if revision.rev.is_some() {
        return Err(ApiError::NotFound);
    }
    // Reaching for the master is someone pressing play. For a broadcast that
    // is the moment to be exact about whether it is running: a stream that
    // started since this page was rendered must play, and one that ended must
    // say so rather than serve a playlist whose segments are already gone.
    let lane = lane(&state, media_id).await?;
    let lane = if lane.live {
        crate::live_refresh::refresh_for_media(&state, media_id).await;
        lane_reload(&state, media_id).await?
    } else {
        lane
    };
    if lane.live && !lane.on_air {
        return Err(ApiError::NotFound);
    }
    if hls_disabled(&state).await? {
        return Err(ApiError::NotFound);
    }
    // Recent master failure → fail fast, don't re-probe a dead/hostile origin.
    if hls_suppressed(&state, "hls-master", media_id).await? {
        return Err(ApiError::NotFound);
    }
    if let Some(revision) = reload_revision(&state, media_id, &lane).await? {
        return serve_reload_master(&state, media_id, &lane, revision).await;
    }
    match serve_playlist(&state, media_id, &lane.master_url, lane.live).await {
        Ok(response) => {
            ensure_current(&state, media_id, &lane).await?;
            note_hls_result(&state, "hls-master", media_id, true).await;
            Ok(response)
        }
        Err(err) => {
            note_hls_result(&state, "hls-master", media_id, false).await;
            Err(err)
        }
    }
}

/// Small same-origin checksum document for a signed remote HLS Video. This
/// keeps the normal page CSP's HTTP `connect-src` same-origin; only explicit
/// peer-tracker `WebSockets` are allowed cross-origin. A missing/unsafe origin
/// document simply disables P2P in the browser, never ordinary HLS playback.
pub async fn sha256_manifest(
    State(state): State<AppState>,
    Path(media_id): Path<i64>,
    Query(revision): Query<ContentRevision>,
) -> Result<Response, ApiError> {
    if let Some(response) = super::native_live_hls::sha256_manifest(&state, media_id).await? {
        return Ok(response);
    }
    if let Some(manifest) =
        native_video_hls::public_sha256(&state.pool, media_id, revision.rev).await?
    {
        return Ok((
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            serde_json::to_vec(&manifest).map_err(|e| ApiError::Internal(Box::new(e)))?,
        )
            .into_response());
    }
    if revision.rev.is_some() {
        return Err(ApiError::NotFound);
    }
    let lane = lane(&state, media_id).await?;
    let lane = if lane.live {
        crate::live_refresh::refresh_for_media(&state, media_id).await;
        lane_reload(&state, media_id).await?
    } else {
        lane
    };
    if lane.live && !lane.on_air {
        return Err(ApiError::NotFound);
    }
    let peers = remote_hls_peers::for_media(&state.pool, &[media_id])
        .await?
        .remove(&media_id)
        .ok_or(ApiError::NotFound)?;
    let origin = url::Url::parse(&peers.sha256_url).map_err(|_| ApiError::NotFound)?;
    let master = url::Url::parse(&lane.master_url).map_err(|_| ApiError::NotFound)?;
    if origin.host_str() != master.host_str()
        || origin.port_or_known_default() != master.port_or_known_default()
    {
        return Err(ApiError::NotFound);
    }
    let flight = checksum_flight(&peers.sha256_url);
    let _guard = flight.lock().await;
    let bytes = if let Some(cached) = checksum_cache_get(&peers.sha256_url, lane.live) {
        cached
    } else {
        let bytes = if let Some(bytes) = crate::video_mirrors::source::metadata(
            &state,
            media_id,
            &peers.sha256_url,
            2 * 1024 * 1024,
        )
        .await?
        {
            bytes
        } else {
            state
                .federation
                .fetch_media_limited(&peers.sha256_url, 2 * 1024 * 1024)
                .await
                .map_err(|_| ApiError::NotFound)?
                .bytes
        };
        checksum_cache_put(&peers.sha256_url, &bytes, lane.live);
        bytes
    };
    ensure_current(&state, media_id, &lane).await?;
    let current = remote_hls_peers::for_media(&state.pool, &[media_id])
        .await?
        .remove(&media_id)
        .ok_or(ApiError::NotFound)?;
    if current.sha256_url != peers.sha256_url || current.video_uuid != peers.video_uuid {
        return Err(ApiError::NotFound);
    }
    let bytes = if lane.live {
        let mut manifest: serde_json::Map<String, serde_json::Value> =
            serde_json::from_slice(&bytes).map_err(|_| ApiError::NotFound)?;
        // PeerTube may publish a closed segment before publishing its SHA.
        // Never derive trust from RTC bytes or replace an authoritative hash.
        for (name, hash) in super::hls_live::checksums(media_id, &dir_prefix(&lane.master_url)) {
            manifest.entry(name).or_insert(hash);
        }
        serde_json::to_vec(&manifest).map_err(|e| ApiError::Internal(Box::new(e)))?
    } else {
        bytes
    };
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (
                header::CACHE_CONTROL,
                if lane.live {
                    "no-store"
                } else {
                    "public, max-age=60"
                },
            ),
        ],
        bytes,
    )
        .into_response())
}

/// A generation-fenced local rendition playlist. The contained single-file
/// fMP4 URL is checked again by the public file route before any bytes leave.
pub async fn native_playlist(
    State(state): State<AppState>,
    Path((media_id, height)): Path<(i64, i32)>,
    Query(revision): Query<ContentRevision>,
) -> Result<Response, ApiError> {
    let playlist = native_video_hls::public_playlist(&state.pool, media_id, height, revision.rev)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok((
        [
            (header::CONTENT_TYPE, M3U8),
            (header::CACHE_CONTROL, "no-store"),
        ],
        playlist,
    )
        .into_response())
}

/// `GET /media/hls/{media_id}/pl?u=…` — a nested media playlist (a rendition,
/// or the separated audio track) referenced by the master.
pub async fn playlist(
    State(state): State<AppState>,
    Path(media_id): Path<i64>,
    Query(q): Query<PlQuery>,
) -> Result<Response, ApiError> {
    let lane = lane(&state, media_id).await?;
    ensure_on_air(&lane)?;
    let url = decode_child(&q.u, &dir_prefix(&lane.master_url)).ok_or(ApiError::NotFound)?;
    if hls_suppressed(&state, "hls-playlist", media_id).await? {
        return Err(ApiError::NotFound);
    }
    if let Some(revision) = reload_revision(&state, media_id, &lane).await? {
        return serve_reload(&state, media_id, &url, &lane, revision, &q.reload).await;
    }
    let result = serve_playlist(&state, media_id, &url, lane.live).await;
    ensure_current(&state, media_id, &lane).await?;
    note_hls_result(&state, "hls-playlist", media_id, result.is_ok()).await;
    result
}

/// `GET /media/hls/{media_id}/seg?u=…&s=…&l=…` — one byte range of a
/// rendition's fragmented mp4 (an HLS media segment or the fMP4 init segment),
/// served from the per-range cache and fetched from the origin once on a miss.
pub async fn segment(
    State(state): State<AppState>,
    Path(media_id): Path<i64>,
    Query(q): Query<SegQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let lane = lane(&state, media_id).await?;
    ensure_on_air(&lane)?;
    let origin = decode_rendition(&state, media_id, &q.u, &lane.master_url).await?;
    if hls_suppressed(&state, "hls-segment", media_id).await? {
        return Err(ApiError::NotFound);
    }
    // A live segment is a whole small file of its own, so it carries no range;
    // a VOD segment is always a byte range into one big rendition file, and a
    // range-less request for one would mean a whole-rendition download, which
    // this proxy never does. A range over the cap is a malicious or broken
    // origin either way.
    let result = match (q.s, q.l) {
        (Some(start), Some(len)) if len > 0 && len <= MAX_SEGMENT_BYTES => {
            serve_segment(&state, media_id, &origin, start, len, &headers).await
        }
        (None, None) if lane.live => serve_live_segment(&state, media_id, &origin, &headers).await,
        _ => Err(ApiError::NotFound),
    };
    ensure_current(&state, media_id, &lane).await?;
    note_hls_result(&state, "hls-segment", media_id, result.is_ok()).await;
    result
}

/// A whole `WebVTT` segment advertised by a subtitle playlist. `PeerTube` stores
/// these outside the HLS directory and without a byte range. Verify the exact
/// reference in a fenced parent playlist rather than widening the video proxy.
pub async fn caption(
    State(state): State<AppState>,
    Path(media_id): Path<i64>,
    Query(q): Query<CaptionQuery>,
) -> Result<Response, ApiError> {
    let lane = lane(&state, media_id).await?;
    ensure_on_air(&lane)?;
    let parent = decode_child(&q.p, &dir_prefix(&lane.master_url))
        .filter(|url| is_m3u8(url))
        .ok_or(ApiError::NotFound)?;
    let origin = String::from_utf8(B64.decode(q.u.as_bytes()).map_err(|_| ApiError::NotFound)?)
        .map_err(|_| ApiError::NotFound)?;
    let url = url::Url::parse(&origin).map_err(|_| ApiError::NotFound)?;
    let master = url::Url::parse(&lane.master_url).map_err(|_| ApiError::NotFound)?;
    if !plamenu_federation::is_federation_url(&origin)
        || url.origin() != master.origin()
        || origin_extension(&origin) != ".vtt"
        || hls_disabled(&state).await?
    {
        return Err(ApiError::NotFound);
    }
    if hls_suppressed(&state, "hls-playlist", media_id).await? {
        return Err(ApiError::NotFound);
    }
    let playlist = load_playlist(&state, media_id, &parent, lane.live).await;
    note_hls_result(&state, "hls-playlist", media_id, playlist.is_ok()).await;
    let playlist = playlist?;
    let expected = caption_url(media_id, &origin, &parent);
    if !playlist.lines().any(|line| line == expected) {
        return Err(ApiError::NotFound);
    }
    let fetched = state
        .federation
        .fetch_media_limited(&origin, crate::web::actions::MAX_CAPTION_BYTES as u64)
        .await
        .map_err(|_| ApiError::NotFound)?;
    let final_url = url::Url::parse(&fetched.final_url).map_err(|_| ApiError::NotFound)?;
    if final_url.origin() != url.origin() || !valid_caption_segment(&fetched.bytes) {
        return Err(ApiError::NotFound);
    }
    ensure_current(&state, media_id, &lane).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/vtt; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        fetched.bytes,
    )
        .into_response())
}

fn valid_caption_segment(bytes: &[u8]) -> bool {
    // Empty timed intervals are valid HLS subtitle segments; unlike an
    // uploaded sidecar, they need not contain a cue.
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let header = text
        .trim_start_matches('\u{feff}')
        .lines()
        .next()
        .unwrap_or_default();
    (header == "WEBVTT" || header.starts_with("WEBVTT ") || header.starts_with("WEBVTT\t"))
        && !text.contains('\0')
        && bytes.len() <= crate::web::actions::MAX_CAPTION_BYTES
}

/// `GET /media/hls/{media_id}/live/{name}` — a live broadcast's child
/// resource, where `name` is the base64url origin URL with that origin's own
/// file extension appended.
///
/// One route for both playlists and segments, because what a live child *is*
/// follows from the origin URL we just decoded, not from how the request was
/// spelled. The extension exists purely so players and demuxers that infer a
/// container from the path get the right answer (see [`live_child_url`]).
pub async fn live_child(
    State(state): State<AppState>,
    Path((media_id, name)): Path<(i64, String)>,
    Query(reload): Query<hls_reload::Directives>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let lane = lane(&state, media_id).await?;
    ensure_on_air(&lane)?;
    if !lane.live {
        return Err(ApiError::NotFound);
    }
    // Strip the extension we appended; base64url contains no dots, so the
    // last one is always the separator we added.
    let encoded = name
        .rsplit_once('.')
        .map_or(name.as_str(), |(head, _)| head);
    let origin = decode_child(encoded, &dir_prefix(&lane.master_url)).ok_or(ApiError::NotFound)?;
    let kind = if is_m3u8(&origin) {
        "hls-playlist"
    } else {
        "hls-segment"
    };
    if hls_suppressed(&state, kind, media_id).await? {
        return Err(ApiError::NotFound);
    }
    if is_m3u8(&origin)
        && let Some(revision) = reload_revision(&state, media_id, &lane).await?
    {
        return serve_reload(&state, media_id, &origin, &lane, revision, &reload).await;
    }
    let result = if is_m3u8(&origin) {
        serve_playlist(&state, media_id, &origin, true).await
    } else {
        serve_live_segment(&state, media_id, &origin, &headers).await
    };
    ensure_current(&state, media_id, &lane).await?;
    note_hls_result(&state, kind, media_id, result.is_ok()).await;
    result
}

// ---------------------------------------------------------------------------
// Playlist fetch + rewrite
// ---------------------------------------------------------------------------

async fn reload_revision(
    state: &AppState,
    media_id: i64,
    lane: &Lane,
) -> Result<Option<i64>, ApiError> {
    if !lane.live || !lane.on_air || lane.permanent {
        return Ok(None);
    }
    let current = media::remote_live_lifecycle(&state.pool, media_id).await?;
    Ok(current
        .filter(|l| {
            l.permanent_declared == Some(false)
                && l.revision > 0
                && l.reload_blocked_revision != Some(l.revision)
        })
        .map(|l| l.revision))
}

pub(super) async fn ensure_reload_current(
    state: &AppState,
    media_id: i64,
    expected: &Lane,
    revision: i64,
) -> Result<(), ApiError> {
    let current = lane(state, media_id).await?;
    if current.master_url != expected.master_url || current.live != expected.live {
        return Err(ApiError::NotFound);
    }
    ensure_on_air(&current)?;
    if hls_disabled(state).await? {
        return Err(ApiError::NotFound);
    }
    if reload_revision(state, media_id, &current).await? != Some(revision) {
        return Err(hls_reload::unavailable());
    }
    Ok(())
}

async fn serve_reload_master(
    state: &AppState,
    media_id: i64,
    lane: &Lane,
    revision: i64,
) -> Result<Response, ApiError> {
    let operation = async {
        let _permit = hls_reload::Waiter::acquire(media_id, &lane.master_url)?;
        let flight = hls_reload::master_flight(media_id, &lane.master_url)?;
        let snapshot = hls_ladder::snapshot(state, media_id, lane, revision, &flight, true).await?;
        ensure_reload_current(state, media_id, lane, revision).await?;
        Ok(playlist_response(
            rewrite_playlist(&snapshot.body, &lane.master_url, media_id, true),
            true,
        ))
    };
    tokio::select! {
        () = state.shutdown.cancelled() => Err(hls_reload::unavailable()),
        result = tokio::time::timeout(hls_reload::MAX_WAIT, operation) => result.unwrap_or_else(|_| Err(hls_reload::unavailable())),
    }
}

/// Closed-segment reload is request-owned: no detached polling tasks, and the
/// same deadline covers cold fetch, single-flight, policy reads and waiting.
async fn serve_reload(
    state: &AppState,
    media_id: i64,
    url: &str,
    lane: &Lane,
    revision: i64,
    directives: &hls_reload::Directives,
) -> Result<Response, ApiError> {
    let started = tokio::time::Instant::now();
    let operation = async {
        let _permit = hls_reload::Waiter::acquire(media_id, url)?;
        let flight = hls_reload::flight(media_id, url)?;
        let master = hls_reload::master_flight(media_id, &lane.master_url)?;
        let mut fingerprint = None;
        let mut deadline = started + hls_reload::MAX_WAIT;
        loop {
            let (snapshot, preflight) = tokio::time::timeout_at(deadline, async {
                ensure_reload_current(state, media_id, lane, revision).await?;
                let snapshot =
                    reload_snapshot(state, media_id, url, revision, &flight, true).await?;
                if let Some(closed) = snapshot.closed.as_ref() {
                    let msn = directives.msn(closed.ended)?;
                    if let Some(msn) = msn {
                        closed.validate_msn(msn)?;
                    }
                    deadline =
                        deadline.min(started + (closed.target * 3).min(hls_reload::MAX_WAIT));
                }
                // The learned target-duration deadline also covers every
                // shared preflight read, including unused renditions.
                let preflight = match tokio::time::timeout_at(
                    deadline,
                    hls_ladder::snapshot(state, media_id, lane, revision, &master, false),
                )
                .await
                {
                    Ok(result) => result.ok(),
                    Err(_) if !directives.requested() => None,
                    Err(_) => return Err(hls_reload::unavailable()),
                };
                ensure_reload_current(state, media_id, lane, revision).await?;
                Ok::<_, ApiError>((snapshot, preflight))
            })
            .await
            .map_err(|_| hls_reload::unavailable())??;
            let Some(closed) = snapshot.closed.as_ref() else {
                if directives.requested() && !snapshot.ended {
                    return Err(hls_reload::unavailable());
                }
                return Ok(playlist_response(
                    reload_body(&snapshot, url, media_id),
                    true,
                ));
            };
            let ladder = preflight
                .as_ref()
                .and_then(|p| p.ladder.as_ref())
                .filter(|l| l.children.iter().any(|child| child == url));
            let Some(ladder) = ladder else {
                if directives.requested() && !closed.ended {
                    return Err(hls_reload::unavailable());
                }
                return Ok(playlist_response(snapshot.body.to_string(), true));
            };
            if fingerprint.is_some_and(|f| f != ladder.fingerprint) {
                return Err(hls_reload::unavailable());
            }
            fingerprint = Some(ladder.fingerprint);
            let msn = directives.msn(closed.ended)?;
            if closed.ended || msn.is_none_or(|msn| msn <= closed.last) {
                let advertised = tokio::time::timeout_at(
                    deadline,
                    hls_ladder::advertised(&master, revision, ladder.fingerprint, closed),
                )
                .await
                .map_err(|_| hls_reload::unavailable())?;
                if !advertised && directives.requested() && !closed.ended {
                    return Err(hls_reload::unavailable());
                }
                tokio::time::timeout_at(
                    deadline,
                    ensure_reload_current(state, media_id, lane, revision),
                )
                .await
                .map_err(|_| hls_reload::unavailable())??;
                return Ok(reload_response(&snapshot, advertised));
            }
            // Do not retain a growing EVENT body per waiter while sleeping.
            drop(snapshot);
            drop(preflight);
            if tokio::time::Instant::now() >= deadline {
                return Err(hls_reload::unavailable());
            }
            tokio::time::sleep_until(
                (tokio::time::Instant::now() + hls_reload::REFRESH).min(deadline),
            )
            .await;
            if tokio::time::Instant::now() >= deadline {
                return Err(hls_reload::unavailable());
            }
        }
    };
    tokio::select! {
        () = state.shutdown.cancelled() => Err(hls_reload::unavailable()),
        result = tokio::time::timeout(hls_reload::MAX_WAIT, operation) =>
            result.unwrap_or_else(|_| Err(hls_reload::unavailable())),
    }
}

pub(super) async fn reload_snapshot(
    state: &AppState,
    media_id: i64,
    url: &str,
    revision: i64,
    flight: &tokio::sync::Mutex<hls_reload::Flight>,
    record_outcome: bool,
) -> Result<Arc<hls_reload::Snapshot>, ApiError> {
    let mut entry = flight.lock().await;
    if entry.revision == revision
        && entry
            .refreshed
            .is_some_and(|at| at.elapsed() < hls_reload::REFRESH)
    {
        if record_outcome {
            record_reload_outcome(state, media_id, &mut entry).await;
        }
        return entry.snapshot.clone().ok_or_else(hls_reload::unavailable);
    }
    if entry.revision != revision {
        entry.observed = None;
    }
    let previous = entry.observed.clone();
    let fetched = fetch_reload_snapshot(state, media_id, url).await;
    entry.revision = revision;
    entry.refreshed = Some(Instant::now());
    entry.snapshot = None;
    entry.origin_failed = matches!(fetched, Err(ApiError::NotFound));
    entry.outcome_recorded = false;
    // Publish the failure cooldown before awaiting outcome bookkeeping so
    // cancellation cannot release a queue of independent failed retries.
    let snapshot = match fetched {
        Ok(snapshot) => snapshot,
        Err(error) => {
            if record_outcome {
                record_reload_outcome(state, media_id, &mut entry).await;
            }
            return Err(error);
        }
    };
    if let (Some(previous), Some(closed)) = (previous.as_ref(), snapshot.closed.as_ref())
        && closed.restarted(previous)
    {
        media::block_remote_live_reload(&state.pool, media_id, revision).await?;
        hls_live::purge_media(media_id);
        return Err(hls_reload::unavailable());
    }
    if let Some(closed) = snapshot.closed.as_ref() {
        entry.observed = Some(closed.clone());
    }
    let snapshot = Arc::new(snapshot);
    if snapshot.body.len() <= hls_reload::MAX_SNAPSHOT_BYTES {
        entry.snapshot = Some(Arc::clone(&snapshot));
    } else {
        entry.refreshed = None;
    }
    if record_outcome {
        record_reload_outcome(state, media_id, &mut entry).await;
    }
    Ok(snapshot)
}

async fn record_reload_outcome(state: &AppState, media_id: i64, entry: &mut hls_reload::Flight) {
    if !entry.outcome_recorded && (entry.snapshot.is_some() || entry.origin_failed) {
        entry.outcome_recorded = true;
        note_hls_result(state, "hls-playlist", media_id, !entry.origin_failed).await;
    }
}

async fn fetch_reload_snapshot(
    state: &AppState,
    media_id: i64,
    url: &str,
) -> Result<hls_reload::Snapshot, ApiError> {
    let _permit = hls_reload::fetch_permit()?;
    tracing::debug!(
        media = media_id,
        resource = "playlist",
        "remote live reload metadata fetch"
    );
    let bytes = state
        .federation
        .fetch_media_limited(
            url,
            crate::video_mirrors::manifest::MAX_PLAYLIST_BYTES as u64,
        )
        .await
        .map_err(|_| ApiError::NotFound)?
        .bytes;
    let body = std::str::from_utf8(&bytes).map_err(|_| ApiError::NotFound)?;
    if !body.trim_start_matches('\u{feff}').starts_with("#EXTM3U") {
        return Err(ApiError::NotFound);
    }
    // Preflight never allocates an expanded, ineligible EVENT history. Retain
    // its bounded original body for the existing ordinary response rewrite.
    let closed = hls_reload::ClosedPlaylist::parse(body)
        .filter(|c| closed_rewritten_size(body, url, media_id).is_some_and(|bytes| c.fits(bytes)));
    let rewritten = closed.is_some();
    let output = if rewritten {
        rewrite_playlist(body, url, media_id, true)
    } else {
        body.to_owned()
    };
    Ok(hls_reload::Snapshot {
        body: output.into_boxed_str(),
        closed,
        ended: body.lines().any(|l| l.trim() == "#EXT-X-ENDLIST"),
        rewritten,
    })
}

fn reload_body(snapshot: &hls_reload::Snapshot, url: &str, media_id: i64) -> String {
    if snapshot.rewritten {
        snapshot.body.to_string()
    } else {
        rewrite_playlist(&snapshot.body, url, media_id, true)
    }
}

fn reload_response(snapshot: &hls_reload::Snapshot, advertised: bool) -> Response {
    let body = if advertised {
        blocking_body(&snapshot.body)
    } else {
        snapshot.body.to_string()
    };
    playlist_response(body, true)
}

fn closed_rewritten_size(body: &str, url: &str, media_id: i64) -> Option<usize> {
    let body = body.trim_start_matches('\u{feff}');
    let base = url::Url::parse(url).ok()?;
    let prefix = base.join(".").ok()?.to_string();
    body.lines().try_fold(0_usize, |bytes, raw| {
        let line = raw.trim_end_matches('\r');
        if line != line.trim() {
            return None;
        }
        let size = if line.is_empty() || line.starts_with('#') {
            line.len()
        } else {
            let child = base.join(line).ok()?.to_string();
            if child.len() > 4096
                || !child.starts_with(&prefix)
                || !plamenu_federation::is_federation_url(&child)
            {
                return None;
            }
            live_child_url(media_id, &child).len()
        };
        let total = bytes.checked_add(size)?.checked_add(1)?;
        (total <= hls_reload::MAX_SNAPSHOT_BYTES).then_some(total)
    })
}

fn blocking_body(body: &str) -> String {
    use std::fmt::Write as _;
    // Version 6 gives TARGETDURATION its rounded-duration semantics, matching
    // the actual closed segments. Preserve durations and TS URLs byte-for-byte.
    let version = body
        .lines()
        .find_map(|line| {
            line.strip_prefix("#EXT-X-VERSION:")
                .and_then(|v| v.parse::<u64>().ok())
        })
        .unwrap_or(6)
        .max(6);
    let mut output =
        format!("#EXTM3U\n#EXT-X-VERSION:{version}\n#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES\n");
    for line in body
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with("#EXT-X-VERSION:"))
    {
        writeln!(output, "{line}").expect("writing to a String cannot fail");
    }
    output
}

/// Rewritten playlists memoized for exactly the 60 s the browser is told to
/// cache them ([`PLAYLIST_CACHE`]): N concurrent viewers of one video cost
/// the origin one playlist fetch per minute, not one per viewer per minute.
/// Bounded — a playlist is a few KB, so the cap keeps this at single-digit
/// MB; when full, new entries simply go unmemoized until a sweep frees room.
const PLAYLIST_TTL: Duration = Duration::from_mins(1);
/// The same idea for a live playlist, but scaled to how fast it actually
/// changes: long enough that a burst of viewers still costs one origin fetch,
/// short enough that nobody is handed a window the origin has already moved on
/// from.
const LIVE_PLAYLIST_TTL: Duration = Duration::from_secs(1);
const PLAYLIST_MEMO_MAX: usize = 256;

/// (media id, origin url) → (memoized at, rewritten body).
type PlaylistMemo = HashMap<(i64, String), (Instant, String)>;

static PLAYLIST_MEMO: LazyLock<Mutex<PlaylistMemo>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn playlist_memo_get(media_id: i64, url: &str, live: bool) -> Option<String> {
    let ttl = if live {
        LIVE_PLAYLIST_TTL
    } else {
        PLAYLIST_TTL
    };
    let memo = PLAYLIST_MEMO.lock_or_recover();
    memo.get(&(media_id, url.to_owned()))
        .filter(|(cached_at, _)| cached_at.elapsed() < ttl)
        .map(|(_, body)| body.clone())
}

fn playlist_memo_put(media_id: i64, url: &str, body: &str) {
    let mut memo = PLAYLIST_MEMO.lock_or_recover();
    if memo.len() >= PLAYLIST_MEMO_MAX {
        memo.retain(|_, (cached_at, _)| cached_at.elapsed() < PLAYLIST_TTL);
        if memo.len() >= PLAYLIST_MEMO_MAX {
            return;
        }
    }
    memo.insert(
        (media_id, url.to_owned()),
        (Instant::now(), body.to_owned()),
    );
}

async fn serve_playlist(
    state: &AppState,
    media_id: i64,
    url: &str,
    live: bool,
) -> Result<Response, ApiError> {
    Ok(playlist_response(
        load_playlist(state, media_id, url, live).await?,
        live,
    ))
}

async fn load_playlist(
    state: &AppState,
    media_id: i64,
    url: &str,
    live: bool,
) -> Result<String, ApiError> {
    if let Some(memoized) = playlist_memo_get(media_id, url, live) {
        return Ok(memoized);
    }
    // Coalesce concurrent cold fetches of the same playlist (the same
    // single-flight set the segments use, distinct key space).
    let key = format!("pl:{url}");
    let guard = SegGuard::begin(&key);
    if guard.is_none() {
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Some(memoized) = playlist_memo_get(media_id, url, live) {
                return Ok(memoized);
            }
            if !SegGuard::running(&key) {
                break; // the winner finished (or died) unmemoized
            }
        }
        // Re-check, then fall through to fetching ourselves.
        if let Some(memoized) = playlist_memo_get(media_id, url, live) {
            return Ok(memoized);
        }
    }
    let bytes = if !live
        && let Some(bytes) = crate::video_mirrors::source::metadata(
            state,
            media_id,
            url,
            crate::video_mirrors::manifest::MAX_PLAYLIST_BYTES as u64,
        )
        .await?
    {
        bytes
    } else {
        state
            .federation
            .fetch_media_limited(
                url,
                crate::video_mirrors::manifest::MAX_PLAYLIST_BYTES as u64,
            )
            .await
            .map_err(|_| ApiError::NotFound)?
            .bytes
    };
    let body = std::str::from_utf8(&bytes).map_err(|_| ApiError::NotFound)?;
    if !body.trim_start_matches('\u{feff}').starts_with("#EXTM3U") {
        return Err(ApiError::NotFound);
    }
    // ffmpeg restarts every broadcast's media sequence at zero while a
    // permanent live keeps its master URL *and* its segment filenames, so a
    // sequence that went backwards is the one reliable signal that cached
    // bytes now belong to a stream nobody is watching any more.
    if live
        && let Some(sequence) = hls_live::media_sequence(body)
        && hls_live::sequence_restarted(media_id, url, sequence)
    {
        tracing::debug!(
            media = media_id,
            sequence,
            "live session restarted; dropping cache"
        );
        hls_live::purge_media(media_id);
    }
    let rewritten = rewrite_playlist(body, url, media_id, live);
    playlist_memo_put(media_id, url, &rewritten);
    Ok(rewritten)
}

fn playlist_response(rewritten: String, live: bool) -> Response {
    let cache = if live {
        LIVE_PLAYLIST_CACHE
    } else {
        PLAYLIST_CACHE
    };
    (
        [(header::CONTENT_TYPE, M3U8), (header::CACHE_CONTROL, cache)],
        rewritten,
    )
        .into_response()
}

/// Rewrites an HLS playlist so every child URI (nested playlists, segments, the
/// init segment) points back through this proxy. `#EXT-X-BYTERANGE` is folded
/// into each segment's proxied URL and dropped, turning a single-file-fMP4
/// playlist into a plain multi-segment one; everything else
/// (`BANDWIDTH`/`RESOLUTION`/`CODECS`/`EXTINF`/…) is passed through verbatim.
fn rewrite_playlist(body: &str, base_url: &str, media_id: i64, is_live: bool) -> String {
    let body = body.trim_start_matches('\u{feff}');
    let child = |abs: &str| {
        if is_live {
            live_child_url(media_id, abs)
        } else if is_m3u8(abs) {
            pl_url(media_id, abs)
        } else {
            seg_url(media_id, abs, None)
        }
    };
    let base = url::Url::parse(base_url).ok();
    let mut out = String::with_capacity(body.len() * 2);
    // For single-file fMP4, a segment's byte range is on the preceding
    // EXT-X-BYTERANGE line; `next_offset` continues an omitted `@offset`.
    let mut pending_range: Option<(u64, u64)> = None;
    let mut next_offset: u64 = 0;
    for raw in body.lines() {
        let line = raw.trim_end_matches('\r');
        // Delivery directives terminate at this proxy. An upstream capability
        // is not permission to advertise services we do not forward/implement.
        if is_live && line.starts_with("#EXT-X-SERVER-CONTROL:") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            if let Some((rewritten, end)) = rewrite_map(rest, base.as_ref(), media_id) {
                next_offset = end;
                out.push_str(&rewritten);
            } else {
                out.push_str(line);
            }
            out.push('\n');
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            let (start, len) = parse_byterange(rest, next_offset);
            next_offset = start.saturating_add(len);
            pending_range = Some((start, len));
            continue; // folded into the following segment URL
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
            out.push_str("#EXT-X-MEDIA:");
            out.push_str(&rewrite_attr_uri(rest, base.as_ref(), media_id, is_live));
            out.push('\n');
            continue;
        }
        if line.starts_with('#') || line.is_empty() {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        // A bare URI line: a child media playlist (.m3u8) or a segment.
        match resolve(base.as_ref(), line) {
            Some(abs) if pending_range.is_none() && origin_extension(&abs) == ".vtt" => {
                out.push_str(&caption_url(media_id, &abs, base_url));
            }
            Some(abs) if is_live => out.push_str(&child(&abs)),
            Some(abs) if is_m3u8(&abs) => out.push_str(&pl_url(media_id, &abs)),
            Some(abs) => {
                if let Some((start, len)) = pending_range {
                    out.push_str(&seg_url(media_id, &abs, Some((start, len))));
                } else {
                    out.push_str(&seg_url(media_id, &abs, None));
                }
            }
            None => out.push_str(line),
        }
        out.push('\n');
        pending_range = None;
    }
    out
}

/// Rewrites `#EXT-X-MAP:URI="file",BYTERANGE="len@off"` into a proxied,
/// range-carrying URI (dropping `BYTERANGE`). Returns the rewritten line and
/// the byte just past the init segment (for the following segment's offset).
fn rewrite_map(attrs: &str, base: Option<&url::Url>, media_id: i64) -> Option<(String, u64)> {
    let uri = attr(attrs, "URI")?;
    let abs = resolve(base, &uri)?;
    let (start, len) = attr(attrs, "BYTERANGE").map_or((0, 0), |b| parse_byterange(&b, 0));
    let proxied = seg_url(media_id, &abs, (len > 0).then_some((start, len)));
    Some((
        format!("#EXT-X-MAP:URI=\"{proxied}\""),
        start.saturating_add(len),
    ))
}

/// Rewrites the `URI="…"` attribute inside an `#EXT-X-MEDIA` (audio/subtitle
/// group) line, leaving all other attributes verbatim. Routes `.m3u8` children
/// to `pl`, everything else to `seg`.
fn rewrite_attr_uri(attrs: &str, base: Option<&url::Url>, media_id: i64, live: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    for part in split_attrs(attrs) {
        let uri = part
            .split_once('=')
            .filter(|(k, _)| k.trim() == "URI")
            .and_then(|(_, v)| resolve(base, v.trim().trim_matches('"')));
        if let Some(abs) = uri {
            let proxied = if live {
                live_child_url(media_id, &abs)
            } else if is_m3u8(&abs) {
                pl_url(media_id, &abs)
            } else {
                seg_url(media_id, &abs, None)
            };
            parts.push(format!("URI=\"{proxied}\""));
        } else {
            parts.push(part.to_owned());
        }
    }
    parts.join(",")
}

// ---------------------------------------------------------------------------
// Segment cache
// ---------------------------------------------------------------------------

async fn serve_segment(
    state: &AppState,
    media_id: i64,
    origin: &str,
    start: u64,
    len: u64,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let start_i = i64::try_from(start).map_err(|_| ApiError::NotFound)?;
    let len_i = i64::try_from(len).map_err(|_| ApiError::NotFound)?;

    if let Some(hit) = media::hls_segment_lookup(&state.pool, origin, start_i, len_i).await? {
        match super::media::stream_stored_file(
            state,
            &hit.cache_file,
            "video/mp4",
            SEGMENT_CACHE,
            headers,
        )
        .await
        {
            // The row outlived its file (lost disk, out-of-band deletion):
            // forget it and refetch below, instead of 404ing until the
            // failure backoff makes the whole video unplayable.
            Err(ApiError::NotFound) => {
                tracing::warn!(
                    origin,
                    start,
                    len,
                    cache_file = %hit.cache_file,
                    "cached HLS segment file missing; forgetting row and refetching"
                );
                media::hls_segment_forget(&state.pool, origin, start_i, len_i).await?;
            }
            served => {
                media::hls_segment_touch(&state.pool, origin, start_i, len_i)
                    .await
                    .ok();
                return served;
            }
        }
    }

    let cache_file = fetch_and_cache_segment(state, media_id, origin, start, len).await?;
    media::hls_segment_touch(&state.pool, origin, start_i, len_i)
        .await
        .ok();
    super::media::stream_stored_file(state, &cache_file, "video/mp4", SEGMENT_CACHE, headers).await
}

/// Serves one whole live segment — a standalone MPEG-TS file, not a byte range
/// — from the bounded in-memory cache, fetching it from the origin on a miss.
///
/// Concurrent viewers at the live edge all want the same segment within the
/// same couple of seconds, so this is where the "N viewers, one origin fetch"
/// rule is actually earned: the first request through fetches, the rest wait
/// briefly for it to publish rather than each hitting the origin.
async fn serve_live_segment(
    state: &AppState,
    media_id: i64,
    origin: &str,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let content_type = hls_live::segment_content_type(origin);
    if let Some(hit) = hls_live::get(origin) {
        return Ok(live_segment_response(&hit, content_type, headers));
    }
    if hls_disabled(state).await? {
        return Err(ApiError::NotFound);
    }

    let key = format!("live:{origin}");
    let guard = SegGuard::begin(&key);
    if guard.is_none() {
        // A live segment is seconds of video, so a waiter that gives up has
        // lost the race to be useful anyway; bound the wait tightly and fall
        // through to fetching rather than stalling the player.
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Some(hit) = hls_live::get(origin) {
                return Ok(live_segment_response(&hit, content_type, headers));
            }
            if !SegGuard::running(&key) {
                break; // the winner finished (or died) without publishing
            }
        }
    }
    if let Some(hit) = hls_live::get(origin) {
        return Ok(live_segment_response(&hit, content_type, headers));
    }

    let fetched = state
        .federation
        .fetch_media(origin)
        .await
        .map_err(|error| {
            tracing::warn!(%error, origin, "live HLS segment origin fetch failed");
            ApiError::NotFound
        })?;
    let bytes = std::sync::Arc::new(fetched.bytes.clone());
    // Oversized segments are still served, just never remembered — `put`
    // refuses them so one broken origin cannot evict every other broadcast.
    hls_live::put(media_id, origin, std::sync::Arc::clone(&bytes));
    Ok(live_segment_response(&bytes, content_type, headers))
}

fn live_segment_response(
    bytes: &[u8],
    content_type: &'static str,
    headers: &HeaderMap,
) -> Response {
    let total = bytes.len() as u64;
    let common = [
        (header::CONTENT_TYPE, content_type),
        (header::CACHE_CONTROL, SEGMENT_CACHE),
        (header::ACCEPT_RANGES, "bytes"),
    ];
    // A peer transfer can resume through HTTP at any byte offset. Returning
    // the whole TS instead of the requested tail wastes/discards peer bytes
    // and can poison a mixed transfer. Cache the complete immutable segment
    // once, but serve exactly the requested range on both live aliases.
    match super::media::parse_range(headers.get(header::RANGE), total) {
        super::media::ByteRange::Full => (common, bytes.to_vec()).into_response(),
        super::media::ByteRange::Partial(start, end) => (
            axum::http::StatusCode::PARTIAL_CONTENT,
            common,
            [(
                header::CONTENT_RANGE,
                format!("bytes {start}-{end}/{total}"),
            )],
            bytes[usize::try_from(start).expect("range bounded by the in-memory segment")
                ..=usize::try_from(end).expect("range bounded by the in-memory segment")]
                .to_vec(),
        )
            .into_response(),
        super::media::ByteRange::Unsatisfiable => (
            axum::http::StatusCode::RANGE_NOT_SATISFIABLE,
            common,
            [(header::CONTENT_RANGE, format!("bytes */{total}"))],
        )
            .into_response(),
    }
}

/// Fetches one segment's byte range from the origin into the store, coalescing
/// concurrent first-plays of the same segment. Returns the cache file name.
async fn fetch_and_cache_segment(
    state: &AppState,
    media_id: i64,
    origin: &str,
    start: u64,
    len: u64,
) -> Result<String, ApiError> {
    if hls_disabled(state).await? {
        return Err(ApiError::NotFound);
    }
    let start_i = i64::try_from(start).map_err(|_| ApiError::NotFound)?;
    let len_i = i64::try_from(len).map_err(|_| ApiError::NotFound)?;
    let key = format!("{origin}#{start}-{len}");

    // Single-flight: if another request is already fetching this exact segment,
    // wait briefly for it to publish rather than hit the origin a second time.
    let guard = SegGuard::begin(&key);
    if guard.is_none() {
        for _ in 0..80 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Some(hit) =
                media::hls_segment_lookup(&state.pool, origin, start_i, len_i).await?
            {
                return Ok(hit.cache_file);
            }
            if !SegGuard::running(&key) {
                break; // the winner finished (or died) without publishing
            }
        }
    }
    // Re-check: the winner may have just published while we waited or raced.
    if let Some(hit) = media::hls_segment_lookup(&state.pool, origin, start_i, len_i).await? {
        return Ok(hit.cache_file);
    }

    let permit = super::remote_cache_store::admit(state, len).await?;
    // Scratch under the media root (same filesystem → the store moves it in by
    // rename); the range streams to disk, constant memory.
    let scratch_root = state.config.media_dir.join("tmp");
    tokio::fs::create_dir_all(&scratch_root)
        .await
        .map_err(|e| ApiError::Internal(Box::new(e)))?;
    let tmp = tempfile::Builder::new()
        .prefix("hls-")
        .tempfile_in(&scratch_root)
        .map_err(|e| ApiError::Internal(Box::new(e)))?;
    let tmp_path = tmp.path().to_path_buf();
    let written = if let Some(written) =
        crate::video_mirrors::source::range_to_file(state, media_id, origin, &tmp_path, start, len)
            .await?
    {
        written
    } else {
        state
            .federation
            .fetch_range_to_file(origin, &tmp_path, start, len)
            .await
            .map_err(|error| {
                tracing::warn!(%error, origin, start, len, "HLS segment origin fetch failed");
                ApiError::NotFound
            })?
    };

    // A retired key must never be recreated while its cleanup is in flight.
    // The database still coalesces by origin/range, not by this private nonce.
    if written != len {
        return Err(ApiError::NotFound);
    }
    let cache_file = super::remote_cache_store::key("hls", &segment_hash(origin, start, len));
    let bytes = i64::try_from(written).unwrap_or(i64::MAX);
    super::remote_cache_store::store(
        state,
        super::remote_cache_store::Range {
            media: media_id,
            origin: origin.to_owned(),
            start: start_i,
            len: len_i,
            key: cache_file,
            bytes,
        },
        tmp,
        permit,
        guard,
    )
    .await
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn hls_disabled(state: &AppState) -> Result<bool, ApiError> {
    Ok(state
        .settings_cache
        .get(&state.pool)
        .await?
        .remote_video_max_mb
        <= 0)
}

/// What this proxy needs to know about an attachment before serving any part
/// of its stream: where the origin playlist tree is rooted (the SSRF fence),
/// and whether it is a live broadcast (which changes the caching rules for
/// every layer below).
pub(super) struct Lane {
    pub(super) master_url: String,
    live: bool,
    permanent: bool,
    /// A live that is running right now. A broadcast that has not started, or
    /// that is over, has no playable playlist even when it still advertises a
    /// master URL.
    on_air: bool,
}

fn ensure_on_air(lane: &Lane) -> Result<(), ApiError> {
    if lane.live && !lane.on_air {
        Err(ApiError::NotFound)
    } else {
        Ok(())
    }
}

/// Origin fetch/single-flight waits can outlive suspension, Delete, replacement
/// or the end of a broadcast. Cached bytes never substitute for current policy.
async fn ensure_current(state: &AppState, media_id: i64, expected: &Lane) -> Result<(), ApiError> {
    let current = lane(state, media_id).await?;
    if current.master_url != expected.master_url || current.live != expected.live {
        return Err(ApiError::NotFound);
    }
    ensure_on_air(&current)
}

async fn lane(state: &AppState, media_id: i64) -> Result<Lane, ApiError> {
    if media::public_access_blocked(&state.pool, media_id).await? {
        return Err(ApiError::NotFound);
    }
    let item = media::find_by_ids(&state.pool, &[media_id])
        .await?
        .into_iter()
        .next()
        .ok_or(ApiError::NotFound)?;
    Ok(Lane {
        master_url: item.hls_master_url.ok_or(ApiError::NotFound)?,
        live: item.live_state.is_some(),
        permanent: item.live_permanent,
        on_air: item.live_state.as_deref() == Some("live"),
    })
}

/// Re-reads the lane after a live-state refresh may have moved it.
async fn lane_reload(state: &AppState, media_id: i64) -> Result<Lane, ApiError> {
    lane(state, media_id).await
}

/// The directory URL of a playlist — its master's siblings (media playlists,
/// segments, init) all live here. The SSRF fence for proxied child URLs.
fn dir_prefix(url: &str) -> String {
    url::Url::parse(url)
        .and_then(|url| url.join("."))
        .map_or_else(|_| String::new(), |url| url.to_string())
}

/// Decodes a proxied child URL and enforces it stays under the video's own HLS
/// directory on the origin — a client can only ask for files beneath the master
/// playlist's directory, never an arbitrary URL (SSRF/open-proxy fence).
fn decode_child(b64: &str, prefix: &str) -> Option<String> {
    let bytes = B64.decode(b64.as_bytes()).ok()?;
    let raw = String::from_utf8(bytes).ok()?;
    let url = url::Url::parse(&raw).ok()?.to_string();
    (!prefix.is_empty() && plamenu_federation::is_federation_url(&url) && url.starts_with(prefix))
        .then_some(url)
}

/// Native publishers keep their fMP4 renditions outside the playlist directory.
/// Permit only exact, current signed rendition URLs on the master's origin;
/// sharing a hostname is not permission to proxy arbitrary sibling files.
async fn decode_rendition(
    state: &AppState,
    media_id: i64,
    encoded: &str,
    master: &str,
) -> Result<String, ApiError> {
    if let Some(url) = decode_child(encoded, &dir_prefix(master)) {
        return Ok(url);
    }
    let raw = String::from_utf8(
        B64.decode(encoded.as_bytes())
            .map_err(|_| ApiError::NotFound)?,
    )
    .map_err(|_| ApiError::NotFound)?;
    let child = url::Url::parse(&raw).map_err(|_| ApiError::NotFound)?;
    let master = url::Url::parse(master).map_err(|_| ApiError::NotFound)?;
    if !plamenu_federation::is_federation_url(child.as_str())
        || child.origin() != master.origin()
        || child.as_str() != raw
    {
        return Err(ApiError::NotFound);
    }
    let known = media::renditions_for(&state.pool, &[media_id])
        .await?
        .remove(&media_id)
        .unwrap_or_default();
    if known.iter().any(|rendition| rendition.origin_url == raw) {
        Ok(raw)
    } else {
        Err(ApiError::NotFound)
    }
}

fn pl_url(media_id: i64, abs: &str) -> String {
    format!("/media/hls/{media_id}/pl?u={}", B64.encode(abs.as_bytes()))
}

fn caption_url(media_id: i64, origin: &str, parent: &str) -> String {
    format!(
        "/media/hls/{media_id}/caption.vtt?u={}&p={}",
        B64.encode(origin.as_bytes()),
        B64.encode(parent.as_bytes()),
    )
}

/// The proxied URL of a live playlist or segment.
///
/// Live children get their origin's file extension back on the end of the
/// *path*, where the VOD lane puts the origin in a query parameter. That is
/// not cosmetic: `FFmpeg`'s HLS demuxer — which the progressive gateway feeds
/// from these very URLs — refuses to open a segment whose URL does not end in
/// a recognised extension, and it is not alone in inferring the container from
/// the path. Base64url never produces a `.` or a `/`, so the last dot is
/// unambiguously ours.
fn live_child_url(media_id: i64, abs: &str) -> String {
    format!(
        "/media/hls/{media_id}/live/{}{}",
        B64.encode(abs.as_bytes()),
        origin_extension(abs)
    )
}

/// The origin file's extension, as a suffix to append (`.ts`, `.m3u8`, …).
/// Anything unrecognised is presented as MPEG-TS, which is what `PeerTube`
/// live segments are.
fn origin_extension(url: &str) -> &'static str {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    match path.rsplit('.').next() {
        Some(ext) if ext.eq_ignore_ascii_case("m3u8") => ".m3u8",
        Some(ext) if ext.eq_ignore_ascii_case("mp4") => ".mp4",
        Some(ext) if ext.eq_ignore_ascii_case("m4s") => ".m4s",
        Some(ext) if ext.eq_ignore_ascii_case("aac") => ".aac",
        Some(ext) if ext.eq_ignore_ascii_case("vtt") => ".vtt",
        _ => ".ts",
    }
}

fn seg_url(media_id: i64, abs: &str, range: Option<(u64, u64)>) -> String {
    let u = B64.encode(abs.as_bytes());
    match range {
        Some((s, l)) => format!("/media/hls/{media_id}/seg?u={u}&s={s}&l={l}"),
        None => format!("/media/hls/{media_id}/seg?u={u}"),
    }
}

/// Resolves an HLS URI line against the playlist's own URL: absolute URLs pass
/// through, bare filenames join the playlist's directory (`PeerTube`'s own rule).
fn resolve(base: Option<&url::Url>, uri: &str) -> Option<String> {
    if uri.starts_with("https://") || uri.starts_with("http://") {
        Some(uri.to_owned())
    } else {
        base?.join(uri).ok().map(String::from)
    }
}

/// Parses `LEN[@OFFSET]` (EXT-X-BYTERANGE); an omitted offset continues from
/// `default_start` (the byte after the previous sub-range). Returns (start, len).
fn parse_byterange(spec: &str, default_start: u64) -> (u64, u64) {
    let spec = spec.trim();
    match spec.split_once('@') {
        Some((len, off)) => (
            off.trim().parse().unwrap_or(default_start),
            len.trim().parse().unwrap_or(0),
        ),
        None => (default_start, spec.parse().unwrap_or(0)),
    }
}

/// One attribute value from an `#EXT-X-…` attribute list (quote-aware split, so
/// a comma inside `CODECS="a,b"` doesn't break parsing). Strips surrounding
/// quotes.
pub(super) fn attr(attrs: &str, name: &str) -> Option<String> {
    split_attrs(attrs).into_iter().find_map(|part| {
        let (k, v) = part.split_once('=')?;
        (k.trim() == name).then(|| v.trim().trim_matches('"').to_owned())
    })
}

/// Whether an HLS URI names a (nested) playlist rather than a media segment.
pub(super) fn is_m3u8(url: &str) -> bool {
    url.split(['?', '#'])
        .next()
        .unwrap_or(url)
        .rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("m3u8"))
}

/// Splits an HLS attribute list on commas that are not inside a quoted value.
fn split_attrs(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut in_quotes = false;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        match c {
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

/// A deterministic content-addressed cache name for a segment (fixed-seed
/// `DefaultHasher`, so concurrent racers agree on the file name).
fn segment_hash(origin: &str, start: u64, len: u64) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    origin.hash(&mut hasher);
    start.hash(&mut hasher);
    len.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "https://peer.example/static/streaming-playlists/hls/vid/master.m3u8";

    #[test]
    fn rewrites_master_variants_and_audio_group() {
        let body = "#EXTM3U\n#EXT-X-VERSION:7\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"Audio\",DEFAULT=YES,URI=\"vid-0-fragmented.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=1280x720,CODECS=\"avc1.64001f,mp4a.40.2\",AUDIO=\"audio\"\n\
            vid-720-fragmented.m3u8\n";
        let out = rewrite_playlist(body, MASTER, 42, false);
        // Stream + audio URIs are proxied; the stream-inf attributes are verbatim.
        assert!(out.contains("#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=1280x720,CODECS=\"avc1.64001f,mp4a.40.2\",AUDIO=\"audio\""));
        assert!(
            out.contains("/media/hls/42/pl?u="),
            "variant playlist proxied: {out}"
        );
        assert!(
            out.contains("URI=\"/media/hls/42/pl?u="),
            "audio group playlist proxied: {out}"
        );
        // The proxied audio URI decodes back to the origin file, under prefix.
        let u = extract_first(&out, "pl?u=");
        assert_eq!(
            decode_child(&u, &dir_prefix(MASTER)).as_deref(),
            Some("https://peer.example/static/streaming-playlists/hls/vid/vid-0-fragmented.m3u8")
        );
    }

    #[test]
    fn folds_byterange_into_segment_urls() {
        let body = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n\
            #EXT-X-MAP:URI=\"vid-720-fragmented.mp4\",BYTERANGE=\"1376@0\"\n\
            #EXTINF:4.000000,\n\
            #EXT-X-BYTERANGE:19987@1376\n\
            vid-720-fragmented.mp4\n\
            #EXTINF:1.000000,\n\
            #EXT-X-BYTERANGE:9147@21363\n\
            vid-720-fragmented.mp4\n\
            #EXT-X-ENDLIST\n";
        let media_url =
            "https://peer.example/static/streaming-playlists/hls/vid/vid-720-fragmented.m3u8";
        let out = rewrite_playlist(body, media_url, 7, false);
        // The init segment keeps its byte range, folded into the URL, no BYTERANGE attr.
        assert!(
            out.contains("#EXT-X-MAP:URI=\"/media/hls/7/seg?u="),
            "map proxied: {out}"
        );
        assert!(
            out.contains("&s=0&l=1376\""),
            "init byte range in the url: {out}"
        );
        assert!(
            !out.contains("#EXT-X-BYTERANGE"),
            "byterange folded away: {out}"
        );
        // Each segment becomes a distinct proxied URL carrying its range.
        assert!(
            out.contains("/media/hls/7/seg?u=") && out.contains("&s=1376&l=19987"),
            "seg1: {out}"
        );
        assert!(out.contains("&s=21363&l=9147"), "seg2: {out}");
        // EXTINF and ENDLIST are verbatim.
        assert!(out.contains("#EXTINF:4.000000,") && out.contains("#EXT-X-ENDLIST"));
    }

    #[test]
    fn ssrf_fence_rejects_out_of_prefix_urls() {
        let prefix = dir_prefix(MASTER);
        // A URL under the video's own HLS dir is allowed.
        let ok = B64
            .encode("https://peer.example/static/streaming-playlists/hls/vid/seg.mp4".as_bytes());
        assert!(decode_child(&ok, &prefix).is_some());
        // A sibling/other-path or other-host URL is refused.
        let evil = B64.encode("https://peer.example/etc/passwd".as_bytes());
        assert!(decode_child(&evil, &prefix).is_none());
        let other_host =
            B64.encode("https://evil.example/static/streaming-playlists/hls/vid/x.mp4".as_bytes());
        assert!(decode_child(&other_host, &prefix).is_none());
        // Non-base64 is refused.
        assert!(decode_child("!!!not base64!!!", &prefix).is_none());
    }

    fn extract_first(haystack: &str, needle: &str) -> String {
        let start = haystack.find(needle).unwrap() + needle.len();
        let rest = &haystack[start..];
        let end = rest.find(['"', '\n', '&']).unwrap_or(rest.len());
        rest[..end].to_owned()
    }
}
