-- GNUWorld users dronescan-import brought without an account ID (GNUWorld's dronescan stores none, and a RustWorld
-- user is its account and the account's ID, never bound on first use). The module resolves each at its first Ready
-- after it loads, and after a REHASH: from a client logged in to the account, else from the account lookup (the
-- policy backend, then the channel service). Found, the user is added with that ID; not found, or nothing could
-- answer, it is not added. Either way the row is dropped. The other columns are GNUWorld's user fields.
CREATE TABLE import_pending (
    account      text PRIMARY KEY CHECK (account = lower(account)),
    access       int NOT NULL CHECK (access > 0),
    last_seen    timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    updated_by   text,
    imported_at  timestamptz NOT NULL DEFAULT now()
);
