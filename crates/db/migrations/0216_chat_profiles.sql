CREATE TABLE live_chat_profiles (
    subject_key text PRIMARY KEY,
    origin text NOT NULL,
    software text,
    version text,
    icon_url text,
    emoji_codes text[] NOT NULL,
    emoji_urls text[] NOT NULL,
    refreshed_at timestamptz NOT NULL DEFAULT now(),
    CHECK (cardinality(emoji_codes) = cardinality(emoji_urls) AND cardinality(emoji_codes) <= 8)
);
CREATE FUNCTION live_chat_profile(p live_chat_profiles) RETURNS jsonb LANGUAGE sql STABLE AS $$
    SELECT jsonb_build_object(
        'instance', jsonb_build_object('url',p.origin,'name',p.software,'version',p.version,'iconUrl',p.icon_url),
        'nameEmojis', coalesce((SELECT jsonb_agg(jsonb_build_object('shortcode',e.code,'staticUrl',e.url))
                               FROM unnest(p.emoji_codes,p.emoji_urls) AS e(code,url)), '[]'::jsonb))
$$;
CREATE OR REPLACE FUNCTION live_chat_message(m live_chat_messages) RETURNS jsonb LANGUAGE sql STABLE AS $$
    SELECT jsonb_build_object('id',m.id::text,'messageType',CASE WHEN m.author_kind='system' THEN 'system' ELSE 'chat' END,
        'authorKey',m.author_key,'authorName',m.author_name,'authorKind',m.author_kind,'authorRole',m.author_role,
        'actorUrl',m.actor_url,'avatarUrl',m.avatar_url,'body',m.body,'createdAt',m.created_at,'editedAt',m.edited_at)
        || coalesce((SELECT live_chat_profile(p) FROM live_chat_profiles p WHERE p.subject_key=m.author_key),'{}'::jsonb)
$$;
