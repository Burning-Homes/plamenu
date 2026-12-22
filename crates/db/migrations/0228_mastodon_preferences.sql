-- Existing timelines keep the viewer's own posts and boosts. New accounts
-- use Mastodon 5's quieter default. No existing settings are overwritten.
ALTER TABLE users
    ADD COLUMN posting_default_spoiler_field boolean NOT NULL DEFAULT false,
    ADD COLUMN display_own_posts boolean NOT NULL DEFAULT true,
    ADD COLUMN display_own_boosts boolean NOT NULL DEFAULT true,
    ADD COLUMN hide_interaction_counts boolean NOT NULL DEFAULT false;
ALTER TABLE users ALTER COLUMN display_own_boosts SET DEFAULT false;
