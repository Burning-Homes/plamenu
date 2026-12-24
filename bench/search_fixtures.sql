-- Run on the *copy*, once, before cloning for the HTTP/browser pair.
-- The in-process benchmark intentionally leaves job fixtures. A CLI server
-- would consume these in the background and change the data during a run.
\set ON_ERROR_STOP on
BEGIN;
DO $$
BEGIN
    IF current_database() <> 'plamenu_search_control'
       OR (SELECT value FROM bench_seed WHERE key='version') IS DISTINCT FROM '10'
       OR NOT EXISTS (SELECT FROM accounts WHERE username='bench_sparse' AND domain IS NULL)
    THEN
        RAISE EXCEPTION 'Requires a disposable plamenu_search_control clone of benchmark seed 10';
    END IF;
END
$$;

-- The benchmark uses stub keys. Suppress remote key repair during startup.
UPDATE accounts SET public_key_id=''
WHERE domain IS NOT NULL AND public_key_id IS NULL AND public_key='';
UPDATE delivery_jobs SET run_at=now()+interval '30 days' WHERE run_at<now()+interval '1 day';
UPDATE media_processing_jobs SET run_at=now()+interval '30 days' WHERE run_at<now()+interval '1 day';
UPDATE link_crawl_jobs SET run_at=now()+interval '30 days' WHERE run_at<now()+interval '1 day';
UPDATE account_statuses_cleanup_policies SET enabled=false;
-- Keep synthetic tombstones ineligible for both reads and the seven-day purge.
UPDATE statuses SET deleted_at=now() WHERE deleted_at IS NOT NULL;
COMMIT;
VACUUM (ANALYZE);
