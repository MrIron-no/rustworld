-- mod.cservice: removes the notify triggers and RustWorld's schema rustworld_cservice, leaving GNUWorld's
-- tables as they were, except that channels.channel_mode stays as wide as the install made it (VARCHAR(52)):
-- narrowing it again could fail on stored rows, and GNUWorld runs on the wider column unchanged.
-- Generated from crates/mod-cservice/src/store/notify.rs; a test checks that they agree.
-- Run as the owner of GNUWorld's tables, with GNUWorld's schema on the search path:
--   psql -v ON_ERROR_STOP=1 -f cservice-uninstall.sql <database>
BEGIN;
DROP TRIGGER IF EXISTS rw_cs_notify ON users;
DROP TRIGGER IF EXISTS rw_cs_notify ON channels;
DROP TRIGGER IF EXISTS rw_cs_notify ON levels;
DROP TRIGGER IF EXISTS rw_cs_notify ON bans;
DROP TRIGGER IF EXISTS rw_cs_notify ON users_fingerprints;
DROP TRIGGER IF EXISTS rw_cs_notify ON ip_restrict;
DROP TRIGGER IF EXISTS rw_cs_notify ON noreg;
DROP TRIGGER IF EXISTS rw_cs_notify ON whitelist;
DROP TRIGGER IF EXISTS rw_cs_notify ON glines;
DROP TRIGGER IF EXISTS rw_cs_notify ON pending;
DROP TRIGGER IF EXISTS rw_cs_notify ON supporters;
DROP TRIGGER IF EXISTS rw_cs_notify ON webnotices;
DROP SCHEMA IF EXISTS rustworld_cservice CASCADE;
COMMIT;
