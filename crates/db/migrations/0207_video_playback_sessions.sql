-- Anonymous playback IDs live only for the duration of a viewing session.
CREATE UNLOGGED TABLE video_playback_sessions (
    media_id bigint NOT NULL REFERENCES media_attachments(id) ON DELETE CASCADE,
    token text NOT NULL CHECK (length(token) = 36),
    last_seen timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (media_id, token)
);
CREATE INDEX video_playback_sessions_expiry ON video_playback_sessions(last_seen);
