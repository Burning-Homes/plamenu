-- Only display images supplied by verified account profiles reach this proxy.
CREATE TABLE live_chat_images (
    image_key text PRIMARY KEY,
    remote_url text NOT NULL,
    refreshed_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX live_chat_images_expiry ON live_chat_images(refreshed_at);
