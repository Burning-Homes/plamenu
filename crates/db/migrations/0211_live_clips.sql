ALTER TABLE native_live_broadcasts ADD COLUMN clips_enabled boolean NOT NULL DEFAULT false;
CREATE TABLE live_clips (
    id bigint PRIMARY KEY,
    media_id bigint NOT NULL REFERENCES native_live_broadcasts(media_id) ON DELETE CASCADE,
    session_id text NOT NULL REFERENCES native_live_sessions(session_id) ON DELETE CASCADE,
    last_segment text NOT NULL,
    file_name text NOT NULL UNIQUE,
    creator_id bigint REFERENCES accounts(id) ON DELETE SET NULL,
    cleanup_job_id bigint UNIQUE NOT NULL,
    ready boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE(media_id,session_id,last_segment)
);
CREATE TRIGGER live_clip_cleanup AFTER DELETE ON live_clips
FOR EACH ROW EXECUTE FUNCTION cleanup_video_draft_output();
