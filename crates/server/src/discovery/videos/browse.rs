use super::{AppState, db};
use crate::{
    discovery::{
        browse::{Cursor, Page},
        policy::Use,
    },
    error::ApiError,
};
use std::collections::HashMap;
use time::OffsetDateTime;

pub async fn eligible(
    state: &AppState,
    viewer: i64,
    id: i64,
    usage: Use,
) -> Result<Option<db::Entry>, ApiError> {
    let policy = crate::discovery::browse::ViewerPolicy::load(state, viewer).await?;
    let mut objects =
        crate::discovery::browse::ObjectCandidates::load(state, viewer, &[id], &["video"]).await?;
    objects.eligible(state, &policy, id, usage).await
}

pub async fn page(
    state: &AppState,
    viewer: i64,
    cursor: Option<Cursor>,
    source: Option<i64>,
    term: &str,
    channel: &str,
) -> Result<Page, ApiError> {
    let mut position = match cursor {
        Some(p) => p,
        None => Cursor {
            rotation: OffsetDateTime::now_utc().unix_timestamp() / 86400 + 1,
            watermark: db::browse_watermark(&state.pool).await?,
            ..Default::default()
        },
    };
    let candidates = db::catalogue_positions(
        &state.pool,
        viewer,
        position.watermark,
        position.ordinal,
        position.after,
        db::BrowseFilter {
            source,
            kind: "video",
            term,
            ..Default::default()
        },
        (
            position.rotation,
            position.source_order,
            position.creator_ordinal,
        ),
    )
    .await?;
    let full = candidates.len() == 200;
    let filters = crate::filters::compiled_filters(&state.pool, viewer).await?;
    let mut origins = HashMap::<String, usize>::new();
    let mut entries = Vec::new();
    let mut authors = std::collections::HashSet::new();
    let policy = crate::discovery::browse::ViewerPolicy::load(state, viewer).await?;
    let usage = if term.is_empty() {
        Use::Recommend
    } else {
        Use::IndexVideo
    };
    for chunk in candidates.chunks(64) {
        let ids: Vec<_> = chunk.iter().map(|c| c.id).collect();
        let mut batch =
            crate::discovery::browse::ObjectCandidates::load(state, viewer, &ids, &["video"])
                .await?;
        for candidate in chunk {
            if entries.len() == 20 || origins.get(&candidate.origin).copied().unwrap_or(0) == 4 {
                return Ok(Page {
                    entries,
                    next: Some(position),
                });
            }
            // Preserve the candidate for the next page instead of losing it to
            // deduplication. Stable author rounds put other authors first.
            if channel.is_empty()
                && term.is_empty()
                && candidate
                    .actor_uri
                    .as_ref()
                    .is_some_and(|a| authors.contains(a))
            {
                return Ok(Page {
                    entries,
                    next: Some(position),
                });
            }
            position.creator_ordinal = candidate.creator_ordinal;
            position.ordinal = candidate.ordinal;
            position.source_order = candidate.source_order;
            position.after = candidate.id;
            if !channel.is_empty()
                && batch
                    .videos
                    .get(&candidate.id)
                    .is_none_or(|d| d.channel_uri != channel)
            {
                continue;
            }
            if let Some(mut entry) = batch.eligible(state, &policy, candidate.id, usage).await?
                && {
                    let id = batch.status_id(&entry.canonical_uri);
                    crate::discovery::posts::apply_loaded_filters(
                        &filters, &mut entry, "public", id,
                    )?
                }
            {
                *origins.entry(candidate.origin.clone()).or_default() += 1;
                if let Some(actor) = &entry.actor_uri {
                    authors.insert(actor.clone());
                }
                entries.push(entry);
            }
        }
    }
    Ok(Page {
        entries,
        next: full.then_some(position),
    })
}
