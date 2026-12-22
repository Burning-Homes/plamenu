-- NULL means no client restriction. An empty array forbids every mention.
ALTER TABLE scheduled_statuses ADD COLUMN allowed_mentions bigint[];
-- Preserve references for staff even when the reported collection is removed.
ALTER TABLE reports ADD COLUMN collection_ids bigint[] NOT NULL DEFAULT '{}';
