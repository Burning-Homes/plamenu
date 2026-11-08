ALTER TABLE video_audience ADD COLUMN reported_plays bigint NOT NULL DEFAULT 0;
CREATE INDEX video_audience_pending_totals ON video_audience(media_id) WHERE plays <> reported_plays;
