-- mod.cservice: the notify triggers RustWorld's X listens to and the channels.channel_mode widening
-- (docs/mod/cservice.md, "The notify triggers" and "Database").
-- Generated from crates/mod-cservice/src/store/notify.rs; a test checks that they agree.
-- Run as the owner of GNUWorld's tables (PostgreSQL 14 or later), with GNUWorld's schema on the search
-- path; it installs over an older version too:
--   psql -v ON_ERROR_STOP=1 -f cservice-triggers.sql <database>
-- Then grant the module's database user USAGE on schema rustworld_cservice and SELECT on
-- rustworld_cservice.meta. Undo with cservice-uninstall.sql (which leaves channel_mode wide).
BEGIN;
CREATE SCHEMA IF NOT EXISTS rustworld_cservice;
CREATE TABLE IF NOT EXISTS rustworld_cservice.meta (name text PRIMARY KEY, value integer NOT NULL);
CREATE OR REPLACE FUNCTION rustworld_cservice.notify() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $fn$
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
CREATE OR REPLACE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON users FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id');
CREATE OR REPLACE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON channels FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id');
CREATE OR REPLACE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON levels FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('channel_id', 'user_id');
CREATE OR REPLACE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON bans FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id', 'channel_id');
CREATE OR REPLACE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON users_fingerprints FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('fingerprint', 'user_id');
CREATE OR REPLACE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON ip_restrict FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id', 'user_id');
CREATE OR REPLACE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON noreg FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id');
CREATE OR REPLACE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON whitelist FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id');
CREATE OR REPLACE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON glines FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id');
CREATE OR REPLACE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON pending FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('channel_id');
CREATE OR REPLACE TRIGGER rw_cs_notify AFTER INSERT OR UPDATE OR DELETE ON supporters FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('channel_id', 'user_id');
CREATE OR REPLACE TRIGGER rw_cs_notify AFTER INSERT ON webnotices FOR EACH ROW EXECUTE FUNCTION rustworld_cservice.notify('id');
INSERT INTO rustworld_cservice.meta (name, value) VALUES ('triggers', 2) ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value;
DO $widen$ BEGIN
IF (SELECT character_maximum_length FROM information_schema.columns WHERE table_name = 'channels' AND column_name = 'channel_mode' AND table_schema = ANY (current_schemas(false)) ORDER BY array_position(current_schemas(false), table_schema::name) LIMIT 1) < 52 THEN
ALTER TABLE channels ALTER COLUMN channel_mode TYPE VARCHAR(52);
END IF;
END $widen$;
COMMIT;
