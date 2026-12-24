-- Separate namespace by design. Never insert member content, previews, boosts
-- or mentions into statuses, which has many public readers and export paths.
CREATE TABLE private_forums (
    group_id bigint PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    uri text NOT NULL UNIQUE,
    followers_uri text NOT NULL
);
CREATE TABLE private_forum_posts (
    id bigint PRIMARY KEY,
    group_id bigint NOT NULL REFERENCES private_forums(group_id) ON DELETE CASCADE,
    author_id bigint NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    uri text NOT NULL UNIQUE,
    parent_id bigint,
    object jsonb NOT NULL,
    -- Retain a content-free tombstone so a delayed Create cannot resurrect a post.
    removed boolean NOT NULL DEFAULT false,
    UNIQUE(group_id, id),
    FOREIGN KEY (group_id, parent_id) REFERENCES private_forum_posts(group_id, id) ON DELETE CASCADE
);
CREATE INDEX private_forum_posts_author ON private_forum_posts(author_id);
CREATE INDEX private_forum_posts_parent ON private_forum_posts(group_id,parent_id);
