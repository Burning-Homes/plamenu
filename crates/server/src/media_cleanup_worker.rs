//! Durable media-file cleanup worker.
//!
//! Drains the `media_cleanup_jobs` queue: each job names a stored file that a
//! status/account deletion orphaned (its database row is already gone), and the
//! worker removes the file from the [`MediaStore`](crate::storage::MediaStore).
//! The queue is leased (see `docs/QUEUES.md`), so a crash — or a transient store
//! error — simply lets the job become due again and the removal is retried; a job
//! that keeps failing retains its revoked key and backs off for a day.
//!
//! It also hosts the reconciliation sweep ([`reconcile`]) that catches files
//! orphaned by deletions that ran *before* this queue existed: it lists the store
//! and enqueues any key no database row references.

use std::collections::HashSet;

use plamenu_db::media_cleanup;
use tokio::task::JoinHandle;

use crate::AppState;

/// How many cleanup jobs to claim per wake-up.
const BATCH_SIZE: i64 = 100;
const IDLE_POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// Claims and processes one batch of due cleanup jobs; returns how many were
/// claimed (0 = the queue is currently drained).
pub async fn run_due(state: &AppState) -> u64 {
    let jobs = match media_cleanup::claim_due(&state.pool, BATCH_SIZE).await {
        Ok(jobs) => jobs,
        Err(error) => {
            tracing::error!(%error, "failed to claim media cleanup jobs");
            return 0;
        }
    };
    let claimed = jobs.len() as u64;
    // Successes complete in one statement after the batch; only failures stay
    // leased (and cost no statement at all).
    let mut done: Vec<i64> = Vec::with_capacity(jobs.len());
    let mut exhausted = Vec::new();
    for job in jobs {
        // A broken mount must not make deletion lose its revocation record.
        if job.exhausted() {
            tracing::warn!(
                file = %job.file_name,
                attempts = job.attempts,
                "deferring media cleanup for one day after repeated failures; key remains revoked"
            );
            exhausted.push(job.id);
            continue;
        }
        // The claim leased the job; delete the file, then complete it. A missing
        // file is not an error, so an already-gone key completes cleanly. A real
        // store error leaves the job leased so it retries after the lease expires.
        match state.media.delete(&job.file_name).await {
            Ok(()) => done.push(job.id),
            Err(error) => {
                tracing::warn!(
                    %error,
                    file = %job.file_name,
                    "media cleanup delete failed; will retry after the lease expires"
                );
            }
        }
    }
    if let Err(error) = plamenu_db::video_storage::complete_deleted(&state.pool, &done).await {
        tracing::error!(%error, "failed to complete media cleanup jobs");
    }
    if let Err(error) = media_cleanup::defer_exhausted(&state.pool, &exhausted).await {
        tracing::error!(%error, "failed to defer exhausted cleanup jobs; revocation and storage charges retained");
    }
    claimed
}

/// What a reconciliation sweep found.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Files present in the store.
    pub scanned: usize,
    /// Distinct keys still referenced by some database row.
    pub referenced: usize,
    /// Unreferenced stored or charged keys (a charge may outlive its file).
    pub orphans: usize,
    /// Orphans enqueued for deletion (0 in dry-run mode).
    pub enqueued: usize,
}

/// Reconciliation sweep: finds files in the store that no database row
/// references — the orphans left behind by deletions that ran before the cleanup
/// queue existed — and, when `apply` is set, enqueues them for durable deletion
/// through the same worker. Dry-run (`apply == false`) only counts them.
///
/// Safety: the referenced-key set is the exhaustive union of every file-name
/// column (see [`media_cleanup::referenced_keys`]), so a live file is never
/// mistaken for an orphan. The one residual race is a brand-new upload whose file
/// is written just before its database row is inserted; run this during low
/// upload activity, and note that `apply` only *enqueues* — the leased worker
/// still deletes asynchronously.
pub async fn reconcile(
    state: &AppState,
    apply: bool,
) -> Result<ReconcileReport, crate::error::ApiError> {
    let stored = state
        .media
        .list()
        .await
        .map_err(|error| crate::error::ApiError::Internal(Box::new(error)))?;
    // Read candidates BEFORE references. A new reservation commits together
    // with its source/output journal: reading charges after references could
    // mistake a newly admitted, still-unwritten file for an orphan.
    let charged = plamenu_db::video_storage::keys(&state.pool).await?;
    let referenced: HashSet<String> = media_cleanup::referenced_keys(&state.pool)
        .await?
        .into_iter()
        .collect();
    let candidates: HashSet<String> = stored.iter().chain(&charged).cloned().collect();
    let orphans: Vec<String> = candidates
        .into_iter()
        .filter(|key| !referenced.contains(key))
        .collect();
    let enqueued = if apply && !orphans.is_empty() {
        media_cleanup::enqueue_many(&state.pool, &orphans).await?;
        orphans.len()
    } else {
        0
    };
    Ok(ReconcileReport {
        scanned: stored.len(),
        referenced: referenced.len(),
        orphans: orphans.len(),
        enqueued,
    })
}

/// Keyset pages over the partial index of unmeasured references. Only a
/// file stat/open is needed, including for legacy gateway uploads or site icons.
async fn measure_page(
    state: &AppState,
    after: &str,
) -> Result<Option<String>, crate::error::ApiError> {
    let keys:Vec<String>=sqlx::query_scalar("SELECT file_key FROM storage_files WHERE bytes IS NULL AND file_key>$1 ORDER BY file_key LIMIT 32")
        .bind(after).fetch_all(&state.pool).await?;
    for key in &keys {
        let size = match state.media.open(key).await {
            Ok(file) => i64::try_from(file.len).unwrap_or(i64::MAX),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => {
                tracing::warn!(%error,"could not measure a legacy upload");
                continue;
            }
        };
        sqlx::query("SELECT storage_measure($1,$2)")
            .bind(key)
            .bind(size)
            .execute(&state.pool)
            .await?;
    }
    Ok(keys.last().cloned())
}

/// Runs the cleanup loop until the process exits.
#[must_use]
pub fn spawn(state: AppState) -> JoinHandle<()> {
    tokio::spawn(async move {
        tracing::info!("media cleanup worker started");
        let mut after = String::new();
        let mut next_measure = tokio::time::Instant::now();
        loop {
            if tokio::time::Instant::now() >= next_measure {
                match measure_page(&state, &after).await {
                    Ok(Some(last)) => after = last,
                    result => {
                        if let Err(error) = result {
                            tracing::warn!(%error,"storage size backfill deferred");
                        }
                        after.clear();
                        next_measure =
                            tokio::time::Instant::now() + std::time::Duration::from_secs(300);
                    }
                }
            }
            if Box::pin(run_due(&state)).await == 0
                && !crate::workers::pause(&state, IDLE_POLL).await
            {
                return;
            }
        }
    })
}
