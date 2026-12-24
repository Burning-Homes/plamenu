//! Viewer-scoped refresh handles for reply crawls and annual reports.
//! A restart can expire handles. It never loses or repeats a crawl.
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use plamenu_db::{block, status};
use serde_json::{Value, json};

use crate::{
    AppState,
    auth::{CurrentUser, generate_secret},
    entities::{can_view, filter_viewable},
    error::ApiError,
};

const LIFETIME: Duration = Duration::from_secs(3600);
const MAX_REFRESHES: usize = 2048;

struct Refresh {
    viewer: i64,
    root: i64,
    job: i64,
    initial: HashSet<i64>,
    finished: OnceLock<usize>,
}

#[derive(Default)]
pub(crate) struct Refreshes(Mutex<HashMap<String, (Instant, Arc<Refresh>)>>);

async fn job(state: &AppState, id: i64) -> Result<Option<i64>, ApiError> {
    Ok(
        sqlx::query_scalar!("SELECT id FROM reply_fetch_jobs WHERE status_id=$1", id)
            .fetch_optional(&state.pool)
            .await
            .map_err(plamenu_db::DbError::from)?,
    )
}

pub(super) async fn headers(
    state: &AppState,
    root: &status::Status,
    viewer: Option<i64>,
    initial: &[status::Status],
) -> Result<HeaderMap, ApiError> {
    let mut headers = HeaderMap::new();
    let Some(viewer) = viewer.filter(|_| {
        root.uri.is_some() && matches!(root.visibility.as_str(), "public" | "unlisted")
    }) else {
        return Ok(headers);
    };
    // Avoid holding arbitrarily large thread snapshots per polling handle.
    if initial.len() > 2048 {
        return Ok(headers);
    }
    let Some(job) = job(state, root.id).await? else {
        return Ok(headers);
    };
    let id = generate_secret();
    let refresh = Refresh {
        viewer,
        root: root.id,
        job,
        finished: OnceLock::new(),
        initial: initial.iter().map(|s| s.id).collect(),
    };
    crate::cache::bounded_ttl_insert(
        &mut state
            .refreshes
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        id.clone(),
        Arc::new(refresh),
        Instant::now(),
        LIFETIME,
        MAX_REFRESHES,
    );
    let value = format!("id=\"{id}\", retry=3, result_count=0");
    headers.insert(
        "mastodon-async-refresh",
        value.parse().expect("base64url identifier"),
    );
    Ok(headers)
}

pub(super) async fn show(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let viewer = current.account.id;
    if id.starts_with("annual-") {
        current.require_scope("read:accounts")?;
        let done = plamenu_db::annual_report::refreshed(&state.pool, viewer, &id)
            .await?
            .ok_or(ApiError::NotFound)?;
        return Ok(Json(
            json!({"async_refresh":{"id":id,"status": if done {"finished"} else {"running"},"result_count":usize::from(done)}}),
        ));
    }
    current.require_scope("read")?;
    let refresh = state
        .refreshes
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&id)
        .filter(|(at, r)| at.elapsed() < LIFETIME && r.viewer == viewer)
        .map(|(_, r)| r.clone())
        .ok_or(ApiError::NotFound)?;
    let root = status::find_by_id(&state.pool, refresh.root)
        .await?
        .ok_or(ApiError::NotFound)?;
    if !can_view(&state.pool, &root, Some(viewer)).await? {
        return Err(ApiError::NotFound);
    }
    if let Some(count) = refresh.finished.get() {
        return Ok(Json(
            json!({"async_refresh":{"id":id,"status":"finished","result_count":count}}),
        ));
    }
    let running = job(&state, root.id).await? == Some(refresh.job);
    // Only disclose new descendants this reader can see. A shared worker's
    // raw fetch count could include blocked accounts and inaccessible replies.
    let mut replies = status::descendants(&state.pool, root.id).await?;
    replies.retain(|s| !refresh.initial.contains(&s.id));
    let authors: Vec<_> = replies.iter().map(|s| s.account_id).collect();
    let hidden = block::hidden_authors(&state.pool, viewer, &authors).await?;
    replies.retain(|s| !hidden.contains(&s.account_id));
    let count = filter_viewable(&state.pool, &replies, Some(viewer))
        .await?
        .len();
    let count = if running {
        count
    } else {
        *refresh.finished.get_or_init(|| count)
    };
    Ok(Json(
        json!({"async_refresh":{"id":id,"status":if running{"running"}else{"finished"},"result_count":count}}),
    ))
}
