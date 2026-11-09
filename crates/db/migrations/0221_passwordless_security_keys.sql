-- Existing keys were enrolled as second factors only.
ALTER TABLE webauthn_credentials ADD COLUMN passwordless boolean NOT NULL DEFAULT false;

-- Unlike password challenges, a discoverable assertion starts without a user.
CREATE TABLE passwordless_challenges (
    token_hash text PRIMARY KEY,
    ceremony jsonb NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE INDEX passwordless_challenges_expiry ON passwordless_challenges (expires_at);
