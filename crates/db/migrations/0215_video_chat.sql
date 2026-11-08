-- On-demand videos opt into a room. Broadcasts retain their studio setting.
CREATE TABLE video_chat_rooms (
    media_id bigint PRIMARY KEY REFERENCES media_attachments(id) ON DELETE CASCADE
);
ALTER TABLE live_chat_messages DROP CONSTRAINT live_chat_messages_media_id_fkey,
    ADD FOREIGN KEY(media_id) REFERENCES media_attachments(id) ON DELETE CASCADE;
