-- Keep an unverified claim private to the named account. Never use it
-- for author rendering or federation.
ALTER TABLE preview_cards ADD COLUMN unverified_author_account_id bigint
    REFERENCES accounts(id) ON DELETE SET NULL;
CREATE INDEX preview_cards_unverified_author ON preview_cards (unverified_author_account_id)
    WHERE unverified_author_account_id IS NOT NULL;
