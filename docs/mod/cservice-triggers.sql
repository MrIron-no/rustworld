-- mod.cservice: the notify triggers RustWorld's X listens to (docs/mod/cservice.md, "The notify triggers").
-- Generated from crates/mod-cservice/src/store/notify.rs; a test checks that they agree.
-- Run as the owner of GNUWorld's tables, with GNUWorld's schema on the search path:
--   psql -v ON_ERROR_STOP=1 -f cservice-triggers.sql <database>
-- Then grant the module's database user USAGE on schema rustworld_cservice and SELECT on
-- rustworld_cservice.meta. Undo with cservice-uninstall.sql.
BEGIN;
CREATE SCHEMA IF NOT EXISTS rustworld_cservice;
CREATE TABLE IF NOT EXISTS rustworld_cservice.meta (name text PRIMARY KEY, value integer NOT NULL);
CREATE OR REPLACE FUNCTION rustworld_cservice.notify() RETURNS trigger
LANGUAGE plpgsql AS $fn$
DECLARE
    row_new jsonb;
    row_old jsonb;
    key_new jsonb := '{}';
    key_old jsonb := '{}';
    col text;
    v jsonb;
BEGIN
    BEGIN
        IF TG_OP <> 'DELETE' THEN
            row_new := to_jsonb(NEW);
        END IF;
        IF TG_OP <> 'INSERT' THEN
            row_old := to_jsonb(OLD);
        END IF;
        FOREACH col IN ARRAY TG_ARGV LOOP
            IF row_new IS NOT NULL THEN
                v := row_new -> col;
                IF jsonb_typeof(v) = 'string' THEN
                    v := to_jsonb(left(v #>> '{}', 200));
                END IF;
                key_new := key_new || jsonb_build_object(col, v);
            END IF;
            IF row_old IS NOT NULL THEN
                v := row_old -> col;
                IF jsonb_typeof(v) = 'string' THEN
                    v := to_jsonb(left(v #>> '{}', 200));
                END IF;
                key_old := key_old || jsonb_build_object(col, v);
            END IF;
        END LOOP;
        IF TG_OP <> 'DELETE' THEN
            PERFORM pg_notify('rustworld_cservice',
                jsonb_build_object('t', TG_TABLE_NAME, 'op', left(TG_OP, 1), 'k', key_new)::text);
        END IF;
        IF TG_OP = 'DELETE' OR (TG_OP = 'UPDATE' AND key_old <> key_new) THEN
            PERFORM pg_notify('rustworld_cservice',
                jsonb_build_object('t', TG_TABLE_NAME, 'op', CASE WHEN TG_OP = 'DELETE' THEN 'D' ELSE 'U' END,
                    'k', key_old)::text);
        END IF;
    EXCEPTION WHEN OTHERS THEN
        -- A notification that cannot be sent must never fail the writer; the reconcile finds the change.
        NULL;
    END;
    RETURN NULL;
END;
$fn$;
DROP TRIGGER IF EXISTS rw_cs_notify ON users;
CREATE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON users FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id');
DROP TRIGGER IF EXISTS rw_cs_notify ON channels;
CREATE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON channels FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id');
DROP TRIGGER IF EXISTS rw_cs_notify ON levels;
CREATE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON levels FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('channel_id', 'user_id');
DROP TRIGGER IF EXISTS rw_cs_notify ON bans;
CREATE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON bans FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id', 'channel_id');
DROP TRIGGER IF EXISTS rw_cs_notify ON users_fingerprints;
CREATE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON users_fingerprints FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('fingerprint', 'user_id');
DROP TRIGGER IF EXISTS rw_cs_notify ON ip_restrict;
CREATE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON ip_restrict FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id', 'user_id');
DROP TRIGGER IF EXISTS rw_cs_notify ON noreg;
CREATE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON noreg FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id');
DROP TRIGGER IF EXISTS rw_cs_notify ON whitelist;
CREATE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON whitelist FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id');
DROP TRIGGER IF EXISTS rw_cs_notify ON glines;
CREATE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON glines FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id');
DROP TRIGGER IF EXISTS rw_cs_notify ON pending;
CREATE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON pending FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('channel_id');
DROP TRIGGER IF EXISTS rw_cs_notify ON supporters;
CREATE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON supporters FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('channel_id', 'user_id');
DROP TRIGGER IF EXISTS rw_cs_notify ON webnotices;
CREATE TRIGGER rw_cs_notify AFTER INSERT ON webnotices FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id');
INSERT INTO rustworld_cservice.meta (name, value) VALUES ('triggers', 1) ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value;
COMMIT;
