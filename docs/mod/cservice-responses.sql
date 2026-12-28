-- mod.cservice: the English rows of RustWorld's own response ids 1007-1029 (docs/mod/cservice.md, "Response ids
-- of RustWorld's own"). Generated from crates/mod-cservice/src/commands/responses.rs; a test checks that they
-- agree. Optional: without them X shows the same English texts. A row already there (a translator's) is kept.
-- Run with GNUWorld's schema on the search path:
--   psql -v ON_ERROR_STOP=1 -f cservice-responses.sql <database>
-- X reads them when it loads its translations (at its start).
BEGIN;
INSERT INTO translations (language_id, response_id, text, last_updated, deleted) VALUES
    (1, 1007, '%s is already suspended, you could always try execution?', extract(epoch FROM now())::int4, 0),
    (1, 1008, '%s has been globally suspended and will have level 0 access in all channels until unsuspended.', extract(epoch FROM now())::int4, 0),
    (1, 1009, 'Your user account has been globally suspended.', extract(epoch FROM now())::int4, 0),
    (1, 1010, '%s isn''t suspended.', extract(epoch FROM now())::int4, 0),
    (1, 1011, '%s has been unsuspended.', extract(epoch FROM now())::int4, 0),
    (1, 1012, 'Your user account''s global suspension has been cancelled.', extract(epoch FROM now())::int4, 0),
    (1, 1013, 'Cannot unsuspend a user that was suspended at a higher level than your own access.', extract(epoch FROM now())::int4, 0),
    (1, 1014, 'Cannot unsuspend a user with equal or higher access than your own.', extract(epoch FROM now())::int4, 0),
    (1, 1015, 'I don''t know who %s is', extract(epoch FROM now())::int4, 0),
    (1, 1016, 'I can''t find %s anywhere', extract(epoch FROM now())::int4, 0),
    (1, 1017, 'Sorry, you can not disable your own TOTP setting', extract(epoch FROM now())::int4, 0),
    (1, 1018, 'TOTP Authentication already disabled for %s', extract(epoch FROM now())::int4, 0),
    (1, 1019, 'Failed to disable totp for %s', extract(epoch FROM now())::int4, 0),
    (1, 1020, 'TOTP Authentication disabled for %s', extract(epoch FROM now())::int4, 0),
    (1, 1021, 'Cannot enable TOTP for other users', extract(epoch FROM now())::int4, 0),
    (1, 1022, 'Unknown option %s , valid option is OFF', extract(epoch FROM now())::int4, 0),
    (1, 1023, 'It is a mistake to think you can solve any major problems just with potatoes.', extract(epoch FROM now())::int4, 0),
    (1, 1024, 'If there''s anything more important than my ego around, I want it caught and shot now.', extract(epoch FROM now())::int4, 0),
    (1, 1025, 'Comment Blanked for %s.', extract(epoch FROM now())::int4, 0),
    (1, 1026, 'Done. Added comment to %s', extract(epoch FROM now())::int4, 0),
    (1, 1027, 'Error updating channel status.', extract(epoch FROM now())::int4, 0),
    (1, 1028, 'An error occured while performing this action, the database may be unavailable. Please try again later.', extract(epoch FROM now())::int4, 0),
    (1, 1029, 'TOTP Authentication is not enabled', extract(epoch FROM now())::int4, 0)
ON CONFLICT (language_id, response_id) DO NOTHING;
COMMIT;
