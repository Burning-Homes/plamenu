-- A bare Delete or an unrecognized Update can invalidate a cached music
-- resource. An import holding the URI lock can publish the first row while
-- the inbox waits, so the UPDATE needs a fresh snapshot after acquiring it.
CREATE FUNCTION music_invalidate_remote_resource(p_uri text, p_controller bigint, p_deleted boolean)
RETURNS void LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('music-remote:' || p_uri, 0));
    UPDATE music_remote_resources
    SET unavailable_at=clock_timestamp(), changed_at=clock_timestamp(),
        tombstoned_at=CASE WHEN p_deleted THEN clock_timestamp() ELSE tombstoned_at END,
        name='', summary='', audio_url=NULL, next_page_uri=NULL,
        details=ROW('',NULL,'','',NULL,NULL,NULL,NULL,'{}'::text[],NULL,NULL,NULL)::music_remote_details
    WHERE uri=p_uri AND controller_id=p_controller AND catalogue_kind IS NULL;
END;
$$;

-- STABLE reads the invoking statement's snapshot, including a deleted leaf's
-- media before its foreign-key cascades. Music owns its own file lifecycle.
CREATE FUNCTION status_cleanup_keys(p_status bigint) RETURNS text[]
LANGUAGE sql STABLE PARALLEL SAFE AS $$
    WITH attachments AS MATERIALIZED (
        SELECT id, file_name, small_file_name FROM media_attachments WHERE status_id=p_status
    )
    SELECT ARRAY(
        SELECT key FROM (
            SELECT unnest(ARRAY[file_name, small_file_name]) AS key FROM attachments
            UNION ALL
            SELECT s.cache_file FROM media_hls_segments s JOIN attachments m ON m.id=s.media_id
        ) files WHERE key IS NOT NULL AND NOT starts_with(key, 'music')
    )
$$;
