//! Current post and video evidence for a slice of catalogue IDs. Loads are
//! read-only. Only candidates actually visited can invalidate stored evidence.
use std::collections::{HashMap, HashSet};

use plamenu_db::{discovery_store as db, status};
use time::OffsetDateTime;

use super::profiles::{ViewerPolicy, blocked_uris};
use crate::{
    AppState,
    discovery::{
        outbox,
        policy::{Access, Outcome, Use},
        store,
    },
    error::ApiError,
};

#[derive(Default)]
pub(crate) struct ObjectCandidates {
    entries: HashMap<i64, db::Entry>,
    authors: HashMap<String, db::Entry>,
    sources: HashMap<i64, db::Source>,
    blocked: HashSet<String>,
    hidden: HashSet<String>,
    pub(crate) videos: HashMap<i64, db::VideoDetails>,
    stored: HashMap<String, StoredStatus>,
}

struct StoredStatus {
    id: i64,
    public: bool,
    deleted: bool,
    visible: bool,
}

impl StoredStatus {
    async fn listable(
        &self,
        state: &AppState,
        entry: &db::Entry,
        owner: &str,
    ) -> Result<bool, ApiError> {
        if !self.public || self.deleted {
            if entry.kind == "post" {
                db::invalidate_owned_post(
                    &state.pool,
                    owner,
                    &entry.canonical_uri,
                    self.deleted,
                    "stored_post_restricted",
                )
                .await?;
            } else {
                db::invalidate_owned_video(
                    &state.pool,
                    owner,
                    &entry.canonical_uri,
                    self.deleted,
                    "stored_video_restricted",
                )
                .await?;
            }
            return Ok(false);
        }
        Ok(self.visible)
    }
}

impl ObjectCandidates {
    pub(crate) async fn load(
        state: &AppState,
        viewer: i64,
        ids: &[i64],
        kinds: &[&str],
    ) -> Result<Self, ApiError> {
        let entries = db::browse_candidates(&state.pool, viewer, ids, kinds).await?;
        let videos = if kinds.contains(&"video") {
            db::video_details_for(&state.pool, ids).await?
        } else {
            Vec::new()
        };
        if entries.is_empty() {
            // Card rendering may still need the channel's original host for a
            // search-only result. No actor or stored-status reads are needed.
            return Ok(Self {
                videos: videos.into_iter().map(|v| (v.entry_id, v)).collect(),
                ..Self::default()
            });
        }
        let mut source_ids: Vec<_> = entries.iter().map(|e| e.source_id).collect();
        source_ids.sort_unstable();
        source_ids.dedup();
        let sources = db::sources_by_ids(&state.pool, &source_ids).await?;
        let mut actors: Vec<_> = entries
            .iter()
            .filter(|e| e.kind == "post")
            .filter_map(|e| e.actor_uri.clone())
            .collect();
        actors.sort_unstable();
        actors.dedup();
        let authors = if actors.is_empty() {
            HashMap::new()
        } else {
            db::entries_for_uris(&state.pool, &actors).await?
        };
        let mut video_actors: Vec<_> = videos
            .iter()
            .flat_map(|d| [d.owner_uri.clone(), d.channel_uri.clone()])
            .collect();
        video_actors.sort_unstable();
        video_actors.dedup();
        let hidden = if video_actors.is_empty() {
            HashSet::new()
        } else {
            db::hidden_video_actors(&state.pool, viewer, &video_actors).await?
        };
        actors.extend(video_actors);
        actors.sort_unstable();
        actors.dedup();
        let blocked = blocked_uris(state, &actors).await?;
        let uris: Vec<_> = entries.iter().map(|e| e.canonical_uri.as_str()).collect();
        let known = status::find_by_uris(&state.pool, &uris).await?;
        let ids: Vec<_> = known.iter().map(|s| s.id).collect();
        let deleted = status::deleted_ids(&state.pool, &ids).await?;
        let public: Vec<_> = known
            .iter()
            .filter(|s| s.visibility == "public" && !deleted.contains(&s.id))
            .cloned()
            .collect();
        let visible: HashSet<_> =
            crate::entities::filter_viewable(&state.pool, &public, Some(viewer))
                .await?
                .into_iter()
                .map(|s| s.id)
                .collect();
        let stored = known
            .into_iter()
            .filter_map(|s| {
                Some((
                    s.uri?,
                    StoredStatus {
                        id: s.id,
                        public: s.visibility == "public",
                        deleted: deleted.contains(&s.id),
                        visible: visible.contains(&s.id),
                    },
                ))
            })
            .collect();
        Ok(Self {
            entries: entries.into_iter().map(|e| (e.id, e)).collect(),
            authors,
            sources: sources.into_iter().map(|s| (s.id, s)).collect(),
            blocked,
            hidden,
            videos: videos.into_iter().map(|d| (d.entry_id, d)).collect(),
            stored,
        })
    }

    pub(crate) async fn one(
        state: &AppState,
        viewer: i64,
        id: i64,
        kind: &str,
        usage: Use,
    ) -> Result<Option<db::Entry>, ApiError> {
        let mut batch = Self::load(state, viewer, &[id], &[kind]).await?;
        if batch.entries.is_empty() {
            return Ok(None);
        }
        let policy = ViewerPolicy::load(state, viewer).await?;
        batch.eligible(state, &policy, id, usage).await
    }

    pub(crate) fn status_id(&self, uri: &str) -> Option<i64> {
        self.stored.get(uri).map(|s| s.id)
    }

    pub(crate) async fn eligible(
        &mut self,
        state: &AppState,
        policy: &ViewerPolicy,
        id: i64,
        usage: Use,
    ) -> Result<Option<db::Entry>, ApiError> {
        let Some(entry) = self.entries.get(&id) else {
            return Ok(None);
        };
        let Some(source) = self.sources.get(&entry.source_id) else {
            return Ok(None);
        };
        let allowed = |entry: &db::Entry, usage| -> Result<bool, plamenu_db::DbError> {
            Ok(store::evaluate_entry(
                &policy.settings,
                source,
                entry,
                usage,
                Access::Allowed,
                OffsetDateTime::now_utc(),
            )?
            .outcome
                == Outcome::Allow)
        };
        let hidden_domain = |uri: &str| {
            crate::instance_policy::domain_from_url(uri)
                .is_some_and(|d| policy.hidden_domains.contains(&d))
        };
        let owner = if entry.kind == "post" {
            let Some(uri) = entry.actor_uri.as_deref() else {
                return Ok(None);
            };
            let Some(author) = self
                .authors
                .get(uri)
                .filter(|a| outbox::author_allows(a, &policy.settings))
            else {
                return Ok(None);
            };
            if self.blocked.contains(uri) {
                db::invalidate_entry(
                    &state.pool,
                    uri,
                    db::Invalidation::Denied,
                    "local_moderation",
                )
                .await?;
                self.authors.remove(uri);
                return Ok(None);
            }
            if hidden_domain(uri)
                || author.source_id != source.id
                || !allowed(entry, Use::IndexPost)?
            {
                return Ok(None);
            }
            if usage == Use::Recommend {
                let mut current = entry.clone();
                current.discoverable.clone_from(&author.discoverable);
                if !allowed(&current, Use::Recommend)? {
                    return Ok(None);
                }
            }
            uri
        } else {
            let Some(details) = self.videos.get(&id) else {
                return Ok(None);
            };
            if !allowed(entry, Use::IndexVideo)?
                || (usage == Use::Recommend && !allowed(entry, Use::Recommend)?)
            {
                return Ok(None);
            }
            for uri in [&details.owner_uri, &details.channel_uri] {
                if hidden_domain(uri) || self.hidden.contains(uri) {
                    return Ok(None);
                }
                if self.blocked.contains(uri) {
                    db::invalidate_entry(
                        &state.pool,
                        &entry.canonical_uri,
                        db::Invalidation::Denied,
                        "local_moderation",
                    )
                    .await?;
                    return Ok(None);
                }
            }
            &details.owner_uri
        };
        if let Some(known) = self.stored.get(&entry.canonical_uri)
            && !known.listable(state, entry, owner).await?
        {
            return Ok(None);
        }
        Ok(Some(entry.clone()))
    }
}

/// Profile labels and recommended channels have stricter consent rules than
/// search hits. Check them again for the displayed entries, then render in memory.
#[derive(Default)]
pub(crate) struct CardEvidence {
    pub(crate) author_names: HashMap<String, String>,
    pub(crate) videos: HashMap<i64, db::VideoDetails>,
    pub(crate) recommended: HashSet<i64>,
}

impl CardEvidence {
    pub(crate) async fn load(
        state: &AppState,
        viewer: i64,
        entries: &[db::Entry],
    ) -> Result<Self, ApiError> {
        let mut uris: Vec<_> = entries
            .iter()
            .filter(|e| e.kind == "post")
            .filter_map(|e| e.actor_uri.clone())
            .collect();
        let ids: Vec<_> = entries
            .iter()
            .filter(|e| e.kind == "video")
            .map(|e| e.id)
            .collect();
        let mut cards = Self::default();
        if uris.is_empty() && ids.is_empty() {
            return Ok(cards);
        }
        let policy = ViewerPolicy::load(state, viewer).await?;
        if !uris.is_empty() {
            uris.sort_unstable();
            uris.dedup();
            let mut authors = db::entries_for_uris(&state.pool, &uris).await?;
            let source_ids: Vec<_> = authors.values().map(|e| e.source_id).collect();
            let sources: HashMap<_, _> = db::sources_by_ids(&state.pool, &source_ids)
                .await?
                .into_iter()
                .map(|s| (s.id, s))
                .collect();
            let blocked = blocked_uris(state, &uris).await?;
            for uri in uris {
                let Some(author) = authors.remove(&uri) else {
                    continue;
                };
                let Some(source) = sources.get(&author.source_id) else {
                    continue;
                };
                let access = if blocked.contains(&uri) {
                    Access::InstanceBlocked
                } else {
                    Access::Allowed
                };
                if let Some(name) = crate::discovery::profiles::listable(
                    state,
                    author,
                    source,
                    &policy.settings,
                    access,
                )
                .await?
                .and_then(|e| e.title)
                {
                    cards.author_names.insert(uri, name);
                }
            }
        }
        if !ids.is_empty() {
            let mut batch = ObjectCandidates::load(state, viewer, &ids, &["video"]).await?;
            for id in ids {
                if batch
                    .eligible(state, &policy, id, Use::Recommend)
                    .await?
                    .is_some()
                {
                    cards.recommended.insert(id);
                }
            }
            cards.videos = batch.videos;
        }
        Ok(cards)
    }
}
