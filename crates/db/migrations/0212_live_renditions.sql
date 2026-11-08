ALTER TABLE native_live_broadcasts ADD COLUMN rendition_mask integer NOT NULL DEFAULT 0
    CHECK(rendition_mask BETWEEN 0 AND 7);
ALTER TABLE native_live_sessions ADD COLUMN rendition_hashes text[] NOT NULL DEFAULT '{}';
CREATE INDEX native_live_rendition_hashes ON native_live_sessions USING gin (rendition_hashes) WHERE ended_at IS NULL;
