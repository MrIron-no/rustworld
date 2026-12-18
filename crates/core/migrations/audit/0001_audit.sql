-- The shared audit log: one row per recorded operator action, written by the core for every module instance.
-- Unqualified names: the migration runs with its search_path set to the `rustworld_audit` schema.
CREATE TABLE audit (
    id            bigserial PRIMARY KEY,
    ts            timestamptz NOT NULL DEFAULT now(),
    instance      text NOT NULL,
    actor_account text,
    actor         text NOT NULL,
    command       text NOT NULL,
    args          text NOT NULL,
    outcome       text
);

CREATE INDEX audit_instance_ts ON audit (instance, ts DESC);
