-- The actor URI and account ID remain stable. Keep the last known address
-- for revalidation and history even when it is no longer routable.
ALTER TABLE accounts
    ADD COLUMN handle_state text NOT NULL DEFAULT 'unverified'
        CHECK (handle_state IN ('unverified', 'verified', 'disputed', 'invalidated')),
    ADD COLUMN handle_challenge bigint,
    ADD CONSTRAINT handle_challenge_state CHECK
        ((handle_state = 'disputed') = (handle_challenge IS NOT NULL));
UPDATE accounts SET handle_state='verified'
WHERE domain IS NOT NULL AND NOT portable AND last_webfingered_at IS NOT NULL;
CREATE INDEX accounts_handle_challenge ON accounts(handle_challenge)
    WHERE handle_challenge IS NOT NULL;
