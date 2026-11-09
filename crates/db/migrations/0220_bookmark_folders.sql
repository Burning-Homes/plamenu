-- All Bookmarks is the existing bookmarks table, including bookmarks made
-- before folders were enabled or by clients that don't know about folders.
ALTER TABLE users ADD COLUMN bookmark_folders_enabled boolean NOT NULL DEFAULT false;

CREATE TABLE bookmark_folders (
    account_id bigint NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    id bigint NOT NULL,
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 80 AND name = btrim(name)),
    PRIMARY KEY (account_id, id)
);
CREATE UNIQUE INDEX bookmark_folders_name ON bookmark_folders (account_id, lower(name));

CREATE TABLE bookmark_folder_memberships (
    account_id bigint NOT NULL,
    folder_id bigint NOT NULL,
    status_id bigint NOT NULL,
    PRIMARY KEY (account_id, folder_id, status_id),
    FOREIGN KEY (account_id, folder_id) REFERENCES bookmark_folders(account_id, id) ON DELETE CASCADE,
    FOREIGN KEY (account_id, status_id) REFERENCES bookmarks(account_id, status_id) ON DELETE CASCADE
);
CREATE INDEX bookmark_folder_memberships_status ON bookmark_folder_memberships (account_id, status_id);
