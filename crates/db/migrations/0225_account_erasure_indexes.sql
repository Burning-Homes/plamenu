-- A sparse catalogue can have thousands of remote entries for every linked
-- local account. Bound the SET NULL probe on actor erasure to linked rows.
CREATE INDEX discovery_entries_account ON discovery_entries(account_id)
    WHERE account_id IS NOT NULL;

-- Emoji activity spans many authors. Its origin/day and partial reaction
-- identity indexes cannot answer the unqualified owner cascade.
CREATE INDEX custom_emoji_usages_account ON custom_emoji_usages(account_id);
CREATE INDEX status_reactions_account ON status_reactions(account_id);
