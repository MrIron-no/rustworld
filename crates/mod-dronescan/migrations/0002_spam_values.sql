-- The SPAM commands store what GNUWorld's do (SPAMCommand.cc, sqlSpamEvent.cc, sqlSpamAction.cc,
-- sqlSpamRuleAction.cc): any integer for point_expiry, repeat_min_count and delay, and for max_occurrence, duration
-- and the duration override any value of 0 or more (a negative one is written as NULL, GNUWorld's "none"). 0001
-- refused some of them, among them GNUWorld's own HELP example `SPAM ACTION ADD kill_now KILL 0 "Spam" 0`.
ALTER TABLE spam_events
    DROP CONSTRAINT IF EXISTS spam_events_point_expiry_check,
    DROP CONSTRAINT IF EXISTS spam_events_repeat_min_count_check,
    DROP CONSTRAINT IF EXISTS spam_events_max_occurrence_check,
    ADD CONSTRAINT spam_events_max_occurrence_check CHECK (max_occurrence >= 0);

ALTER TABLE spam_actions
    DROP CONSTRAINT IF EXISTS spam_actions_delay_check,
    DROP CONSTRAINT IF EXISTS spam_actions_duration_check,
    ADD CONSTRAINT spam_actions_duration_check CHECK (duration >= 0);

ALTER TABLE spam_rule_actions
    DROP CONSTRAINT IF EXISTS spam_rule_actions_action_duration_override_check,
    ADD CONSTRAINT spam_rule_actions_action_duration_override_check CHECK (action_duration_override >= 0);
