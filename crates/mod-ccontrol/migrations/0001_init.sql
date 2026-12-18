-- mod.ccontrol schema. Table names are unqualified: the migrator runs with the search_path set to the module's
-- schema (`ccontrol`), so the tables land there.

-- IRC operators known to the service, identified by their services account (stored lowercase).
-- Levels: 1 UHS, 2 OPER, 3 ADMIN, 4 SMT, 5 CODER.
CREATE TABLE opers (
    id              serial PRIMARY KEY,
    account         text UNIQUE NOT NULL CHECK (account = lower(account)),
    level           smallint NOT NULL CHECK (level BETWEEN 1 AND 5),
    server          text,
    need_op         bool NOT NULL DEFAULT true,
    auto_op         bool NOT NULL DEFAULT false,
    get_logs        bool NOT NULL DEFAULT true,
    use_notice      bool NOT NULL DEFAULT true,
    email           text,
    suspended_until timestamptz,
    suspend_level   smallint CHECK (suspend_level BETWEEN 1 AND 5),
    suspended_by    text,
    suspend_reason  text,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    updated_by      text
);

-- Per-oper overrides on top of the rights their level grants.
CREATE TABLE oper_rights (
    oper_id int REFERENCES opers ON DELETE CASCADE,
    command text NOT NULL,
    granted bool NOT NULL,
    PRIMARY KEY (oper_id, command)
);

-- Per-command overrides, keyed by the canonical command name; NULL keeps the built-in default.
CREATE TABLE commands (
    name      text PRIMARY KEY,
    alias     text UNIQUE,
    disabled  bool NOT NULL DEFAULT false,
    need_op   bool,
    no_log    bool,
    min_level smallint CHECK (min_level BETWEEN 1 AND 5)
);

-- G-lines set through the service. expires_at NULL marks a permanent channel G-line.
CREATE TABLE glines (
    id          bigserial PRIMARY KEY,
    mask        text UNIQUE NOT NULL,
    reason      text NOT NULL,
    set_by      text NOT NULL,
    set_at      timestamptz NOT NULL,
    expires_at  timestamptz,
    tracking_id text NOT NULL,
    updated_at  timestamptz NOT NULL
);

-- Servers expected on the network.
CREATE TABLE servers (
    name           text PRIMARY KEY,
    report_missing bool NOT NULL DEFAULT true,
    last_linked    timestamptz,
    last_split     timestamptz,
    added_at       timestamptz NOT NULL DEFAULT now()
);

-- Connection-limit groups (GNUWorld's ISP and netblock limits).
CREATE TABLE limit_groups (
    id               serial PRIMARY KEY,
    name             text UNIQUE NOT NULL,
    email            text,
    clone_cidr_v4    smallint NOT NULL DEFAULT 32 CHECK (clone_cidr_v4 BETWEEN 0 AND 32),
    clone_cidr_v6    smallint NOT NULL DEFAULT 64 CHECK (clone_cidr_v6 BETWEEN 0 AND 128),
    max_clones       int NOT NULL CHECK (max_clones > 0),
    max_ident        int NOT NULL CHECK (max_ident > 0),
    force_count      bool NOT NULL DEFAULT false,
    gline_unidented  bool NOT NULL DEFAULT false,
    active           bool NOT NULL DEFAULT true,
    no_gline         bool NOT NULL DEFAULT false,
    is_group         bool NOT NULL DEFAULT false,
    added_by         text,
    added_at         timestamptz,
    modified_by      text,
    modified_at      timestamptz
);

-- Netblocks belonging to a limit group.
CREATE TABLE limit_netblocks (
    cidr     cidr PRIMARY KEY,
    group_id int NOT NULL REFERENCES limit_groups ON DELETE CASCADE,
    added_by text,
    added_at timestamptz
);

-- Channels where the mode commands are refused; names are casefolded.
CREATE TABLE nomode_channels (
    name     text PRIMARY KEY,
    reason   text NOT NULL,
    added_by text NOT NULL,
    added_at timestamptz
);

-- Settings changed at runtime with CONFIG.
CREATE TABLE settings (
    key   text PRIMARY KEY,
    value text NOT NULL
);

-- The highest user count seen; a single row.
CREATE TABLE max_users (
    id    smallint PRIMARY KEY CHECK (id = 1),
    count int NOT NULL,
    at    timestamptz NOT NULL
);

-- Default limits: every IPv4 /32 and every IPv6 /64 may hold 5 connections, 3 of them with the same ident.
-- Each row sets only its own family's prefix length; the other family's column takes its default (64 for
-- default32, 32 for default64), which does not apply to that group's netblocks.
INSERT INTO limit_groups (name, clone_cidr_v4, max_clones, max_ident) VALUES ('default32', 32, 5, 3);
INSERT INTO limit_groups (name, clone_cidr_v6, max_clones, max_ident) VALUES ('default64', 64, 5, 3);
INSERT INTO limit_netblocks (cidr, group_id) SELECT '0.0.0.0/0', id FROM limit_groups WHERE name = 'default32';
INSERT INTO limit_netblocks (cidr, group_id) SELECT '::/0', id FROM limit_groups WHERE name = 'default64';

INSERT INTO settings (key, value) VALUES
    ('gline_burst_count', '5'),
    ('gline_burst_interval', '5s'),
    ('cclones_gline_time', '1h'),
    ('gline_default_time', '1h'),
    ('sync_network_glines', 'true');
