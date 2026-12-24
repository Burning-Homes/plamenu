//! Resolve names to stable, viewer-scoped references once, before saving
//! or building navigation links. SQL read predicates recheck membership.
use super::{Locale, WebUser};
use crate::{
    AppState,
    error::ApiError,
    search::{Key, Problem, Query, Scope},
};

#[derive(Default)]
pub(super) struct Pickers {
    categories: Option<Vec<(String, String)>>,
    licences: Option<Vec<(String, String)>>,
    areas: Vec<(String, String)>,
    feeds: Vec<(String, String)>,
    folders: Vec<(String, String)>,
    collections: Vec<(String, String)>,
    actors: Vec<(i64, String, bool)>,
    local: Vec<String>,
    duplicate_ids: std::collections::HashSet<String>,
}

fn actor_key(key: Key) -> bool {
    matches!(
        key,
        Key::From | Key::Group | Key::Channel | Key::Owner | Key::Mentions
    )
}

impl Pickers {
    pub async fn load(
        state: &AppState,
        user: Option<&WebUser>,
        q: &Query,
    ) -> Result<Self, ApiError> {
        let Some(user) = user else {
            return Ok(Self::default());
        };
        let scope = q.scope;
        let id = user.current.account.id;
        let mut out = Self {
            local: vec![
                state.config.domain.clone(),
                state.config.account_domain.clone(),
            ],
            ..Self::default()
        };
        if scope == Scope::Settings {
            out.areas = super::settings::areas(user, q.kind());
            return Ok(out);
        }
        if scope == Scope::Videos {
            out.categories = Some(
                (1..=crate::video_metadata::CATEGORIES.len())
                    .map(|id| {
                        (
                            id.to_string(),
                            user.locale.plain(&format!("videos-category-{id}")),
                        )
                    })
                    .collect(),
            );
            out.licences = Some(
                crate::video_metadata::LICENCES
                    .iter()
                    .enumerate()
                    .map(|(n, title)| {
                        let title = if n == 8 {
                            user.locale.plain("videos-all-rights-reserved")
                        } else {
                            (*title).to_owned()
                        };
                        ((n + 1).to_string(), title)
                    })
                    .collect(),
            );
        }
        out.load_actors(state, id, q).await?;
        if !scope.accepts(Key::Collection) {
            return Ok(out);
        }
        let rows:Vec<(String,String,String)>=sqlx::query_as(
            "WITH options AS (SELECT 'feed' AS category,id::text AS key,title AS name FROM lists WHERE account_id=$1 AND $2
            UNION ALL SELECT 'folder',id::text,name FROM bookmark_folders WHERE account_id=$1 AND $3
            UNION ALL SELECT 'collection','account:'||id,name FROM collections WHERE account_id=$1 AND $2
            UNION ALL SELECT 'collection','post:'||id,title FROM post_collections WHERE owner_id=$1 AND $3
            UNION ALL SELECT 'collection','music:'||id,name FROM music_collections WHERE owner_id=$1 AND $4
            UNION ALL SELECT 'collection','video:'||p.id,p.name FROM video_playlists p JOIN video_channels c ON c.account_id=p.channel_id
                JOIN accounts ch ON ch.id=p.channel_id
                WHERE p.deleted_at IS NULL AND $5 AND (c.owner_account_id=$1 OR
                  (p.visibility='public' AND NOT account_hidden($1,c.owner_account_id) AND NOT account_hidden($1,p.channel_id)
                  AND ch.deleted_at IS NULL AND (ch.portable OR instance_domain_allowed(ch.domain))
                  AND EXISTS(SELECT 1 FROM follows f WHERE f.account_id=$1 AND f.target_account_id=p.channel_id AND NOT f.pending)))
            )
            SELECT category,key,name FROM options
            ORDER BY (key=ANY($6::text[])) DESC, category,name,key LIMIT 501")
            .bind(id).bind(scope.accepts(Key::Feed)).bind(scope==Scope::Posts).bind(scope==Scope::Audio)
            .bind(scope==Scope::Videos)
            .bind([Key::Feed, Key::Folder, Key::Collection].into_iter().filter_map(|k|q.value(k).map(str::to_owned)).collect::<Vec<_>>())
            .fetch_all(&state.pool).await?;
        for (kind, key, name) in rows {
            match kind.as_str() {
                "feed" => out.feeds.push((key, name)),
                "folder" => out.folders.push((key, name)),
                _ => out.collections.push((key, name)),
            }
        }
        if let Some(key) = q.value(Key::Collection)
            && !out.collections.iter().any(|(id, _)| id == key)
            && let Some(name) =
                crate::search::collection_label(&state.pool, id, q.scope, key).await?
        {
            out.collections.push((key.to_owned(), name));
        }
        // Index any remaining name collisions once per menu. Rendering a
        // large list must not compare every option against every other one.
        for list in [&out.feeds, &out.folders, &out.collections] {
            let mut seen = std::collections::HashMap::new();
            for (id, name) in list {
                let family = id.split_once(':').map(|p| p.0);
                if let Some(previous) = seen.insert((family, name), id) {
                    out.duplicate_ids.insert(previous.to_owned());
                    out.duplicate_ids.insert(id.clone());
                }
            }
        }
        Ok(out)
    }

    async fn load_actors(&mut self, state: &AppState, id: i64, q: &Query) -> Result<(), ApiError> {
        let mut ids = Vec::new();
        let mut names = Vec::new();
        for r in q
            .rules
            .iter()
            .filter(|r| actor_key(r.key) && r.value != "me")
        {
            if let Some(id) = r
                .value
                .strip_prefix("id:")
                .and_then(|v| v.parse::<i64>().ok())
            {
                ids.push(id);
            } else {
                names.push(
                    r.value
                        .trim_start_matches(['@', '!'])
                        .split('@')
                        .next()
                        .unwrap_or_default()
                        .to_lowercase(),
                );
            }
        }
        if !ids.is_empty() || !names.is_empty() {
            self.actors=sqlx::query_as("SELECT a.id,a.username||CASE WHEN a.domain IS NULL OR a.portable THEN '' ELSE '@'||a.domain END,
               coalesce(a.actor_type='Group',false) FROM accounts a WHERE (a.id=ANY($1) OR lower(a.username)=ANY($2))
               AND a.deleted_at IS NULL AND a.suspended_at IS NULL AND NOT a.is_internal AND a.handle_state NOT IN ('invalidated','disputed')
               AND NOT account_hidden($3,a.id) AND (a.portable OR instance_domain_allowed(a.domain))
               AND NOT EXISTS(SELECT 1 FROM users u WHERE u.account_id=a.id AND (NOT u.approved OR u.confirmed_at IS NULL))
               ORDER BY (a.id=ANY($1)) DESC,(a.domain IS NULL) DESC,a.id DESC LIMIT 500")
              .bind(ids).bind(names).bind(id).fetch_all(&state.pool).await?;
        }
        Ok(())
    }

    pub fn label(&self, key: Key, value: &str) -> String {
        if actor_key(key)
            && let Some(id) = value
                .strip_prefix("id:")
                .and_then(|s| s.parse::<i64>().ok())
            && let Some((_, label, group)) = self.actors.iter().find(|(n, _, _)| *n == id)
        {
            return format!(
                "{}{label}",
                if *group && key != Key::Channel {
                    "!"
                } else {
                    "@"
                }
            );
        }
        value.into()
    }

    // Resolve unambiguous handles to stable IDs on save only. Plain-text
    // searches may still intentionally refer to both a user and a group.
    pub fn pin(&self, q: &mut Query) -> Result<(), Problem> {
        for rule in q
            .rules
            .iter_mut()
            .filter(|r| actor_key(r.key) && r.value != "me")
        {
            if rule.value.starts_with("id:") {
                continue;
            }
            let raw = rule.value.trim_start_matches(['@', '!']);
            let handle = raw
                .split_once('@')
                .filter(|(_, d)| self.local.iter().any(|local| local.eq_ignore_ascii_case(d)))
                .map_or(raw, |p| p.0);
            let mut matches = self.actors.iter().filter(|(_, name, group)| {
                name.eq_ignore_ascii_case(handle)
                    && (!(rule.key == Key::Group || rule.value.starts_with('!')) || *group)
                    && (rule.key != Key::Channel || *group)
            });
            let Some((id, _, _)) = matches.next() else {
                return Err(Problem::Reference);
            };
            if matches.next().is_some() {
                return Err(Problem::Reference);
            }
            rule.value = format!("id:{id}");
        }
        Ok(())
    }

    pub fn options(&self, k: Key) -> Option<&[(String, String)]> {
        match k {
            Key::Category => self.categories.as_deref(),
            Key::Licence => self.licences.as_deref(),
            Key::Area => Some(&self.areas),
            Key::Collection => Some(&self.collections),
            Key::Feed => Some(&self.feeds),
            Key::Folder => Some(&self.folders),
            _ => None,
        }
    }

    // A post collection can have the same name as an account collection.
    // Display its kind in Posts. Only append an ID when names still collide.
    pub fn option_label(&self, l: Locale, k: Key, id: &str, label: &str) -> String {
        let family = id.split_once(':').map(|p| p.0);
        let mut text = if k == Key::Collection && matches!(family, Some("account" | "post")) {
            let kind = if family == Some("account") {
                "search-kind-account-collection"
            } else {
                "search-kind-post-collection"
            };
            format!("{label} · {}", l.text(kind))
        } else {
            label.to_owned()
        };
        if matches!(k, Key::Feed | Key::Folder | Key::Collection) && self.duplicate_ids.contains(id)
        {
            text.push_str(" · #");
            text.push_str(id.split_once(':').map_or(id, |p| p.1));
        }
        text
    }

    pub fn resolve(&self, q: &mut Query, replay: bool) -> Result<(), Problem> {
        for rule in &mut q.rules {
            if actor_key(rule.key)
                && let Some(id) = rule.value.strip_prefix("id:")
                && !self
                    .actors
                    .iter()
                    .any(|(n, _, _)| id.parse::<i64>() == Ok(*n))
            {
                return Err(Problem::Reference);
            }
            let Some(items) = self.options(rule.key) else {
                continue;
            };
            if items.iter().any(|(id, _)| id == &rule.value) {
                continue;
            }
            // Saved references were resolved when the search was written.
            // A missing ID cannot become a fresh lookup by display name.
            if replay {
                return Err(Problem::Reference);
            }
            let name = rule.value.to_lowercase();
            let mut matches = items
                .iter()
                .filter(|(_, label)| label.to_lowercase() == name);
            let Some((id, _)) = matches.next() else {
                return Err(Problem::Reference);
            };
            if matches.next().is_some() {
                return Err(Problem::Reference);
            }
            rule.value.clone_from(id);
        }
        Ok(())
    }
}
