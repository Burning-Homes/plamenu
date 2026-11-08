ALTER TABLE video_audience ADD COLUMN last_report timestamptz;
CREATE UNLOGGED TABLE remote_video_views (
    media_id bigint NOT NULL REFERENCES media_attachments(id) ON DELETE CASCADE,
    activity_hash text NOT NULL,
    expires_at timestamptz NOT NULL,
    viewer boolean NOT NULL,
    PRIMARY KEY(media_id,activity_hash)
);
CREATE INDEX remote_video_view_expiry ON remote_video_views(expires_at);
CREATE FUNCTION live_viewer_count(media bigint) RETURNS bigint LANGUAGE sql STABLE AS $$
    SELECT (SELECT count(*) FROM video_playback_sessions WHERE media_id=media AND last_seen>now()-interval '45 seconds')
         + (SELECT count(*) FROM remote_video_views WHERE media_id=media AND viewer AND expires_at>now())
$$;
