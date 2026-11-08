-- A pending watch page is addressed by its Video UUID. Its backing status is
-- owner-only until the publisher's chosen announcement time.
CREATE TABLE live_watch_links (
    media_id bigint PRIMARY KEY REFERENCES media_attachments(id) ON DELETE CASCADE,
    timing text NOT NULL CHECK(timing IN ('start','never')),
    audience text NOT NULL CHECK(audience IN ('unlisted','public')),
    announced boolean NOT NULL DEFAULT false
);
CREATE OR REPLACE VIEW public_native_videos AS
SELECT v.media_id, v.status_id, v.channel_id, v.uuid
FROM video_publications v
JOIN media_attachments m ON m.id = v.media_id AND m.status_id = v.status_id
JOIN statuses s ON s.id = v.status_id
JOIN accounts author ON author.id = s.account_id
JOIN accounts uploader ON uploader.id = m.account_id
JOIN accounts channel ON channel.id = v.channel_id
JOIN video_channels vc ON vc.account_id = v.channel_id
JOIN accounts owner ON owner.id = vc.owner_account_id
LEFT JOIN live_watch_links w ON w.media_id = v.media_id
WHERE s.deleted_at IS NULL AND (s.visibility IN ('public', 'unlisted') OR (s.visibility='direct' AND NOT w.announced))
  AND author.suspended_at IS NULL AND author.deleted_at IS NULL
  AND uploader.suspended_at IS NULL AND uploader.deleted_at IS NULL
  AND channel.suspended_at IS NULL AND channel.deleted_at IS NULL
  AND owner.suspended_at IS NULL AND owner.deleted_at IS NULL;
