-- Run once on a fresh clone of the migrated HTTP fixture. Concentrate
-- 1.5M new originals on one prolific account. One quarter are unlisted.
\set ON_ERROR_STOP on
DO $$
BEGIN
    IF current_database() <> 'plamenu_search_skew'
       OR (SELECT value FROM bench_seed WHERE key='version') IS DISTINCT FROM '10'
       OR EXISTS (SELECT FROM accounts WHERE username='broadspeaker')
    THEN
        RAISE EXCEPTION 'Requires a disposable plamenu_search_skew clone of benchmark seed 10';
    END IF;
END
$$;
BEGIN;
SELECT max(id) AS high FROM statuses \gset
INSERT INTO accounts (id,username,display_name,public_key,uri,indexable,discoverable)
 VALUES (700001,'broadspeaker','The Broadcaster','','https://search.plamenu.local/ap/accounts/700001',true,true);
INSERT INTO statuses (id,account_id,content,title,visibility,object_type,created_at,sort_at)
 SELECT :high+n,700001,
    CASE WHEN n % 5 < 3 THEN '<p>Morning meadow, a long walk and wildflowers alongside the water, forecast note '||n||'</p>'
         ELSE '<p>Afternoon field and forest recording behind the studio sound check '||n||'</p>' END,
    CASE WHEN n%8=0 THEN 'Nature log '||n END, CASE WHEN n%4=1 THEN 'unlisted' ELSE 'public' END,
    CASE WHEN n%8=0 THEN 'Article' ELSE 'Note' END, now()- (1500000-n)*interval '1 second',now()- (1500000-n)*interval '1 second'
 FROM generate_series(1,1500000) n;
COMMIT;
VACUUM (ANALYZE) statuses;
ANALYZE accounts;
SELECT count(*),pg_database_size(current_database()) FROM statuses;
