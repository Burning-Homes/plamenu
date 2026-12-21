//! Persistent admission and recovery of outbound deliveries, shared by every worker.

use time::OffsetDateTime;

use crate::{DbError, PgPool};

/// Failure classes recorded on the row (`last_failure_class`).
pub const CLASS_GONE: &str = "gone";
pub const CLASS_PERMANENT: &str = "permanent";
pub const CLASS_RATE_LIMITED: &str = "rate_limited";
pub const CLASS_TRANSIENT: &str = "transient";

#[derive(Debug, Clone)]
pub struct HostReachability {
    pub host: String,
    pub consecutive_failures: i32,
    pub first_failure_at: Option<OffsetDateTime>,
    pub last_failure_at: Option<OffsetDateTime>,
    pub last_failure_class: Option<String>,
    pub last_error: Option<String>,
    pub unreachable_since: Option<OffsetDateTime>,
    pub last_success_at: Option<OffsetDateTime>,
    pub next_probe_at: Option<OffsetDateTime>,
    pub abandoned_at: Option<OffsetDateTime>,
}

pub async fn find(pool: &PgPool, host: &str) -> Result<Option<HostReachability>, DbError> {
    let row = sqlx::query_as!(
        HostReachability,
        r#"SELECT host, consecutive_failures, first_failure_at, last_failure_at,
                  last_failure_class, last_error, unreachable_since,
                  last_success_at, next_probe_at, abandoned_at
           FROM host_reachability WHERE host = $1"#,
        host,
    )
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// An open or recovering host grants one database-backed lease at a time.
pub enum Admission {
    Send,
    Probe,
    Wait,
    Abandoned,
}

pub async fn admit(pool: &PgPool, host: &str, job_id: i64) -> Result<Admission, DbError> {
    let result = sqlx::query_scalar!(
        r#"SELECT admit_delivery($1, $2) AS "decision!""#,
        host,
        job_id
    )
    .fetch_one(pool)
    .await?;
    Admission::parse(&result)
}

impl Admission {
    pub(crate) fn parse(decision: &str) -> Result<Self, DbError> {
        match decision {
            "send" => Ok(Self::Send),
            "probe" => Ok(Self::Probe),
            "wait" => Ok(Self::Wait),
            "abandoned" => Ok(Self::Abandoned),
            other => Err(DbError::Protocol(format!(
                "unknown delivery decision: {other}"
            ))),
        }
    }
}

pub async fn record_failure(
    pool: &PgPool,
    host: &str,
    job_id: i64,
    class: &str,
    message: &str,
    retry_after: Option<u64>,
) -> Result<(), DbError> {
    let delay = i32::try_from(retry_after.unwrap_or(60).clamp(1, 86400)).unwrap_or(86400);
    sqlx::query!(
        "SELECT delivery_failed($1,$2,$3,$4,$5)",
        host,
        job_id,
        class,
        message,
        delay
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn record_success(pool: &PgPool, host: &str, job_id: i64) -> Result<(), DbError> {
    sqlx::query!("SELECT delivery_succeeded($1,$2)", host, job_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// A successful GET can invite one inbox probe after abandonment. Only a
/// successful inbox POST can reopen normal delivery or clear a Retry-After.
pub async fn record_fetch_success(pool: &PgPool, host: &str) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE host_reachability SET abandoned_at=NULL, failed_probes=0,
        probe_job_id=NULL, next_probe_at=now(), updated_at=now()
        WHERE host=$1 AND abandoned_at IS NOT NULL",
        host.trim_end_matches('.')
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Hosts that are cooling down, draining a backlog, or abandoned.
pub async fn unreachable_hosts(pool: &PgPool) -> Result<Vec<HostReachability>, DbError> {
    let rows = sqlx::query_as!(
        HostReachability,
        r#"SELECT host, consecutive_failures, first_failure_at, last_failure_at,
                  last_failure_class, last_error, unreachable_since,
                  last_success_at, next_probe_at, abandoned_at
           FROM host_reachability
           WHERE unreachable_since IS NOT NULL OR next_probe_at IS NOT NULL
           ORDER BY unreachable_since"#,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Advance the database cooldown by twenty seconds between viewer reports,
    /// compressing one day of the staging workload into one transaction.
    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_day_of_viewer_reports_has_a_bounded_number_of_probes(pool: PgPool) {
        let mut tx = pool.begin().await.unwrap();
        sqlx::raw_sql(
            r"
            DO $$
            DECLARE tick integer; decision text; attempts integer := 0;
            BEGIN
              FOR tick IN 1..4320 LOOP
                SELECT admit_delivery('offline.example',tick) INTO decision;
                IF decision IN ('send','probe') THEN
                  attempts := attempts + 1;
                  PERFORM delivery_failed('offline.example',tick,'transient','502',60);
                END IF;
                UPDATE host_reachability SET next_probe_at=next_probe_at-interval '20 seconds',
                    first_failure_at=first_failure_at-interval '20 seconds'
                    WHERE host='offline.example';
              END LOOP;
              IF attempts NOT BETWEEN 10 AND 16 THEN
                RAISE EXCEPTION 'Expected spaced probes across 4320 reports, got %',attempts;
              END IF;
            END $$",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.rollback().await.unwrap();
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn only_spaced_failed_probes_can_abandon_a_host(pool: PgPool) {
        let host = "offline.example";
        for job in 1..=3 {
            assert!(matches!(
                admit(&pool, host, job).await.unwrap(),
                Admission::Send
            ));
            record_failure(
                &pool,
                host,
                job,
                CLASS_TRANSIENT,
                "TLS handshake failed",
                None,
            )
            .await
            .unwrap();
        }
        // Simulate responses from jobs already in flight when the third
        // failure opened the breaker. Neither success nor failure owns it.
        for job in 4..=22 {
            record_failure(&pool, host, job, CLASS_TRANSIENT, "late timeout", None)
                .await
                .unwrap();
        }
        record_success(&pool, host, 22).await.unwrap();
        let row = find(&pool, host).await.unwrap().unwrap();
        assert_eq!(row.consecutive_failures, 3);
        assert!(row.unreachable_since.is_some());
        sqlx::query("UPDATE host_reachability SET first_failure_at=now()-interval '25 hours'")
            .execute(&pool)
            .await
            .unwrap();
        for job in 23..31 {
            sqlx::query("UPDATE host_reachability SET next_probe_at=now()")
                .execute(&pool)
                .await
                .unwrap();
            assert!(matches!(
                admit(&pool, host, job).await.unwrap(),
                Admission::Probe
            ));
            assert!(matches!(
                admit(&pool, host, job + 1).await.unwrap(),
                Admission::Wait
            ));
            record_failure(&pool, host, job, CLASS_TRANSIENT, "502", None)
                .await
                .unwrap();
        }
        let row = find(&pool, host).await.unwrap().unwrap();
        assert!(row.abandoned_at.is_some());
        assert!(matches!(
            admit(&pool, host, 31).await.unwrap(),
            Admission::Abandoned
        ));
        record_fetch_success(&pool, host).await.unwrap();
        assert!(matches!(
            admit(&pool, host, 32).await.unwrap(),
            Admission::Probe
        ));
        record_fetch_success(&pool, host).await.unwrap();
        assert!(matches!(
            admit(&pool, host, 33).await.unwrap(),
            Admission::Wait
        ));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn retry_after_applies_to_other_inboxes_and_survives_a_late_success(pool: PgPool) {
        let host = "busy.example";
        record_failure(&pool, host, 1, CLASS_RATE_LIMITED, "429", Some(300))
            .await
            .unwrap();
        record_success(&pool, host, 2).await.unwrap();
        record_fetch_success(&pool, host).await.unwrap();
        assert!(matches!(
            admit(&pool, host, 3).await.unwrap(),
            Admission::Wait
        ));
        let row = find(&pool, host).await.unwrap().unwrap();
        assert!(
            row.next_probe_at.unwrap()
                >= row.last_failure_at.unwrap() + time::Duration::seconds(299)
        );
        assert!(row.unreachable_since.is_none());
        assert_eq!(row.consecutive_failures, 0);
    }
}
