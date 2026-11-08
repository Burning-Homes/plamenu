CREATE TABLE live_chat_logins (
    token_hash text PRIMARY KEY,
    subject_key text NOT NULL,
    display_name text NOT NULL,
    actor_url text NOT NULL,
    avatar_url text,
    expires_at timestamptz NOT NULL
);
CREATE INDEX live_chat_logins_expiry ON live_chat_logins(expires_at);
