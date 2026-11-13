-- A claimed viewer report may be replaced while its POST is in flight. Keep
-- that lease until the old worker returns, but give the replacement a new id.
ALTER TABLE delivery_jobs ADD COLUMN destination_host text, ADD COLUMN replacement_key text,
    ADD COLUMN expires_at timestamptz, ADD COLUMN lease_owner bigint,
    ADD COLUMN poster_status_id bigint REFERENCES statuses(id) ON DELETE CASCADE,
    ADD COLUMN poster_revision timestamptz, ADD COLUMN poster_session text;
CREATE INDEX delivery_poster_status ON delivery_jobs(poster_status_id) WHERE poster_status_id IS NOT NULL;
CREATE INDEX delivery_replaced_owner ON delivery_jobs(lease_owner) WHERE lease_owner IS NOT NULL;
ALTER TABLE media_attachments ADD COLUMN live_poster_announced_at timestamptz;
CREATE UNIQUE INDEX delivery_pending_replacement ON delivery_jobs(replacement_key) WHERE replacement_key IS NOT NULL;
CREATE INDEX delivery_job_expiry ON delivery_jobs(expires_at) WHERE expires_at IS NOT NULL;

-- Rust uses the same URL parser as the transport (IDNA, IPv6 and default
-- ports). Existing jobs are normalized in bounded batches before startup.
CREATE INDEX delivery_jobs_destination ON delivery_jobs(destination_host,id);
CREATE INDEX delivery_hosts_to_backfill ON delivery_jobs(id) WHERE destination_host IS NULL;

ALTER TABLE host_reachability ADD COLUMN probe_job_id bigint,
    ADD COLUMN failed_probes integer NOT NULL DEFAULT 0;
-- Earlier workers kept a DNS root dot in the reachability key. Retain
-- the more restrictive state if both spellings already exist.
INSERT INTO host_reachability(host, consecutive_failures, first_failure_at, last_failure_at,
    last_failure_class,last_error,unreachable_since,last_success_at,next_probe_at,abandoned_at)
SELECT DISTINCT ON (rtrim(host,'.')) rtrim(host,'.'), consecutive_failures, first_failure_at,
    last_failure_at,last_failure_class,last_error,unreachable_since,last_success_at,next_probe_at,abandoned_at
FROM host_reachability WHERE right(host,1)='.'
ORDER BY rtrim(host,'.'), abandoned_at DESC NULLS LAST, unreachable_since DESC NULLS LAST, consecutive_failures DESC
ON CONFLICT(host) DO UPDATE SET
    consecutive_failures=greatest(host_reachability.consecutive_failures,excluded.consecutive_failures),
    first_failure_at=least(host_reachability.first_failure_at,excluded.first_failure_at),
    unreachable_since=least(host_reachability.unreachable_since,excluded.unreachable_since),
    abandoned_at=least(host_reachability.abandoned_at,excluded.abandoned_at),
    next_probe_at=greatest(host_reachability.next_probe_at,excluded.next_probe_at);
DELETE FROM host_reachability WHERE right(host,1)='.';

UPDATE host_reachability SET unreachable_since = coalesce(unreachable_since, now()),
    next_probe_at = coalesce(next_probe_at, now() + interval '1 minute')
WHERE abandoned_at IS NULL AND (unreachable_since IS NOT NULL OR consecutive_failures >= 3);

-- Share eligibility between the worker, its sleep timer and due-count
-- diagnostics. Abandoned work is eligible for local disposal.
CREATE VIEW delivery_schedule AS
SELECT j.id, greatest(j.run_at, CASE WHEN h.abandoned_at IS NULL THEN h.next_probe_at END) AS eligible_at
FROM delivery_jobs j LEFT JOIN host_reachability h ON h.host = j.destination_host;

-- The check just before transport is authoritative even for jobs claimed by
-- different processes before another request put this host into cooldown.
CREATE FUNCTION admit_delivery(destination text, job bigint) RETURNS text
LANGUAGE plpgsql AS $$
DECLARE h host_reachability;
BEGIN
    SELECT * INTO h FROM host_reachability WHERE host = destination
        AND (abandoned_at IS NOT NULL OR unreachable_since IS NOT NULL OR next_probe_at IS NOT NULL)
        FOR UPDATE;
    IF NOT FOUND THEN RETURN 'send'; END IF;
    IF h.abandoned_at IS NOT NULL THEN RETURN 'abandoned'; END IF;
    IF h.next_probe_at > clock_timestamp() THEN RETURN 'wait'; END IF;
    IF EXISTS (SELECT FROM delivery_jobs WHERE id = job AND expires_at IS NOT NULL)
       AND EXISTS (SELECT FROM delivery_jobs WHERE destination_host = destination
           AND expires_at IS NULL AND run_at <= clock_timestamp()) THEN
        RETURN 'wait';
    END IF;
    UPDATE host_reachability SET probe_job_id = job,
        next_probe_at = clock_timestamp() + interval '5 minutes' WHERE host = destination;
    RETURN 'probe';
END $$;

-- A late response from an already admitted ordinary request cannot close a
-- newer circuit. Only the owner can finish a probe or a paced delivery.
CREATE FUNCTION delivery_succeeded(destination text, job bigint) RETURNS void
LANGUAGE sql AS $$
    UPDATE host_reachability SET consecutive_failures = 0, first_failure_at = NULL,
        unreachable_since = NULL, failed_probes = 0, probe_job_id = NULL,
        next_probe_at = CASE WHEN probe_job_id = job AND
            (unreachable_since IS NOT NULL OR EXISTS (SELECT FROM delivery_jobs
                WHERE destination_host = destination AND id <> job))
            THEN clock_timestamp() + interval '2 seconds' END,
        last_success_at = now(), updated_at = now()
    WHERE host = destination AND abandoned_at IS NULL AND
        ((next_probe_at IS NULL AND unreachable_since IS NULL) OR probe_job_id = job) AND
        (consecutive_failures > 0 OR next_probe_at IS NOT NULL OR last_success_at IS NULL
         OR last_success_at < now() - interval '1 hour')
$$;

CREATE FUNCTION delivery_failed(destination text, job bigint, class text, message text, retry_seconds integer)
RETURNS void LANGUAGE plpgsql AS $$
DECLARE h host_reachability;
DECLARE is_probe boolean;
DECLARE delay_seconds double precision;
BEGIN
    INSERT INTO host_reachability(host) VALUES(destination) ON CONFLICT DO NOTHING;
    SELECT * INTO STRICT h FROM host_reachability WHERE host = destination FOR UPDATE;
    is_probe := h.probe_job_id IS NOT NULL AND h.probe_job_id = job;
    IF h.abandoned_at IS NOT NULL THEN RETURN; END IF;

    IF class = 'rate_limited' THEN
        -- All inboxes share a Retry-After. A second 429 can extend the floor.
        h.next_probe_at := greatest(CASE WHEN NOT is_probe THEN h.next_probe_at END,
            clock_timestamp() + make_interval(secs => greatest(1, least(retry_seconds, 86400))));
        h.probe_job_id := NULL;
    ELSIF class = 'transient' AND (is_probe OR h.next_probe_at IS NULL) THEN
        h.first_failure_at := coalesce(h.first_failure_at, now());
        h.consecutive_failures := h.consecutive_failures + 1;
        IF is_probe OR h.consecutive_failures >= 3 THEN
            h.unreachable_since := coalesce(h.unreachable_since, now());
            IF is_probe THEN h.failed_probes := h.failed_probes + 1; END IF;
            -- Count only separately admitted failures toward abandonment.
            IF h.failed_probes >= 8 AND h.first_failure_at <= now() - interval '24 hours' THEN
                h.abandoned_at := now();
                h.next_probe_at := NULL;
            ELSE
                delay_seconds := least(21600, 60 * power(2, least(9,h.failed_probes)) * (1 + 0.2 * random()));
                h.next_probe_at := clock_timestamp() + make_interval(secs => delay_seconds);
            END IF;
            h.probe_job_id := NULL;
        END IF;
    ELSIF is_probe THEN
        -- A terminal response is specific to this activity. Keep the next
        -- send paced, without feeding the transient streak.
        h.next_probe_at := clock_timestamp() + interval '1 minute';
        h.probe_job_id := NULL;
    END IF;

    UPDATE host_reachability SET consecutive_failures = h.consecutive_failures,
        first_failure_at = h.first_failure_at, last_failure_at = now(),
        last_failure_class = class, last_error = message, unreachable_since = h.unreachable_since,
        failed_probes = h.failed_probes, abandoned_at = h.abandoned_at,
        probe_job_id = h.probe_job_id, next_probe_at = h.next_probe_at, updated_at = now()
    WHERE host = destination;
END $$;

-- Mark locally generated leases left by older binaries. Never classify VOD
-- receipts or arbitrary Video updates as disposable. Pruning is batched.
UPDATE delivery_jobs SET expires_at = CASE
    WHEN pg_input_is_valid(activity->>'expires', 'timestamptz')
    THEN (activity->>'expires')::timestamptz END
WHERE account_id IS NULL AND activity->>'type' = 'View'
  AND activity #>> '{result,type}' = 'InteractionCounter'
  AND activity #>> '{result,interactionType}' = 'WatchAction'
  AND activity->>'expires' ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T.*Z$';
