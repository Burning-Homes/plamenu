-- Every authenticated remote object Update/Delete fences video acquisition.
-- Execute the fence and mutations in one round trip even for ordinary Notes.
-- Volatile functions get a fresh statement snapshot after a competing writer
-- releases the settings row. A pending lease may be the only record of a video.
CREATE FUNCTION discovery_invalidate_video_work(p_actor text, p_uri text, p_withdrawn boolean, p_reason text)
RETURNS void LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    IF p_withdrawn THEN
        UPDATE discovery_jobs j SET withdrawn=true,search_run_id=NULL,lease_token=NULL,
            lease_owner=NULL,leased_until=NULL,cursor=NULL,last_error=p_reason
        FROM discovery_video_work w
        WHERE w.job_id=j.id AND j.operation='refresh_entry'
          AND (w.owner_uri=p_actor OR (p_uri IS NULL AND w.channel_uri=p_actor))
          AND (p_uri IS NULL OR j.target_uri=p_uri);
    END IF;
    DELETE FROM discovery_jobs j USING discovery_video_work w
    WHERE w.job_id=j.id AND NOT j.withdrawn
      AND (w.owner_uri=p_actor OR (p_uri IS NULL AND w.channel_uri=p_actor))
      AND (p_uri IS NULL OR j.target_uri=p_uri);
END;
$$;

CREATE FUNCTION discovery_invalidate_owned_video(p_actor text, p_uri text, p_withdrawn boolean, p_reason text)
RETURNS void LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    PERFORM singleton FROM discovery_settings WHERE singleton FOR UPDATE;
    IF NOT FOUND THEN RAISE EXCEPTION 'missing discovery settings'; END IF;
    UPDATE discovery_entries SET state=CASE WHEN state='withdrawn' OR p_withdrawn THEN 'withdrawn' ELSE 'denied' END,
        revision=revision+1,title=NULL,summary=NULL,language=NULL,published_at=NULL,sensitive=false,
        invalidation_reason=p_reason,updated_at=clock_timestamp()
    WHERE kind='video' AND canonical_uri=p_uri AND actor_uri=p_actor;
    PERFORM discovery_invalidate_video_work(p_actor,p_uri,p_withdrawn,p_reason);
END;
$$;
