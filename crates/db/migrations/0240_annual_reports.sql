-- One immutable snapshot per campaign. A pending row leases generation to
-- one request. Its unguessable refresh handle is separate from the share URL.
CREATE TABLE annual_reports (
    account_id bigint NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    year integer NOT NULL,
    refresh_id text NOT NULL UNIQUE,
    requested_at timestamptz NOT NULL DEFAULT now(),
    data jsonb,
    share_key text UNIQUE,
    viewed_at timestamptz,
    PRIMARY KEY (account_id, year),
    CHECK ((data IS NULL) = (share_key IS NULL))
);
