-- Personal first-party queries. No results, cursors, capability links,
-- browser history, delivery jobs or materialized permissions are stored.
CREATE TABLE saved_searches (
    id bigint PRIMARY KEY,
    account_id bigint NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 80),
    query_version smallint NOT NULL CHECK (query_version > 0),
    parameters text NOT NULL CHECK (octet_length(parameters) BETWEEN 1 AND 32768),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX saved_searches_owner ON saved_searches(account_id, updated_at DESC, id DESC);
