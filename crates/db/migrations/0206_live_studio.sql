ALTER TABLE native_live_broadcasts
    ADD COLUMN save_replay boolean NOT NULL DEFAULT true,
    ADD COLUMN output_height integer NOT NULL DEFAULT 0 CHECK (output_height IN (0, 480, 720, 1080)),
    ADD COLUMN chat_enabled boolean NOT NULL DEFAULT true;

CREATE TABLE video_audience (
    media_id bigint PRIMARY KEY REFERENCES media_attachments(id) ON DELETE CASCADE,
    plays bigint NOT NULL DEFAULT 0 CHECK (plays >= 0)
);

CREATE TABLE remote_video_presentation (
    status_id bigint PRIMARY KEY REFERENCES statuses(id) ON DELETE CASCADE,
    discussion_url text,
    plays bigint CHECK (plays >= 0),
    viewers bigint CHECK (viewers >= 0),
    viewers_until timestamptz
);
