-- mod.dronescan schema. Table names are unqualified: the migrator runs with the search_path set to the module's
-- schema (`dronescan`), so the tables land there. The columns follow GNUWorld's doc/dronescan.sql (its HEAD, after
-- migration 016) with clean names: timestamps are timestamptz, `modified_by` names who changed a row (an account)
-- instead of referring to a users row, and the type columns are checked. GNUWorld's `fakeclients` and `comlog` are
-- gone: LASTCOM reads the shared audit log.

-- The users of the module's commands, identified by their services account (stored lowercase) and the account's ID
-- (ircu2's acc_id): a client is the user only when its account names the row and carries this ID.
-- Levels as GNUWorld's: 300 reads, 750 writes, 1000 admin.
CREATE TABLE users (
    id          serial PRIMARY KEY,
    account     text UNIQUE NOT NULL CHECK (account = lower(account)),
    account_id  bigint NOT NULL CHECK (account_id > 0),
    access      int NOT NULL CHECK (access > 0),
    last_seen   timestamptz,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    updated_by  text
);

-- Channels the join-flood G-lines leave alone (GNUWorld's exceptionalChannels). `name` as added, `name_key` its
-- RFC 1459 casefolded form.
CREATE TABLE exceptional_channels (
    id        serial PRIMARY KEY,
    name      text NOT NULL,
    name_key  text UNIQUE NOT NULL,
    added_by  text,
    added_at  timestamptz NOT NULL DEFAULT now()
);

-- Users the module introduces to watch the monitored channels (GNUWorld's spyclients). account_id 0: not logged in.
CREATE TABLE spy_clients (
    id           serial PRIMARY KEY,
    nick         text NOT NULL,
    ident        text NOT NULL,
    host         text NOT NULL,
    ip           text NOT NULL,
    realname     text NOT NULL,
    account      text,
    account_id   bigint NOT NULL DEFAULT 0 CHECK (account_id >= 0),
    modes        text NOT NULL DEFAULT '+i',
    enabled      bool NOT NULL DEFAULT true,
    created_by   text,
    created_at   timestamptz NOT NULL DEFAULT now(),
    modified_at  timestamptz NOT NULL DEFAULT now(),
    modified_by  text
);
CREATE UNIQUE INDEX spy_clients_nick_lower ON spy_clients (lower(nick));

-- What to detect. `target` is GNUWorld's bitmask: 1 channel PRIVMSG, 2 private PRIVMSG, 4 channel NOTICE, 8 PART,
-- 16 QUIT, 32 private NOTICE, 64 private CTCP, 128 channel CTCP. Only TEXT and TEXT_REPEAT are evaluated (as in
-- GNUWorld); the other types are stored and inert, as is `requires_event_id`.
CREATE TABLE spam_events (
    id                      serial PRIMARY KEY,
    name                    text NOT NULL,
    description             text,
    event_type              text NOT NULL CHECK (event_type IN ('TEXT', 'TEXT_REPEAT', 'ENTROPY_TEXT',
                                'ENTROPY_NICK', 'JOIN_CHANNEL', 'USERMODE', 'KICK_MSG', 'KICK_COUNT')),
    param                   text,
    target                  int NOT NULL DEFAULT 31 CHECK (target BETWEEN 0 AND 255),
    case_sensitive          bool NOT NULL DEFAULT true,
    points                  int NOT NULL DEFAULT 1,
    point_expiry            int NOT NULL DEFAULT 60 CHECK (point_expiry >= 0),
    max_occurrence          int CHECK (max_occurrence > 0),
    requires_event_id       int REFERENCES spam_events (id) ON DELETE SET NULL,
    enabled                 bool NOT NULL DEFAULT true,
    repeat_crossuser        bool NOT NULL DEFAULT false,
    repeat_min_count        int NOT NULL DEFAULT 2 CHECK (repeat_min_count > 0),
    repeat_exclusion_regex  text,
    created_at              timestamptz NOT NULL DEFAULT now(),
    modified_at             timestamptz NOT NULL DEFAULT now(),
    modified_by             text
);
CREATE UNIQUE INDEX spam_events_name_lower ON spam_events (lower(name));

-- A score threshold over linked events; crossing it fires the linked actions. `wait_on_rule_id` is stored and inert,
-- as in GNUWorld.
CREATE TABLE spam_rules (
    id               serial PRIMARY KEY,
    name             text NOT NULL,
    description      text,
    threshold        int NOT NULL DEFAULT 10,
    wait_on_rule_id  int REFERENCES spam_rules (id) ON DELETE SET NULL,
    allchans         bool NOT NULL DEFAULT true,
    points_per       text NOT NULL DEFAULT 'CLIENT' CHECK (points_per IN ('CLIENT', 'IP')),
    score_globally   bool NOT NULL DEFAULT false,
    enabled          bool NOT NULL DEFAULT true,
    silent           bool NOT NULL DEFAULT false,
    report_source    text NOT NULL DEFAULT 'BOT' CHECK (report_source IN ('BOT', 'SPYCLIENT')),
    created_at       timestamptz NOT NULL DEFAULT now(),
    modified_at      timestamptz NOT NULL DEFAULT now(),
    modified_by      text
);
CREATE UNIQUE INDEX spam_rules_name_lower ON spam_rules (lower(name));

-- Rules and their events; points_override NULL: the event's points.
CREATE TABLE spam_rule_events (
    rule_id          int NOT NULL REFERENCES spam_rules (id) ON DELETE CASCADE,
    event_id         int NOT NULL REFERENCES spam_events (id) ON DELETE CASCADE,
    points_override  int,
    PRIMARY KEY (rule_id, event_id)
);

-- Reusable action templates: GLINE (duration, reason) or KILL (reason), with a delay and optional jitter.
CREATE TABLE spam_actions (
    id           serial PRIMARY KEY,
    name         text NOT NULL,
    action_type  text NOT NULL CHECK (action_type IN ('GLINE', 'KILL')),
    duration     int DEFAULT 3600 CHECK (duration > 0),
    reason       text,
    delay        int NOT NULL DEFAULT 0 CHECK (delay >= 0),
    rand_min     int CHECK (rand_min >= 0),
    rand_max     int CHECK (rand_max >= 0),
    enabled      bool NOT NULL DEFAULT true,
    prefix_auto  bool NOT NULL DEFAULT true,
    created_at   timestamptz NOT NULL DEFAULT now(),
    modified_at  timestamptz NOT NULL DEFAULT now(),
    modified_by  text
);
CREATE UNIQUE INDEX spam_actions_name_lower ON spam_actions (lower(name));

-- Rules and their actions, with per-rule overrides (NULL: the action's value). action_type is copied from the action.
CREATE TABLE spam_rule_actions (
    id                        serial PRIMARY KEY,
    rule_id                   int NOT NULL REFERENCES spam_rules (id) ON DELETE CASCADE,
    action_id                 int NOT NULL REFERENCES spam_actions (id) ON DELETE CASCADE,
    action_type               text NOT NULL CHECK (action_type IN ('GLINE', 'KILL')),
    action_duration_override  int CHECK (action_duration_override > 0),
    action_reason_override    text,
    delay_override            int CHECK (delay_override >= 0),
    UNIQUE (rule_id, action_id)
);

-- CHAN, NICK, IP and OPER bypass detection; GATEWAYIP makes G-lines user@ip instead of *@ip. IP and GATEWAYIP values
-- may be CIDR blocks.
CREATE TABLE spam_exclusions (
    id              serial PRIMARY KEY,
    exclusion_type  text NOT NULL CHECK (exclusion_type IN ('CHAN', 'NICK', 'IP', 'OPER', 'GATEWAYIP')),
    value           text NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now(),
    modified_at     timestamptz NOT NULL DEFAULT now(),
    modified_by     text,
    UNIQUE (exclusion_type, value)
);

-- Channels watched for spam, by a spy client or (joinasservice) the pseudo-user itself.
-- second_spy_join_interval_min NULL: the config's default; 0: no second spy here.
CREATE TABLE monitored_channels (
    id                            serial PRIMARY KEY,
    name                          text NOT NULL UNIQUE,
    forcejoin                     bool NOT NULL DEFAULT false,
    joinasservice                 bool NOT NULL DEFAULT false,
    enabled                       bool NOT NULL DEFAULT true,
    last_triggered_at             timestamptz,
    last_triggered_rule           text,
    second_spy_join_interval_min  int CHECK (second_spy_join_interval_min >= 0),
    created_at                    timestamptz NOT NULL DEFAULT now(),
    modified_at                   timestamptz NOT NULL DEFAULT now(),
    modified_by                   text
);

-- A rule's channel list: excluded channels with allchans, the only channels without. By name, not a reference, so it
-- can name a channel before it is monitored.
CREATE TABLE spam_rule_channels (
    rule_id       int NOT NULL REFERENCES spam_rules (id) ON DELETE CASCADE,
    channel_name  text NOT NULL,
    PRIMARY KEY (rule_id, channel_name)
);

-- The dedicated spy clients of a monitored channel; a channel without rows takes any spy client.
CREATE TABLE monitored_channel_spy_clients (
    channel_id     int NOT NULL REFERENCES monitored_channels (id) ON DELETE CASCADE,
    spy_client_id  int NOT NULL REFERENCES spy_clients (id) ON DELETE CASCADE,
    PRIMARY KEY (channel_id, spy_client_id)
);
