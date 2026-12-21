//! The Postgres-backed delivery queue.
//!
//! Design (deliberately Redis-free): jobs are rows; a worker claims a due
//! batch with `FOR UPDATE SKIP LOCKED` — safe under concurrent workers —
//! and the claim itself leases the job by pushing `run_at` into the future,
//! so deliveries lost to a crash simply become due again.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::Value;
use sqlx::PgPool;
use sqlx::postgres::PgListener;

use crate::{DbError, id, reachability::Admission};

/// How long a claimed job stays invisible before a crashed worker's batch
/// becomes due again.
const LEASE_SECONDS: f64 = 300.0;

/// Give up on a delivery after this many attempts (~16h of backoff).
pub const MAX_ATTEMPTS: i32 = 8;

/// How long a cancellable job stays undue, so a retraction fired right after
/// the interaction (unboost chasing its boost) can [`cancel`] it in-queue
/// instead of racing it through delivery: receivers process inbox POSTs
/// concurrently (Mastodon's Sidekiq `ingress` queue has no per-sender
/// ordering), so once both activities are on the wire an `Undo` can be
/// processed before its `Announce` and the boost sticks remotely forever.
const CANCELLATION_GRACE_SECONDS: f64 = 1.0;

/// A peer may emit a `Follow` before its local relationship transaction has
/// committed. An immediate local `Accept` can then arrive while the peer still
/// has nothing to match it to and be discarded as a harmless-looking no-op.
/// Holding only relationship responses for this short grace closes that race
/// without delaying ordinary federation fan-out.
const RELATIONSHIP_RESPONSE_GRACE_SECONDS: f64 = 1.0;

/// The NOTIFY channel that wakes delivery workers when new work arrives.
pub const CHANNEL: &str = "plamenu_delivery";

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeliveryJob {
    pub id: i64,
    /// The local account whose key signs the delivery; `None` means the
    /// instance actor signs it (Mastodon's report anonymity for `Flag`).
    pub account_id: Option<i64>,
    pub inbox_url: String,
    pub activity: Value,
    pub synchronize_followers: bool,
    /// Attempts so far, including the one being made now.
    pub attempts: i32,
    pub expires_at: Option<time::OffsetDateTime>,
}

/// The lowercase HTTP host a delivery targets — the reachability key.
#[must_use]
pub fn inbox_host(inbox_url: &str) -> Option<String> {
    let url: url::Url = inbox_url.parse().ok()?;
    url.host_str()
        .map(|host| host.trim_end_matches('.').to_lowercase())
}

/// Use the transport URL parser on pre-upgrade inboxes as well. Only rows
/// predating this column use the partial index; malformed URLs cannot send.
pub async fn backfill_destination_hosts(pool: &PgPool) -> Result<(), DbError> {
    loop {
        let mut tx = pool.begin().await?;
        let rows = sqlx::query!(
            "SELECT id,inbox_url FROM delivery_jobs
            WHERE destination_host IS NULL ORDER BY id LIMIT 512 FOR UPDATE SKIP LOCKED"
        )
        .fetch_all(&mut *tx)
        .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let ids: Vec<_> = rows.iter().map(|r| r.id).collect();
        let hosts: Vec<_> = rows
            .iter()
            .map(|r| inbox_host(&r.inbox_url).unwrap_or_default())
            .collect();
        sqlx::query!(
            "UPDATE delivery_jobs j SET destination_host=v.host
            FROM unnest($1::bigint[],$2::text[]) v(id,host) WHERE j.id=v.id",
            &ids,
            &hosts
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }
}

/// Enqueues an activity for delivery, signed by `account_id`.
pub async fn enqueue<'e, E: sqlx::PgExecutor<'e>>(
    pool: E,
    account_id: i64,
    inbox_url: &str,
    activity: &Value,
) -> Result<i64, DbError> {
    enqueue_inner(pool, Some(account_id), inbox_url, activity, false, 0.0).await
}

/// Enqueues an `Accept(Follow)` or `Reject(Follow)` after a short commit grace
/// for the initiating peer's relationship row.
pub async fn enqueue_relationship_response<'e, E: sqlx::PgExecutor<'e>>(
    pool: E,
    account_id: i64,
    inbox_url: &str,
    activity: &Value,
) -> Result<i64, DbError> {
    enqueue_inner(
        pool,
        Some(account_id),
        inbox_url,
        activity,
        false,
        RELATIONSHIP_RESPONSE_GRACE_SECONDS,
    )
    .await
}

/// Enqueues a retractable interaction (`Like`/`Announce`/`EmojiReact`) held
/// back for [`CANCELLATION_GRACE_SECONDS`] so an immediate retraction can
/// [`cancel`] it before it ever leaves the queue.
pub async fn enqueue_cancellable<'e, E: sqlx::PgExecutor<'e>>(
    pool: E,
    account_id: i64,
    inbox_url: &str,
    activity: &Value,
) -> Result<i64, DbError> {
    enqueue_inner(
        pool,
        Some(account_id),
        inbox_url,
        activity,
        false,
        CANCELLATION_GRACE_SECONDS,
    )
    .await
}

/// Enqueues an activity for delivery with Mastodon's followers
/// synchronization header enabled. Used for followers-only status
/// distribution.
pub async fn enqueue_synchronized<'e, E: sqlx::PgExecutor<'e>>(
    pool: E,
    account_id: i64,
    inbox_url: &str,
    activity: &Value,
) -> Result<i64, DbError> {
    enqueue_inner(pool, Some(account_id), inbox_url, activity, true, 0.0).await
}

/// Enqueues an activity signed by the instance actor rather than a local
/// user — what `Flag` (federated reports) uses, so the reporting user stays
/// anonymous to the target's server.
pub async fn enqueue_from_instance(
    pool: &PgPool,
    inbox_url: &str,
    activity: &Value,
) -> Result<i64, DbError> {
    enqueue_inner(pool, None, inbox_url, activity, false, 0.0).await
}

/// Batched public update from the instance actor, used to distribute a newly
/// published verification key while the old key still signs deliveries.
pub async fn enqueue_many_from_instance<'e, E: sqlx::PgExecutor<'e>>(
    pool: E,
    inbox_urls: &[String],
    activity: &Value,
) -> Result<(), DbError> {
    enqueue_many_inner(pool, None, inbox_urls, activity, false, 0.0).await
}

/// Enqueues one activity for delivery to many inboxes in a single statement —
/// the fan-out path. Per-inbox [`enqueue`] calls made posting O(#inboxes)
/// database round trips (~350 ms at 1.5k shared inboxes); the batch is one.
pub async fn enqueue_many<'e, E: sqlx::PgExecutor<'e>>(
    pool: E,
    account_id: i64,
    inbox_urls: &[String],
    activity: &Value,
    synchronize_followers: bool,
) -> Result<(), DbError> {
    enqueue_many_inner(
        pool,
        Some(account_id),
        inbox_urls,
        activity,
        synchronize_followers,
        0.0,
    )
    .await
}

/// Batched [`enqueue_cancellable`]: the whole fan-out held back for
/// [`CANCELLATION_GRACE_SECONDS`] so an immediate retraction can
/// [`cancel_many`] it in-queue.
pub async fn enqueue_many_cancellable<'e, E: sqlx::PgExecutor<'e>>(
    pool: E,
    account_id: i64,
    inbox_urls: &[String],
    activity: &Value,
) -> Result<(), DbError> {
    enqueue_many_inner(
        pool,
        Some(account_id),
        inbox_urls,
        activity,
        false,
        CANCELLATION_GRACE_SECONDS,
    )
    .await
}

/// Batched [`enqueue_many`] within a caller-provided transaction, so the fan-out
/// commits atomically with a related state change. Self-destruct queues an
/// account's whole `Delete(Actor)` fan-out and marks it suspended together, so a
/// crash mid-broadcast rolls back with no partial prefix to re-enqueue and no
/// duplicate deliveries. The batch's `pg_notify` fires on commit.
pub async fn enqueue_many_tx<'e, E: sqlx::PgExecutor<'e>>(
    executor: E,
    account_id: i64,
    inbox_urls: &[String],
    activity: &Value,
) -> Result<(), DbError> {
    enqueue_many_inner(executor, Some(account_id), inbox_urls, activity, false, 0.0).await
}

/// [`enqueue_many_tx`] with Mastodon's followers-synchronization header, for the
/// followers-only status fan-out inside the status-creation transaction (QC
/// audit #18).
pub async fn enqueue_many_synchronized_tx<'e, E: sqlx::PgExecutor<'e>>(
    executor: E,
    account_id: i64,
    inbox_urls: &[String],
    activity: &Value,
) -> Result<(), DbError> {
    enqueue_many_inner(executor, Some(account_id), inbox_urls, activity, true, 0.0).await
}

/// Enqueues one activity signed by `account_id` within a caller-provided
/// transaction, so a delivery commits atomically with the durable domain write
/// that produced it — the transactional-outbox guarantee for status creation
/// and relationship mutations. Returns the job id. The
/// `pg_notify` wake-up fires only on commit.
pub async fn enqueue_tx<'e, E: sqlx::PgExecutor<'e>>(
    executor: E,
    account_id: i64,
    inbox_url: &str,
    activity: &Value,
) -> Result<i64, DbError> {
    enqueue_inner(executor, Some(account_id), inbox_url, activity, false, 0.0).await
}

/// [`enqueue_from_instance`] within a caller-provided transaction — the instance
/// actor signs, so the reporting user stays anonymous.
pub async fn enqueue_from_instance_tx<'e, E: sqlx::PgExecutor<'e>>(
    executor: E,
    inbox_url: &str,
    activity: &Value,
) -> Result<i64, DbError> {
    enqueue_inner(executor, None, inbox_url, activity, false, 0.0).await
}

pub struct PosterSnapshot<'a> {
    pub signer: i64,
    pub status: i64,
    pub revision: time::OffsetDateTime,
    pub session: &'a str,
}

/// Replace a short-lived viewer or poster report for this inbox. A new id fences
/// the previous worker's completion; an existing in-flight lease remains
/// in force until that worker finishes or its lease times out.
pub async fn enqueue_expiring(
    conn: &mut sqlx::PgConnection,
    inbox: &str,
    activity: &Value,
    key: &str,
    expires: time::OffsetDateTime,
    poster: Option<&PosterSnapshot<'_>>,
) -> Result<Option<bool>, DbError> {
    let result = sqlx::query_scalar!(r#"
        WITH queued AS (
            INSERT INTO delivery_jobs(id, inbox_url, activity, replacement_key, expires_at, account_id, poster_status_id, poster_revision, poster_session, destination_host)
            SELECT $1, $2, $3, $4, $5, $7, $8, $9, $10, $11
            WHERE $5 > now() AND NOT EXISTS (SELECT FROM host_reachability
                WHERE host = $11 AND (abandoned_at IS NOT NULL OR next_probe_at >= $5))
            ON CONFLICT (replacement_key) WHERE replacement_key IS NOT NULL DO UPDATE SET
                id=excluded.id, activity=excluded.activity, expires_at=excluded.expires_at,
                run_at=CASE WHEN delivery_jobs.lease_owner IS NULL THEN now() ELSE delivery_jobs.run_at END,
                poster_revision=excluded.poster_revision, poster_session=excluded.poster_session, attempts=0
            WHERE delivery_jobs.expires_at < excluded.expires_at
            RETURNING (xmax <> 0) AS replaced
        ) SELECT replaced AS "replaced!" FROM queued, LATERAL
            (SELECT pg_notify($6, replaced::text)) wake"#,
        id::next(), inbox, activity, key, expires, CHANNEL, poster.map(|p| p.signer), poster.map(|p| p.status), poster.map(|p| p.revision), poster.map(|p| p.session), inbox_host(inbox).unwrap_or_default())
        .fetch_optional(conn).await?;
    Ok(result)
}

/// Release a newer report inherited by a lease on an older revision.
pub async fn release_replacement(pool: &PgPool, owner: i64) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE delivery_jobs SET lease_owner=NULL, run_at=now()
        WHERE lease_owner=$1 AND id<>$1",
        owner
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Read-only counterpart to the maintenance worker's bounded delete.
pub async fn expired_count(pool: &PgPool) -> Result<i64, DbError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM delivery_jobs WHERE expires_at <= now()"#
    )
    .fetch_one(pool)
    .await?)
}

pub async fn prune_expired(pool: &PgPool) -> Result<u64, DbError> {
    Ok(sqlx::query!(
        "DELETE FROM delivery_jobs WHERE id IN (
        SELECT id FROM delivery_jobs WHERE expires_at <= now()
        ORDER BY expires_at LIMIT 512 FOR UPDATE SKIP LOCKED)"
    )
    .execute(pool)
    .await?
    .rows_affected())
}

/// Another job on the same host won the probe. Return this lease without
/// spending its retry budget. The host schedule controls its next wakeup.
pub async fn defer_to_host(pool: &PgPool, job_id: i64) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE delivery_jobs SET attempts=greatest(0,attempts-1),
        run_at=created_at, lease_owner=NULL WHERE id=$1",
        job_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// One row of [`enqueue_batch_tx`]: an activity, the inbox it goes to, and the
/// local account that signs it.
#[derive(Debug, Clone)]
pub struct QueuedDelivery {
    pub signer_account_id: i64,
    pub inbox_url: String,
    pub activity: Value,
}

/// Enqueues one *distinct* activity per row in a single statement — the
/// batched form for fan-outs where every payload (and possibly every signer)
/// differs: a severed follow's `Undo`/`Reject` embeds its own edge URI, a
/// `Move` replay's `Follow` is signed by each re-pointed follower (N+1
/// close-out). Job ids are minted in call order, so the deliveries
/// drain in the order the rows were pushed. One NOTIFY wakes the workers for
/// the whole batch.
pub async fn enqueue_batch_tx<'e, E: sqlx::PgExecutor<'e>>(
    executor: E,
    entries: &[QueuedDelivery],
) -> Result<(), DbError> {
    if entries.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = entries.iter().map(|_| id::next()).collect();
    let signers: Vec<i64> = entries.iter().map(|e| e.signer_account_id).collect();
    let inbox_urls: Vec<String> = entries.iter().map(|e| e.inbox_url.clone()).collect();
    let hosts: Vec<_> = inbox_urls
        .iter()
        .map(|u| inbox_host(u).unwrap_or_default())
        .collect();
    let activities: Vec<Value> = entries.iter().map(|e| e.activity.clone()).collect();
    sqlx::query_scalar!(
        r#"
        WITH inserted AS (
            INSERT INTO delivery_jobs
                (id, account_id, inbox_url, activity, synchronize_followers, run_at, destination_host)
            SELECT j.id, j.signer, j.inbox_url, j.activity, false, now(), j.host
            FROM unnest($1::bigint[], $2::bigint[], $3::text[], $4::jsonb[], $6::text[])
                AS j(id, signer, inbox_url, activity, host)
            RETURNING id
        ),
        notified AS (
            SELECT pg_notify($5, min(id)::text) FROM inserted
        )
        SELECT count(*) AS "count!" FROM inserted, notified
        "#,
        &ids,
        &signers,
        &inbox_urls,
        &activities,
        CHANNEL,
        &hosts,
    )
    .fetch_one(executor)
    .await?;
    Ok(())
}

async fn enqueue_many_inner<'e, E>(
    executor: E,
    account_id: Option<i64>,
    inbox_urls: &[String],
    activity: &Value,
    synchronize_followers: bool,
    delay_seconds: f64,
) -> Result<(), DbError>
where
    E: sqlx::PgExecutor<'e>,
{
    if inbox_urls.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = inbox_urls.iter().map(|_| id::next()).collect();
    let hosts: Vec<_> = inbox_urls
        .iter()
        .map(|u| inbox_host(u).unwrap_or_default())
        .collect();
    // One NOTIFY for the whole batch: workers treat it as a pure wake-up and
    // claim due jobs in batches, so per-row notifications add nothing.
    sqlx::query_scalar!(
        r#"
        WITH inserted AS (
            INSERT INTO delivery_jobs
                (id, account_id, inbox_url, activity, synchronize_followers, run_at, destination_host)
            SELECT j.id, $3, j.inbox_url, $4, $5, now() + make_interval(secs => $6), j.host
            FROM unnest($1::bigint[], $2::text[], $8::text[]) AS j(id, inbox_url, host)
            RETURNING id
        ),
        notified AS (
            SELECT pg_notify($7, min(id)::text) FROM inserted
        )
        SELECT count(*) AS "count!" FROM inserted, notified
        "#,
        &ids,
        inbox_urls,
        account_id,
        activity,
        synchronize_followers,
        delay_seconds,
        CHANNEL,
        &hosts,
    )
    .fetch_one(executor)
    .await?;
    Ok(())
}

async fn enqueue_inner<'e, E>(
    executor: E,
    account_id: Option<i64>,
    inbox_url: &str,
    activity: &Value,
    synchronize_followers: bool,
    delay_seconds: f64,
) -> Result<i64, DbError>
where
    E: sqlx::PgExecutor<'e>,
{
    let job_id = sqlx::query_scalar!(
        r#"
        WITH inserted AS (
            INSERT INTO delivery_jobs
                (id, account_id, inbox_url, activity, synchronize_followers, run_at, destination_host)
            VALUES ($1, $2, $3, $4, $5, now() + make_interval(secs => $6), $8)
            RETURNING id
        ),
        notified AS (
            SELECT pg_notify($7, id::text) FROM inserted
        )
        SELECT inserted.id AS "id!" FROM inserted, notified
        "#,
        id::next(),
        account_id,
        inbox_url,
        activity,
        synchronize_followers,
        delay_seconds,
        CHANNEL,
        inbox_host(inbox_url).unwrap_or_default(),
    )
    .fetch_one(executor)
    .await?;
    Ok(job_id)
}

/// Cancels any queued delivery of the activity with id `activity_uri` to
/// `inbox_url`, returning the cancelled job's attempt count. `Some(0)` means
/// it was never attempted — the remote cannot have seen the activity, so a
/// retraction of it need not be delivered at all. Removing a claimed or
/// retry-pending job is also what keeps a failed `Announce` from being
/// re-delivered *after* its `Undo`.
pub async fn cancel<'e, E: sqlx::PgExecutor<'e>>(
    pool: E,
    inbox_url: &str,
    activity_uri: &str,
) -> Result<Option<i32>, DbError> {
    let attempts = sqlx::query_scalar!(
        r#"
        DELETE FROM delivery_jobs
        WHERE inbox_url = $1 AND activity->>'id' = $2
        RETURNING attempts
        "#,
        inbox_url,
        activity_uri,
    )
    .fetch_all(pool)
    .await?;
    Ok(attempts.into_iter().max())
}

/// Batched [`cancel`]: removes any queued deliveries of `activity_uri` to the
/// given inboxes, returning each affected inbox with its cancelled job's
/// attempt count (the max, matching [`cancel`]). An inbox mapping to `0`
/// never had the activity attempted, so a retraction toward it can be
/// skipped entirely.
pub async fn cancel_many<'e, E: sqlx::PgExecutor<'e>>(
    pool: E,
    inbox_urls: &[String],
    activity_uri: &str,
) -> Result<HashMap<String, i32>, DbError> {
    let rows = sqlx::query!(
        r#"
        DELETE FROM delivery_jobs
        WHERE inbox_url = ANY($1) AND activity->>'id' = $2
        RETURNING inbox_url, attempts
        "#,
        inbox_urls,
        activity_uri,
    )
    .fetch_all(pool)
    .await?;
    let mut attempts: HashMap<String, i32> = HashMap::with_capacity(rows.len());
    for row in rows {
        attempts
            .entry(row.inbox_url)
            .and_modify(|max| *max = (*max).max(row.attempts))
            .or_insert(row.attempts);
    }
    Ok(attempts)
}

/// Whether a claimed job still exists — [`cancel`] may have deleted it
/// between the claim and the send, and a cancelled job must not go out.
pub async fn still_queued(pool: &PgPool, job_id: i64) -> Result<bool, DbError> {
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM delivery_jobs WHERE id = $1) AS "exists!""#,
        job_id,
    )
    .fetch_one(pool)
    .await?;
    Ok(exists)
}

/// Confirm authority for a queued poster immediately before transport:
/// deletion, an edit, an ended session, or a restart makes its snapshot stale.
pub async fn sendable(pool: &PgPool, job_id: i64) -> Result<bool, DbError> {
    Ok(admit_queued(pool, job_id, None).await?.is_some())
}

/// Check cancellation, expiry and poster authority before taking a host probe
/// lease. The target expression runs only for a surviving job, so stale jobs
/// cannot consume a probe. Without a host this is a read-only freshness check.
pub async fn admit_queued(
    pool: &PgPool,
    job_id: i64,
    host: Option<&str>,
) -> Result<Option<Admission>, DbError> {
    let decision = sqlx::query_scalar!(
        r#"SELECT CASE WHEN $2::text IS NULL THEN 'send'
                       ELSE admit_delivery($2, j.id) END AS "decision!"
        FROM delivery_jobs j WHERE j.id = $1
        AND (j.expires_at IS NULL OR j.expires_at > clock_timestamp())
        AND (j.poster_status_id IS NULL OR EXISTS (
            -- STUBFILTER: public_native_videos excludes deleted statuses.
            SELECT FROM public_native_videos p JOIN statuses s ON s.id=p.status_id
            JOIN native_live_sessions ls ON ls.media_id=p.media_id
            WHERE p.status_id=j.poster_status_id AND ls.session_id=j.poster_session
              AND ls.ended_at IS NULL AND s.updated_at=j.poster_revision
              AND s.visibility IN ('public','unlisted')))"#,
        job_id,
        host
    )
    .fetch_optional(pool)
    .await?;
    decision.as_deref().map(Admission::parse).transpose()
}

/// A dedicated LISTEN connection for delivery wake-ups. It lives outside the
/// pool because it holds its connection for the process lifetime.
pub async fn listener(pool: &PgPool) -> Result<PgListener, DbError> {
    let options = (*pool.connect_options()).clone();
    let dedicated = sqlx::pool::PoolOptions::new()
        .max_connections(1)
        .connect_lazy_with(options);
    let mut listener = PgListener::connect_with(&dedicated).await?;
    listener.listen(CHANNEL).await?;
    Ok(listener)
}

/// Claims up to `limit` due jobs, bumping their attempt counter and leasing
/// them for [`LEASE_SECONDS`].
pub async fn claim_due(pool: &PgPool, limit: i64) -> Result<Vec<DeliveryJob>, DbError> {
    let mut jobs = sqlx::query_as!(
        DeliveryJob,
        r#"
        WITH locked AS (
            SELECT id, run_at AS original_run_at
            FROM delivery_jobs
            WHERE run_at <= now() AND NOT EXISTS (SELECT FROM host_reachability h
                WHERE h.host=delivery_jobs.destination_host
                  AND h.abandoned_at IS NULL AND h.next_probe_at > now())
            ORDER BY run_at, id
            LIMIT $1
            FOR UPDATE SKIP LOCKED
        ),
        updated AS (
        UPDATE delivery_jobs SET
            attempts = attempts + 1,
            lease_owner = CASE WHEN replacement_key IS NOT NULL THEN delivery_jobs.id END,
            run_at = now() + make_interval(secs => $2)
        FROM locked
        WHERE delivery_jobs.id = locked.id
        RETURNING delivery_jobs.id, account_id, inbox_url, activity,
                  synchronize_followers, attempts, expires_at, locked.original_run_at
        )
        SELECT id, account_id, inbox_url, activity, synchronize_followers, attempts, expires_at
        FROM updated
        ORDER BY original_run_at, id
        "#,
        limit,
        LEASE_SECONDS,
    )
    .fetch_all(pool)
    .await?;
    // A temporarily rolled-back producer may have written a live lease
    // without queue metadata after migration. Its wire expiry still applies.
    for job in &mut jobs {
        if job.expires_at.is_none()
            && job.account_id.is_none()
            && job.activity["type"] == "View"
            && job.activity["result"]["type"] == "InteractionCounter"
            && job.activity["result"]["interactionType"] == "WatchAction"
        {
            job.expires_at = job.activity["expires"].as_str().and_then(|value| {
                time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
                    .ok()
            });
        }
    }
    Ok(jobs)
}

/// How long until the oldest queued job becomes due. `None` means the queue is
/// empty, so the worker can wait solely on NOTIFY.
pub async fn next_due_delay(pool: &PgPool) -> Result<Option<Duration>, DbError> {
    let seconds = sqlx::query_scalar!(
        r#"SELECT extract(epoch FROM (CASE WHEN EXISTS (SELECT FROM host_reachability
               WHERE next_probe_at > now() AND abandoned_at IS NULL)
               THEN (SELECT min(eligible_at) FROM delivery_schedule)
               ELSE (SELECT min(run_at) FROM delivery_jobs) END - now()))::float8 AS "seconds?""#
    )
    .fetch_one(pool)
    .await?;
    Ok(seconds.map(|s| Duration::from_secs_f64(s.max(0.0))))
}

/// Removes a delivered (or permanently failed) job.
pub async fn complete(pool: &PgPool, job_id: i64) -> Result<(), DbError> {
    sqlx::query!("DELETE FROM delivery_jobs WHERE id = $1", job_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Completes a delivered job and records its host's success in one round trip.
/// The reset has the same no-insert and hourly-refresh rules as
/// [`crate::reachability::record_success`]. A statement error rolls both writes
/// back; callers that treat reachability errors as non-blocking must fall back
/// to the separate success and completion operations.
pub async fn complete_with_reachability_success(
    pool: &PgPool,
    job_id: i64,
    host: &str,
) -> Result<(), DbError> {
    sqlx::query!(
        r#"WITH completed AS (DELETE FROM delivery_jobs WHERE id = $1)
           SELECT delivery_succeeded($2, $1)"#,
        job_id,
        host,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Reschedules a failed job with exponential backoff.
pub async fn retry_later(pool: &PgPool, job_id: i64, attempts: i32) -> Result<(), DbError> {
    let delay = backoff_seconds(attempts);
    sqlx::query!(
        "UPDATE delivery_jobs SET run_at = now() + make_interval(secs => $2) WHERE id = $1",
        job_id,
        delay,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Reschedules a rate-limited job at the later of the remote's `Retry-After`
/// and the normal backoff — a 429 must never be retried sooner than the
/// remote asked. The delay is capped at 24h so a hostile header cannot park
/// a job forever.
pub async fn retry_no_sooner_than(
    pool: &PgPool,
    job_id: i64,
    attempts: i32,
    min_delay_seconds: f64,
) -> Result<(), DbError> {
    let delay = backoff_seconds(attempts)
        .max(min_delay_seconds)
        .min(86_400.0);
    sqlx::query!(
        "UPDATE delivery_jobs SET run_at = now() + make_interval(secs => $2) WHERE id = $1",
        job_id,
        delay,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// 60s, 4m, 16m, ~1h, ~4h, capped at 6h between attempts.
fn backoff_seconds(attempts: i32) -> f64 {
    let exp = u32::try_from(attempts.clamp(1, 9)).unwrap_or(1) - 1;
    f64::from((60u32 * 4u32.saturating_pow(exp)).min(21_600))
}

/// Number of jobs due right now — the queue's live backlog, ignoring
/// backed-off retries parked in the future (a dead peer must not read as
/// "under load" forever).
pub async fn due_count(pool: &PgPool) -> Result<u64, DbError> {
    let count = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM delivery_schedule WHERE eligible_at <= now()"#
    )
    .fetch_one(pool)
    .await?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// Number of jobs not yet delivered (diagnostics / tests).
pub async fn pending_count(pool: &PgPool) -> Result<u64, DbError> {
    let count = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM delivery_jobs"#)
        .fetch_one(pool)
        .await?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// One host's slice of the delivery queue, for the `federation queue inspect`
/// CLI: how many jobs are parked for it, the highest retry count among them,
/// and how many seconds until the soonest becomes due (negative once overdue).
pub struct QueueHost {
    pub host: String,
    pub jobs: i64,
    pub max_attempts: i32,
    pub next_due_seconds: Option<f64>,
}

/// Per-host breakdown of the delivery queue, worst backlog first — a read-only
/// diagnostic for the debug CLI. The host is the inbox URL's authority
/// (`https://host:port/path` → `host`); capped at `limit` rows.
pub async fn queue_by_host(pool: &PgPool, limit: i64) -> Result<Vec<QueueHost>, DbError> {
    let rows = sqlx::query_as!(
        QueueHost,
        r#"SELECT
              coalesce(destination_host, '') AS "host!",
              count(*) AS "jobs!",
              max(attempts) AS "max_attempts!",
              EXTRACT(EPOCH FROM min(s.eligible_at) - now())::float8 AS "next_due_seconds"
           FROM delivery_jobs JOIN delivery_schedule s USING (id)
           GROUP BY 1
           ORDER BY 2 DESC, 1
           LIMIT $1"#,
        limit,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Test hook: makes every job due now (so tests need not wait out leases).
pub async fn make_all_due(pool: &PgPool) -> Result<(), DbError> {
    sqlx::query!("UPDATE delivery_jobs SET run_at = now()")
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::account::{self, NewLocalAccount};

    async fn local_account(pool: &PgPool) -> i64 {
        account::create_local(
            pool,
            NewLocalAccount {
                username: "alice",
                display_name: "",
                note: "",
                public_key_pem: "pub",
            },
        )
        .await
        .unwrap()
        .id
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn old_and_new_jobs_share_the_canonical_destination(pool: PgPool) {
        use crate::reachability::Admission::{Probe, Wait};
        let raw = "https://BÜCHER.example.:8443/actor/inbox";
        let host = "xn--bcher-kva.example";
        sqlx::query("INSERT INTO delivery_jobs(id,inbox_url,activity) VALUES(1,$1,'{}')")
            .bind(raw)
            .execute(&pool)
            .await
            .unwrap();
        backfill_destination_hosts(&pool).await.unwrap();
        let new_id =
            enqueue_from_instance(&pool, "https://xn--bcher-kva.example/inbox", &json!({}))
                .await
                .unwrap();
        crate::reachability::record_failure(&pool, host, 9, "rate_limited", "429", Some(300))
            .await
            .unwrap();
        assert_eq!(queue_by_host(&pool, 5).await.unwrap()[0].jobs, 2);
        assert!(claim_due(&pool, 20).await.unwrap().is_empty());
        sqlx::query("UPDATE host_reachability SET next_probe_at=now()")
            .execute(&pool)
            .await
            .unwrap();
        // A missing job must not reserve the only available probe.
        assert!(admit_queued(&pool, 9, Some(host)).await.unwrap().is_none());
        let (first, second) = tokio::join!(
            admit_queued(&pool, 1, Some(host)),
            admit_queued(&pool, new_id, Some(host))
        );
        assert!(matches!(
            (first.unwrap(), second.unwrap()),
            (Some(Probe), Some(Wait)) | (Some(Wait), Some(Probe))
        ));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn replacement_waits_for_claimed_view_and_survives_its_completion(pool: PgPool) {
        let inbox = "https://video.example/inbox";
        let expires = time::OffsetDateTime::now_utc() + time::Duration::seconds(45);
        let old = json!({"type":"View","id":"old"});
        let latest = json!({"type":"View","id":"latest"});
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(
            enqueue_expiring(&mut conn, inbox, &old, "summary", expires, None)
                .await
                .unwrap(),
            Some(false)
        );
        let first = claim_due(&pool, 1).await.unwrap().pop().unwrap();
        for sec in 1..=15 {
            assert_eq!(
                enqueue_expiring(
                    &mut conn,
                    inbox,
                    &latest,
                    "summary",
                    expires + time::Duration::seconds(sec),
                    None
                )
                .await
                .unwrap(),
                Some(true)
            );
        }
        assert_eq!(pending_count(&pool).await.unwrap(), 1);
        assert!(claim_due(&pool, 1).await.unwrap().is_empty());
        assert!(
            enqueue_expiring(&mut conn, inbox, &old, "summary", expires, None)
                .await
                .unwrap()
                .is_none()
        );
        retry_later(&pool, first.id, 1).await.unwrap();
        complete_with_reachability_success(&pool, first.id, "video.example")
            .await
            .unwrap();
        release_replacement(&pool, first.id).await.unwrap();
        let next = claim_due(&pool, 1).await.unwrap().pop().unwrap();
        assert_ne!(next.id, first.id);
        assert_eq!(next.attempts, 1);
        assert_eq!(next.activity, latest);
        complete(&pool, next.id).await.unwrap();
        crate::reachability::record_failure(
            &pool,
            "video.example",
            7,
            "rate_limited",
            "429",
            Some(120),
        )
        .await
        .unwrap();
        assert_eq!(
            enqueue_expiring(&mut conn, inbox, &latest, "summary", expires, None)
                .await
                .unwrap(),
            None
        );
        enqueue_from_instance_tx(&mut *conn, inbox, &json!({"type":"View","id":"vod"}))
            .await
            .unwrap();
        assert_eq!(pending_count(&pool).await.unwrap(), 1);
        assert!(claim_due(&pool, 1).await.unwrap().is_empty());
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert!((backoff_seconds(1) - 60.0).abs() < f64::EPSILON);
        assert!((backoff_seconds(2) - 240.0).abs() < f64::EPSILON);
        assert!(backoff_seconds(3) > backoff_seconds(2));
        assert!((backoff_seconds(8) - 21_600.0).abs() < f64::EPSILON);
        assert!((backoff_seconds(100) - 21_600.0).abs() < f64::EPSILON);
    }

    #[sqlx::test]
    async fn enqueue_claim_complete_lifecycle(pool: PgPool) {
        let account_id = local_account(&pool).await;
        let activity = json!({"type": "Accept"});
        enqueue(&pool, account_id, "https://remote.example/inbox", &activity)
            .await
            .unwrap();
        assert_eq!(pending_count(&pool).await.unwrap(), 1);

        let jobs = claim_due(&pool, 10).await.unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].attempts, 1);
        assert_eq!(jobs[0].inbox_url, "https://remote.example/inbox");
        assert_eq!(jobs[0].activity, activity);

        // The claim leased the job: nothing else is due.
        assert!(claim_due(&pool, 10).await.unwrap().is_empty());

        complete(&pool, jobs[0].id).await.unwrap();
        assert_eq!(pending_count(&pool).await.unwrap(), 0);
    }

    #[sqlx::test]
    async fn enqueue_notifies_delivery_listener(pool: PgPool) {
        let mut listener = listener(&pool).await.unwrap();
        let account_id = local_account(&pool).await;
        let job_id = enqueue(
            &pool,
            account_id,
            "https://remote.example/inbox",
            &json!({"type": "Accept"}),
        )
        .await
        .unwrap();

        let message = tokio::time::timeout(Duration::from_secs(1), listener.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.channel(), CHANNEL);
        assert_eq!(message.payload(), job_id.to_string());
    }

    #[sqlx::test]
    async fn next_due_delay_tracks_empty_due_and_leased_jobs(pool: PgPool) {
        assert_eq!(next_due_delay(&pool).await.unwrap(), None);

        let account_id = local_account(&pool).await;
        enqueue(
            &pool,
            account_id,
            "https://remote.example/inbox",
            &json!({"type": "Accept"}),
        )
        .await
        .unwrap();
        assert!(
            next_due_delay(&pool).await.unwrap().unwrap() <= Duration::from_secs(1),
            "new jobs are due immediately"
        );

        let jobs = claim_due(&pool, 1).await.unwrap();
        assert_eq!(jobs.len(), 1);
        assert!(
            next_due_delay(&pool).await.unwrap().unwrap() > Duration::from_secs(250),
            "claimed jobs are hidden until the lease expires"
        );
    }

    #[sqlx::test]
    async fn retry_reschedules_and_lease_expiry_resurfaces(pool: PgPool) {
        let account_id = local_account(&pool).await;
        enqueue(
            &pool,
            account_id,
            "https://remote.example/inbox",
            &json!({}),
        )
        .await
        .unwrap();

        let jobs = claim_due(&pool, 10).await.unwrap();
        retry_later(&pool, jobs[0].id, jobs[0].attempts)
            .await
            .unwrap();
        // Backed off into the future…
        assert!(claim_due(&pool, 10).await.unwrap().is_empty());
        // …but still queued, and claimable once due again.
        assert_eq!(pending_count(&pool).await.unwrap(), 1);
        make_all_due(&pool).await.unwrap();
        let again = claim_due(&pool, 10).await.unwrap();
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].attempts, 2);
    }

    #[sqlx::test]
    async fn cancellable_jobs_wait_out_the_grace_and_cancel_in_queue(pool: PgPool) {
        let account_id = local_account(&pool).await;
        let activity = json!({"id": "https://plamenu.test/users/alice#likes/1", "type": "Like"});
        let job_id =
            enqueue_cancellable(&pool, account_id, "https://remote.example/inbox", &activity)
                .await
                .unwrap();

        // Not due during the grace, but visible and queued.
        assert!(claim_due(&pool, 10).await.unwrap().is_empty());
        assert!(still_queued(&pool, job_id).await.unwrap());

        // Cancelling reports it was never attempted and removes it.
        let attempts = cancel(
            &pool,
            "https://remote.example/inbox",
            "https://plamenu.test/users/alice#likes/1",
        )
        .await
        .unwrap();
        assert_eq!(attempts, Some(0));
        assert!(!still_queued(&pool, job_id).await.unwrap());
        assert_eq!(pending_count(&pool).await.unwrap(), 0);

        // Cancelling something no longer queued reports nothing.
        assert_eq!(
            cancel(
                &pool,
                "https://remote.example/inbox",
                "https://plamenu.test/users/alice#likes/1",
            )
            .await
            .unwrap(),
            None
        );
    }

    #[sqlx::test]
    async fn relationship_responses_wait_for_the_remote_commit(pool: PgPool) {
        let account_id = local_account(&pool).await;
        let job_id = enqueue_relationship_response(
            &pool,
            account_id,
            "https://remote.example/inbox",
            &json!({"type": "Accept", "object": {"type": "Follow"}}),
        )
        .await
        .unwrap();

        assert!(claim_due(&pool, 10).await.unwrap().is_empty());
        assert!(still_queued(&pool, job_id).await.unwrap());
        make_all_due(&pool).await.unwrap();
        assert_eq!(claim_due(&pool, 10).await.unwrap().len(), 1);
    }

    #[sqlx::test]
    async fn cancel_after_claim_reports_the_attempt(pool: PgPool) {
        let account_id = local_account(&pool).await;
        let activity = json!({"id": "https://plamenu.test/users/alice/statuses/9/activity"});
        enqueue(&pool, account_id, "https://remote.example/inbox", &activity)
            .await
            .unwrap();

        let jobs = claim_due(&pool, 10).await.unwrap();
        assert_eq!(jobs.len(), 1);

        // The claim may mean the activity is on the wire: the caller must
        // still deliver the retraction.
        let attempts = cancel(
            &pool,
            "https://remote.example/inbox",
            "https://plamenu.test/users/alice/statuses/9/activity",
        )
        .await
        .unwrap();
        assert_eq!(attempts, Some(1));
        assert!(!still_queued(&pool, jobs[0].id).await.unwrap());
    }

    #[sqlx::test]
    async fn cancel_is_scoped_to_the_inbox(pool: PgPool) {
        let account_id = local_account(&pool).await;
        let activity = json!({"id": "https://plamenu.test/users/alice#likes/2"});
        enqueue_cancellable(&pool, account_id, "https://a.example/inbox", &activity)
            .await
            .unwrap();
        enqueue_cancellable(&pool, account_id, "https://b.example/inbox", &activity)
            .await
            .unwrap();

        assert_eq!(
            cancel(
                &pool,
                "https://a.example/inbox",
                "https://plamenu.test/users/alice#likes/2",
            )
            .await
            .unwrap(),
            Some(0)
        );
        assert_eq!(pending_count(&pool).await.unwrap(), 1);
    }

    #[sqlx::test]
    async fn claim_respects_limit_and_order(pool: PgPool) {
        let account_id = local_account(&pool).await;
        for i in 0..3 {
            enqueue(
                &pool,
                account_id,
                &format!("https://r{i}.example/inbox"),
                &json!({}),
            )
            .await
            .unwrap();
        }
        let first = claim_due(&pool, 2).await.unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].inbox_url, "https://r0.example/inbox");
        assert_eq!(first[1].inbox_url, "https://r1.example/inbox");

        let second = claim_due(&pool, 2).await.unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].inbox_url, "https://r2.example/inbox");
    }

    #[sqlx::test]
    async fn tied_backlog_claims_keep_time_id_order_skip_locks_and_lease_exact_payloads(
        pool: PgPool,
    ) {
        let account_id = local_account(&pool).await;
        let mut tied: Vec<i64> = (0..128).map(|_| id::next()).collect();
        tied.sort_unstable();
        let older = [id::next(), id::next()];
        let future = id::next();
        let mut inserted = tied.clone();
        inserted.extend(older);
        inserted.push(future);
        inserted.reverse();
        // Deliberately reverse insertion order. An earlier due time outranks
        // a lower id; ties use id, while locks and leases remove only their
        // own rows from another worker's next claim.
        sqlx::query(
            "INSERT INTO delivery_jobs(id,account_id,inbox_url,activity,synchronize_followers,run_at)
             SELECT j.id, $2, 'https://remote.example/inbox',
                    jsonb_build_object('id', 'urn:delivery:' || j.id, 'type', 'Create'),
                    j.id % 2 = 0,
                    CASE WHEN j.id = ANY($3::bigint[]) THEN now()-interval '2 minutes'
                         WHEN j.id = $4 THEN now()+interval '1 day'
                         ELSE now()-interval '1 minute' END
             FROM unnest($1::bigint[]) j(id)",
        ).bind(&inserted).bind(account_id).bind(&older[..]).bind(future)
            .execute(&pool).await.unwrap();
        let mut ordered = older.to_vec();
        ordered.sort_unstable();
        ordered.extend(&tied);
        let locked = ordered[..8].to_vec();
        let mut holder = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM delivery_jobs WHERE id = ANY($1) FOR UPDATE")
            .bind(&locked)
            .fetch_all(&mut *holder)
            .await
            .unwrap();
        let first = claim_due(&pool, 20).await.unwrap();
        assert_eq!(
            first.iter().map(|j| j.id).collect::<Vec<_>>(),
            ordered[8..28]
        );
        holder.rollback().await.unwrap();
        let second = claim_due(&pool, 20).await.unwrap();
        let expected_second: Vec<i64> = ordered[..8]
            .iter()
            .chain(&ordered[28..40])
            .copied()
            .collect();
        assert_eq!(
            second.iter().map(|j| j.id).collect::<Vec<_>>(),
            expected_second
        );
        for job in first.iter().chain(&second) {
            assert_eq!(job.account_id, Some(account_id));
            assert_eq!(job.attempts, 1);
            assert_eq!(job.inbox_url, "https://remote.example/inbox");
            assert_eq!(job.synchronize_followers, job.id % 2 == 0);
            assert_eq!(
                job.activity,
                json!({"id": format!("urn:delivery:{}", job.id), "type": "Create"})
            );
        }
        let leased: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM delivery_jobs WHERE attempts = 1 AND run_at > now()",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(leased, 40);
        let future_attempts: i32 =
            sqlx::query_scalar("SELECT attempts FROM delivery_jobs WHERE id = $1")
                .bind(future)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(future_attempts, 0);
        assert_eq!(
            pending_count(&pool).await.unwrap(),
            u64::try_from(inserted.len()).unwrap()
        );
    }
}
