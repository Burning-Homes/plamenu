use plamenu_ap::acct::Acct;
use plamenu_db::account::Account;
use sqlx::PgConnection;
use std::time::{Duration, Instant};
use tokio::time::timeout;

use super::{Hit, Key, Plan, Query, Results, Scope, actors, cached, catalogue, posts};
use crate::{
    error::ApiError,
    routes::search::{self, AccountSearchOpts},
};

impl Query {
    pub(super) fn acct(&self) -> Option<Acct> {
        self.text
            .trim_start_matches(['@', '!'])
            .split_once('@')
            .and_then(|(name, host)| Acct::new(name, host).ok())
    }
    pub fn address(&self) -> bool {
        self.acct().is_some()
    }
    pub fn url(&self) -> bool {
        self.text.split_once("://").is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
        }) && !self.text.contains(char::is_whitespace)
    }

    pub fn remote_lookup(&self) -> bool {
        self.rules.is_empty() && (self.url() || self.address())
    }
}

impl Plan<'_> {
    /// A deliberate submit is the only path that may touch a remote server.
    /// Run this before taking any connection or a local search permit.
    async fn exact(&self, viewer: Option<&Account>) -> Result<Option<Vec<i64>>, ApiError> {
        let Some(acct) = self.q.acct() else {
            return Ok(None);
        };
        if !self.q.rules.is_empty()
            || self.page.after.is_some()
            || !matches!(
                self.q.scope,
                Scope::People | Scope::Groups | Scope::All | Scope::Videos
            )
        {
            return Ok(None);
        }
        let handle = if self.q.scope == Scope::Groups {
            format!("!{}", self.q.text.trim_start_matches(['!', '@']))
        } else {
            self.q.text.clone()
        };
        let accounts = search::search_accounts(
            self.state,
            viewer,
            &handle,
            AccountSearchOpts {
                limit: 1,
                offset: 0,
                resolve: viewer.is_some(),
                following: false,
            },
        )
        .await?;
        // A display address can contain a Unicode hostname. Compare
        // against the same IDNA form the resolver put in the database.
        let domain = acct.domain();
        let name = acct.username().to_lowercase();
        Ok(Some(
            accounts
                .into_iter()
                .filter(|a| {
                    a.username.to_lowercase() == name
                        && (a
                            .domain
                            .as_deref()
                            .is_some_and(|d| d.eq_ignore_ascii_case(domain))
                            || (a.has_local_account_on(&self.state.config.domain)
                                && self.state.config.is_local_domain(domain)))
                })
                .map(|a| a.id)
                .collect(),
        ))
    }

    async fn stored(
        &self,
        db: &mut PgConnection,
        exact: Option<&[i64]>,
        suggest: bool,
        hits: &mut Vec<Hit>,
    ) -> Result<bool, sqlx::Error> {
        let q = self.q;
        let mut limited = false;
        if q.value(Key::Source) == Some("discover") {
            return Ok(false);
        }
        if (matches!(q.scope, Scope::All | Scope::People | Scope::Groups) && self.preview("actors"))
            || (q.scope == Scope::Videos
                && q.kind().is_none_or(|k| k == "channel")
                && q.rules.iter().all(|r| {
                    matches!(
                        r.key,
                        Key::Kind | Key::Origin | Key::Server | Key::In | Key::Source
                    )
                })
                && matches!(q.sort.as_str(), "relevance" | "newest" | "oldest"))
        {
            hits.extend(actors::accounts(self, db, exact, suggest).await?);
        }
        if q.scope == Scope::Tags
            || (q.scope == Scope::All && self.preview("tags") && q.rules.is_empty())
        {
            hits.extend(actors::tags(self, db, suggest).await?);
        }
        if self.viewer.is_none() || suggest {
            return Ok(limited);
        }
        if q.scope == Scope::All && (q.address() || q.text.starts_with(['@', '!'])) {
            return Ok(limited);
        }
        if (matches!(q.scope, Scope::All | Scope::Posts | Scope::Events) && self.preview("posts"))
            || (q.scope == Scope::Videos && !matches!(q.kind(), Some("channel" | "video-playlist")))
            || (q.scope == Scope::Audio && q.kind().is_none_or(|k| k == "audio-post"))
        {
            let (items, capped) = posts::search(self, db).await?;
            hits.extend(items);
            limited = capped;
        }
        hits.extend(catalogue::search(self, db).await?);
        Ok(limited)
    }

    /// Aggregate timings only. Never log viewer IDs, words, filter values,
    /// saved IDs, full request URIs or the returned objects.
    pub async fn execute(
        &self,
        account: Option<&Account>,
        hits: Vec<Hit>,
        suggest: bool,
    ) -> Result<Results, ApiError> {
        let started = Instant::now();
        let result = self.retrieve(account, hits, suggest).await;
        tracing::debug!(target:"plamenu::search", scope=self.q.scope.key(), suggestion=suggest,
            words=!self.q.text.is_empty(), filtered=!self.q.rules.is_empty(), next=self.page.after.is_some(),
            elapsed_us=started.elapsed().as_micros(), failed=result.is_err(),
            partial=result.as_ref().is_ok_and(|r| r.partial),
            limited=result.as_ref().is_ok_and(|r| r.limited),
            "search retrieval");
        result
    }

    /// Fetch all local candidates on one connection. Discover uses its
    /// own batched access checks only after this transaction releases it.
    async fn local(
        &self,
        queued: Instant,
        exact: Option<&[i64]>,
        suggest: bool,
        hits: &mut Vec<Hit>,
    ) -> Result<(bool, Vec<cached::Candidate>), sqlx::Error> {
        let queued_us = queued.elapsed().as_micros();
        let wait = Instant::now();
        let mut tx = self.state.pool.begin().await?;
        tracing::debug!(target:"plamenu::search",scope=self.q.scope.key(), queue_us=queued_us,
                pool_begin_us=wait.elapsed().as_micros(), size=self.state.pool.size(),
                idle=self.state.pool.num_idle(), "search admission");
        // Large ranking expressions can otherwise spend more time in
        // PostgreSQL JIT compilation than in execution, even on a miss.
        // A reader waiting on a schema change cannot make progress.
        // Free the pool slot early, including after a browser disconnect.
        sqlx::query(
            "SELECT set_config('statement_timeout',$1,true), set_config('jit','off',true),
                        set_config('lock_timeout',$2,true)",
        )
        .bind(if suggest { "110ms" } else { "1500ms" })
        .bind(if suggest { "55ms" } else { "350ms" })
        .execute(&mut *tx)
        .await?;
        let limited = self.stored(&mut tx, exact, suggest, hits).await?;
        let cached_rows = if suggest {
            Vec::new()
        } else {
            cached::candidates(self, &mut tx).await?
        };
        tx.commit().await?;
        Ok((limited, cached_rows))
    }

    async fn retrieve(
        &self,
        account: Option<&Account>,
        mut hits: Vec<Hit>,
        suggest: bool,
    ) -> Result<Results, ApiError> {
        let q = self.q;
        if q.scope == Scope::Settings || (q.scope == Scope::All && q.is_empty()) {
            return Ok(Results::assemble(q, self.page, hits, false));
        }
        if !self.preview("settings") {
            hits.retain(|hit| hit.scope != Scope::Settings);
        }
        let mut partial = false;
        let exact = if suggest {
            None
        } else {
            match timeout(Duration::from_secs(8), self.exact(account)).await {
                Ok(Ok(ids)) => ids,
                Ok(Err(ApiError::NotFound)) => None,
                _ => {
                    partial = true;
                    None
                }
            }
        };
        let queued = Instant::now();
        let ms = if suggest { 15 } else { 160 };
        let Ok(Ok(_permit)) = timeout(
            Duration::from_millis(ms),
            self.state.search_capacity.acquire(),
        )
        .await
        else {
            tracing::debug!(target:"plamenu::search", scope=q.scope.key(), suggestion=suggest,
                queue_us=queued.elapsed().as_micros(), "search capacity reached");
            return Ok(Results::assemble(q, self.page, hits, true));
        };
        let mut limited = false;
        let time_budget = if suggest { 150 } else { 2200 };
        let local = self.local(queued, exact.as_deref(), suggest, &mut hits);
        let mut candidates = Vec::new();
        match timeout(Duration::from_millis(time_budget), local).await {
            Ok(Ok((cap, cached_rows))) => {
                limited = cap;
                candidates = cached_rows;
            }
            Ok(Err(err))
                if err
                    .as_database_error()
                    .is_some_and(|e| matches!(e.code().as_deref(), Some("57014" | "55P03"))) =>
            {
                partial = true;
            }
            Ok(Err(err)) => return Err(err.into()),
            Err(_) => partial = true,
        }
        if !candidates.is_empty()
            && let Some(viewer) = self.viewer
        {
            match timeout(
                Duration::from_millis(500),
                cached::eligible(self, viewer, candidates),
            )
            .await
            {
                Ok(Ok((entries, truncated))) => {
                    hits.extend(entries);
                    partial |= truncated;
                }
                _ => partial = true,
            }
        }
        hits.retain(|hit| self.preview(hit.scope.key()));
        if suggest {
            hits.sort_by(|a, b| a.point.cmp(&b.point));
            hits.truncate(5);
            return Ok(Results {
                best: hits,
                partial,
                ..Results::default()
            });
        }
        let mut results = Results::assemble(q, self.page, hits, partial);
        results.limited = limited;
        Ok(results)
    }
}
