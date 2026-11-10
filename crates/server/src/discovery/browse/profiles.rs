//! Live profile eligibility for a bounded slice of a stable discovery journey.
use std::collections::{HashMap, HashSet};

use crate::{
    AppState,
    discovery::{policy::Access, profiles},
    filters::CompiledFilter,
};
use plamenu_db::{
    DbError, account::Account, account_domain_block, discovery_store as db, instance_policy,
};

pub(crate) struct ViewerPolicy {
    pub(super) settings: db::Settings,
    pub(super) hidden_domains: HashSet<String>,
}

impl ViewerPolicy {
    pub(crate) async fn load(state: &AppState, viewer: i64) -> Result<Self, DbError> {
        Ok(Self {
            settings: db::settings(&state.pool).await?,
            hidden_domains: account_domain_block::all_domains(&state.pool, viewer).await?,
        })
    }
}

pub(super) struct Candidates {
    entries: HashMap<i64, db::Entry>,
    sources: HashMap<i64, db::Source>,
    blocked: HashSet<String>,
    status_ids: HashMap<String, i64>,
}

impl Candidates {
    pub(super) async fn load(
        state: &AppState,
        viewer: i64,
        ids: &[i64],
        policy: &ViewerPolicy,
        filters: &[CompiledFilter],
    ) -> Result<Self, DbError> {
        let mut entries =
            db::browse_candidates(&state.pool, viewer, ids, &["profile", "community"]).await?;
        entries.retain(|entry| {
            !crate::instance_policy::domain_from_url(&entry.canonical_uri)
                .is_some_and(|d| policy.hidden_domains.contains(&d))
        });
        let uris: Vec<_> = entries.iter().map(|e| e.canonical_uri.clone()).collect();
        let mut source_ids: Vec<_> = entries.iter().map(|e| e.source_id).collect();
        source_ids.sort_unstable();
        source_ids.dedup();
        let sources = db::sources_by_ids(&state.pool, &source_ids).await?;
        let blocked = blocked_uris(state, &uris).await?;
        let status_ids = if crate::filters::matches_status_ids(filters) {
            db::catalogue_status_ids(&state.pool, &uris).await?
        } else {
            HashMap::new()
        };
        Ok(Self {
            entries: entries.into_iter().map(|e| (e.id, e)).collect(),
            sources: sources.into_iter().map(|s| (s.id, s)).collect(),
            blocked,
            status_ids,
        })
    }

    pub(super) async fn take(
        &mut self,
        state: &AppState,
        policy: &ViewerPolicy,
        id: i64,
    ) -> Result<Option<db::Entry>, DbError> {
        let Some(entry) = self.entries.remove(&id) else {
            return Ok(None);
        };
        let Some(source) = self.sources.get(&entry.source_id) else {
            return Ok(None);
        };
        let access = if self.blocked.contains(&entry.canonical_uri) {
            Access::InstanceBlocked
        } else {
            Access::Allowed
        };
        profiles::listable(state, entry, source, &policy.settings, access).await
    }

    pub(super) fn status_id(&self, uri: &str) -> Option<i64> {
        self.status_ids.get(uri).copied()
    }
}

pub(super) async fn blocked_uris(
    state: &AppState,
    uris: &[String],
) -> Result<HashSet<String>, DbError> {
    if uris.is_empty() {
        return Ok(HashSet::new());
    }
    let local = &state.config.domain;
    let mut authorities: Vec<_> = uris
        .iter()
        .filter_map(|uri| crate::instance_policy::domain_from_url(uri))
        .collect();
    authorities.sort_unstable();
    authorities.dedup();
    let normalized: Vec<_> = authorities
        .iter()
        .map(|d| crate::instance_policy::federation_domain(d))
        .collect();
    let listable =
        db::listable_source_domains(&state.pool, &authorities, &normalized, local).await?;
    let mut blocked: HashSet<_> = uris
        .iter()
        .filter(|uri| {
            crate::instance_policy::domain_from_url(uri).is_some_and(|d| !listable.contains(&d))
        })
        .cloned()
        .collect();

    let owners = db::profile_owners(&state.pool, uris).await?;
    let mut remote = Vec::new();
    for owner in owners {
        if owner.moderated {
            blocked.insert(owner.uri);
        } else if !Account::portable_uri_on(&owner.uri, local)
            && let Some(domain) = owner.domain
        {
            let domain = crate::instance_policy::federation_domain(&domain);
            if !domain.eq_ignore_ascii_case(local) {
                remote.push((owner.uri, domain));
            }
        }
    }
    let mut domains: Vec<_> = remote.iter().map(|(_, d)| d.clone()).collect();
    domains.sort_unstable();
    domains.dedup();
    let allowed = instance_policy::allowed_domains(&state.pool, &domains).await?;
    blocked.extend(
        remote
            .into_iter()
            .filter_map(|(uri, d)| (!allowed.contains(&d)).then_some(uri)),
    );
    Ok(blocked)
}
