CREATE TABLE live_chat_messages (
    id bigint PRIMARY KEY,
    media_id bigint NOT NULL REFERENCES native_live_broadcasts(media_id) ON DELETE CASCADE,
    channel_id bigint NOT NULL REFERENCES video_channels(account_id) ON DELETE CASCADE,
    author_key text NOT NULL,
    author_name text NOT NULL,
    author_kind text NOT NULL,
    author_role text NOT NULL,
    actor_url text,
    avatar_url text,
    body text NOT NULL,
    edited_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX live_chat_history ON live_chat_messages(media_id,id DESC);
CREATE INDEX live_chat_rate ON live_chat_messages(media_id,author_key,created_at DESC);
CREATE INDEX live_chat_expiry ON live_chat_messages(created_at);
CREATE TABLE live_chat_access (
    channel_id bigint NOT NULL REFERENCES video_channels(account_id) ON DELETE CASCADE,
    subject_key text NOT NULL,
    display_name text NOT NULL,
    moderator boolean NOT NULL DEFAULT false,
    banned boolean NOT NULL DEFAULT false,
    expires_at timestamptz,
    PRIMARY KEY(channel_id,subject_key)
);
CREATE TABLE live_chat_settings (
    channel_id bigint PRIMARY KEY REFERENCES video_channels(account_id) ON DELETE CASCADE,
    slow_mode integer NOT NULL,
    rate_window integer NOT NULL,
    guest_rate integer NOT NULL,
    member_rate integer NOT NULL,
    access_mode text NOT NULL,
    link_mode text NOT NULL,
    timeouts integer[] NOT NULL
);


CREATE FUNCTION live_chat_message(m live_chat_messages) RETURNS jsonb
LANGUAGE sql STABLE AS $$
    SELECT jsonb_build_object('id',m.id::text,'messageType',CASE WHEN m.author_kind='system' THEN 'system' ELSE 'chat' END,
        'authorKey',m.author_key,'authorName',m.author_name,'authorKind',m.author_kind,'authorRole',m.author_role,
        'actorUrl',m.actor_url,'avatarUrl',m.avatar_url,'body',m.body,'createdAt',m.created_at,'editedAt',m.edited_at)
$$;
