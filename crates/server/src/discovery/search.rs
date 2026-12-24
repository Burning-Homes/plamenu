//! Read-only catalogue search: no implicit resolution or remote acquisition.
use super::policy::Use;
use crate::{AppState, error::ApiError};
use plamenu_db::discovery_store as db;

pub async fn search(
    state: &AppState,
    viewer: i64,
    term: &str,
    kind: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Vec<db::Entry>, ApiError> {
    if term.trim().is_empty() || term.len() > 512 || term.contains('\0') || limit < 1 {
        return Ok(Vec::new());
    }
    let limit = usize::try_from(limit.min(80)).expect("positive limit is bounded to 80");
    let kinds: &[&str] = match kind {
        None => &["profile", "community", "post", "video"],
        Some("accounts") => &["profile", "community"],
        Some("statuses") => &["post", "video"],
        Some(_) => return Ok(Vec::new()),
    };
    let candidates: Vec<(i64,String)>=sqlx::query_as(
        "SELECT e.id,e.kind FROM discovery_entries e JOIN discovery_sources s ON s.id=e.source_id
         LEFT JOIN discovery_actor_labels a ON a.uri=e.actor_uri
         WHERE e.kind=ANY($1) AND e.state='active' AND e.valid_until>now() AND s.enabled
         AND ($2='' OR e.canonical_uri=$2 OR to_tsvector('simple',coalesce(e.title,'') || ' ' || coalesce(e.summary,'')) @@ plainto_tsquery('simple',$2)
           OR a.username ILIKE '%' || $2 || '%'
           OR a.username || '@' || split_part(split_part(a.uri,'://',2),'/',1)=ltrim($2,'@!')
           OR EXISTS(SELECT 1 FROM discovery_topics t WHERE t.entry_id=e.id AND t.topic=lower(ltrim($2,'#'))))
         ORDER BY (e.canonical_uri=$2) DESC,e.id DESC LIMIT 200")
        .bind(kinds).bind(term).fetch_all(&state.pool).await.map_err(plamenu_db::DbError::from)?;
    eligible(state, viewer, &candidates, kinds, limit, offset).await
}

/// Recheck an ordered set of hints against the current viewer, source,
/// consent and moderation policy. Web and API retrieval order can differ.
pub(crate) async fn eligible(
    state: &AppState,
    viewer: i64,
    candidates: &[(i64, String)],
    kinds: &[&str],
    limit: usize,
    offset: i64,
) -> Result<Vec<db::Entry>, ApiError> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let filters = crate::filters::compiled_filters(&state.pool, viewer).await?;
    let mut results = Vec::new();
    let mut skipped = 0;
    let policy = super::browse::ViewerPolicy::load(state, viewer).await?;
    'page: for chunk in candidates.chunks(64) {
        let ids: Vec<_> = chunk.iter().map(|c| c.0).collect();
        let mut batch =
            super::browse::PageCandidates::load(state, viewer, &ids, kinds, &policy, &filters)
                .await?;
        for (id, kind) in chunk {
            let usage = if kind == "video" {
                Use::IndexVideo
            } else {
                Use::IndexPost
            };
            if let Some((mut entry, known)) = batch.take(state, &policy, *id, usage).await?
                && super::posts::apply_loaded_filters(&filters, &mut entry, "search", known)?
            {
                if skipped < offset {
                    skipped += 1;
                    continue;
                }
                results.push(entry);
                if results.len() >= limit {
                    break 'page;
                }
            }
        }
    }
    Ok(results)
}
