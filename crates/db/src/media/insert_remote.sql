WITH input AS MATERIALIZED (
    SELECT * FROM jsonb_to_recordset($1::jsonb) AS v(
        id bigint, job_id bigint, account_id bigint, status_id bigint, remote_url text,
        content_type text, description text, blurhash text, focus double precision[],
        width int, height int, thumbnail_remote_url text, remote_audio_url text,
        duration double precision, download_on_demand boolean, history_deferred boolean,
        hls_master_url text, live_state text, live_permanent boolean, preview_card_id bigint,
        remote_live_permanent_declared boolean)
), policy AS MATERIALIZED (
    SELECT owners.account_id, coalesce(instance_domain_rejects_media(a.domain),false) AS rejects
    FROM (SELECT DISTINCT account_id FROM input) owners
    LEFT JOIN accounts a ON a.id=owners.account_id
), inserted AS (
    INSERT INTO media_attachments
        (id, account_id, status_id, remote_url, content_type, description, blurhash,
         focus_x, focus_y, width, height, thumbnail_remote_url, remote_audio_url, duration,
         download_on_demand, history_deferred, hls_master_url, live_state, live_permanent,
         preview_card_id, remote_live_permanent_declared, remote_live_lifecycle_revision, processing)
    SELECT i.id, i.account_id, i.status_id, i.remote_url, i.content_type, i.description, i.blurhash,
           i.focus[1], i.focus[2], i.width, i.height, i.thumbnail_remote_url, i.remote_audio_url, i.duration,
           i.download_on_demand, i.history_deferred, i.hls_master_url, i.live_state, i.live_permanent,
           i.preview_card_id, i.remote_live_permanent_declared, CASE WHEN i.hls_master_url IS NULL THEN 0 ELSE 1 END,
           CASE WHEN p.rejects OR i.download_on_demand OR i.history_deferred THEN 'complete' ELSE 'queued' END
    FROM input i JOIN policy p USING (account_id)
    -- Concurrent retries may list the same URLs in different orders. Acquire
    -- conflict keys consistently; the minted id retains display/first-wins order.
    ORDER BY i.status_id, i.remote_url COLLATE "C", i.id
    ON CONFLICT (status_id,remote_url) WHERE remote_url IS NOT NULL DO NOTHING
    RETURNING id, account_id, processing
), queued AS (
    INSERT INTO media_processing_jobs(id,media_id)
    SELECT i.job_id, i.id FROM input i JOIN inserted USING (id) WHERE inserted.processing='queued'
)
INSERT INTO media_renditions
    (id,media_id,height,width,frame_rate,size_bytes,origin_url,is_audio)
SELECT r.id,r.media_id,r.height,r.width,r.frame_rate,r.size_bytes,r.origin_url,r.is_audio
FROM jsonb_to_recordset($2::jsonb) AS r(
    id bigint,media_id bigint,height int,width int,frame_rate int,size_bytes bigint,origin_url text,is_audio boolean)
JOIN inserted ON inserted.id=r.media_id
JOIN policy p ON p.account_id=inserted.account_id AND NOT p.rejects
ORDER BY r.id
ON CONFLICT (media_id, origin_url) DO NOTHING
