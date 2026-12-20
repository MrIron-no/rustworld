-- The lengths GNUWorld's tables allow (doc/dronescan.sql, varchar(n), counted in characters), as the SPAM commands
-- enforce them (ledger P54, user decision 2026-12-20). The `text` columns GNUWorld has (an event's param, description
-- and exclusion pattern, a rule's description, an action's reason and its override) stay unlimited.
-- NOT VALID: the CHECKs hold for every row written from now on; a row written before them is not refused at the
-- migration (it can be read, and deleted, but not written again until it fits).
ALTER TABLE spam_events
    ADD CONSTRAINT spam_events_name_length CHECK (char_length(name) <= 100) NOT VALID;

ALTER TABLE spam_rules
    ADD CONSTRAINT spam_rules_name_length CHECK (char_length(name) <= 100) NOT VALID;

ALTER TABLE spam_actions
    ADD CONSTRAINT spam_actions_name_length CHECK (char_length(name) <= 100) NOT VALID;

ALTER TABLE spam_exclusions
    ADD CONSTRAINT spam_exclusions_value_length CHECK (char_length(value) <= 200) NOT VALID;

ALTER TABLE monitored_channels
    ADD CONSTRAINT monitored_channels_name_length CHECK (char_length(name) <= 200) NOT VALID;

ALTER TABLE spam_rule_channels
    ADD CONSTRAINT spam_rule_channels_channel_name_length CHECK (char_length(channel_name) <= 200) NOT VALID;

ALTER TABLE spy_clients
    ADD CONSTRAINT spy_clients_lengths CHECK (
        char_length(nick) <= 30
        AND char_length(ident) <= 20
        AND char_length(host) <= 100
        AND char_length(ip) <= 45
        AND char_length(realname) <= 50
        AND (account IS NULL OR char_length(account) <= 20)
        AND char_length(modes) <= 20
    ) NOT VALID;
