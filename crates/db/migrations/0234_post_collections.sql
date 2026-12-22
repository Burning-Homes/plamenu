-- Ordered sets of status references. Account starter kits keep their own schema.
CREATE TABLE post_collection_sources (
  account_id bigint PRIMARY KEY REFERENCES accounts ON DELETE CASCADE,
  index_uri text,
  pins_uri text,
  collect_policy text NOT NULL DEFAULT 'public'
    CHECK (collect_policy IN ('public','followers','self'))
);
CREATE TABLE post_collections (
  id bigint PRIMARY KEY,
  owner_id bigint NOT NULL REFERENCES accounts ON DELETE CASCADE,
  uri text NOT NULL UNIQUE,
  title text NOT NULL,
  description text NOT NULL DEFAULT '',
  local boolean NOT NULL,
  published boolean NOT NULL DEFAULT false,
  pinned boolean NOT NULL DEFAULT false,
  sensitive boolean NOT NULL DEFAULT false,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  refreshed_at timestamptz,
  CHECK (published OR NOT pinned)
);
CREATE INDEX post_collections_owner ON post_collections(owner_id,pinned DESC,id DESC);
CREATE TABLE post_collection_items (
  collection_id bigint NOT NULL REFERENCES post_collections ON DELETE CASCADE,
  position integer NOT NULL,
  uri text NOT NULL,
  status_id bigint REFERENCES statuses ON DELETE CASCADE,
  PRIMARY KEY (collection_id,uri),
  UNIQUE (collection_id,position) DEFERRABLE INITIALLY DEFERRED
);
CREATE INDEX post_collection_status ON post_collection_items(status_id);
-- A post author's withdrawal survives a stale remote snapshot.
CREATE TABLE post_collection_withdrawals (
  collection_id bigint NOT NULL REFERENCES post_collections ON DELETE CASCADE,
  status_id bigint NOT NULL REFERENCES statuses ON DELETE CASCADE,
  PRIMARY KEY (collection_id,status_id)
);
CREATE INDEX post_collection_withdrawn_status ON post_collection_withdrawals(status_id);
