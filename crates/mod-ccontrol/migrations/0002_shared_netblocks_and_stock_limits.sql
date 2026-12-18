-- A netblock may belong to several limit groups, as in GNUWorld: its stock `default32` and `default24` both hold
-- 0.0.0.0/0, so every address is held to 5 connections per /32 and 50 per /24. A group still holds a block once.
ALTER TABLE limit_netblocks DROP CONSTRAINT limit_netblocks_pkey;
ALTER TABLE limit_netblocks ADD PRIMARY KEY (cidr, group_id);

-- A fresh install gets GNUWorld's stock limit groups instead of the two the first migration seeded. The install is
-- fresh when there are no opers yet and the only groups are those two seeds, unchanged, each holding its one seed
-- netblock; any other database keeps its groups as they are.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM opers)
        AND (SELECT count(*) FROM limit_groups) = 2
        AND (SELECT count(*) FROM limit_netblocks) = 2
        AND EXISTS (
            SELECT 1 FROM limit_groups g JOIN limit_netblocks n ON n.group_id = g.id
            WHERE g.name = 'default32' AND n.cidr = '0.0.0.0/0'
              AND g.clone_cidr_v4 = 32 AND g.clone_cidr_v6 = 64 AND g.max_clones = 5 AND g.max_ident = 3
              AND NOT g.force_count AND NOT g.gline_unidented AND g.active AND NOT g.no_gline AND NOT g.is_group
              AND g.email IS NULL AND g.added_by IS NULL AND g.modified_at IS NULL)
        AND EXISTS (
            SELECT 1 FROM limit_groups g JOIN limit_netblocks n ON n.group_id = g.id
            WHERE g.name = 'default64' AND n.cidr = '::/0'
              AND g.clone_cidr_v4 = 32 AND g.clone_cidr_v6 = 64 AND g.max_clones = 5 AND g.max_ident = 3
              AND NOT g.force_count AND NOT g.gline_unidented AND g.active AND NOT g.no_gline AND NOT g.is_group
              AND g.email IS NULL AND g.added_by IS NULL AND g.modified_at IS NULL)
    THEN
        DELETE FROM limit_groups;
    END IF;

    -- GNUWorld's stock groups, only where there are no groups at all. Every one has an ident limit of 5; `default32`
    -- also counts when a narrower block matches (force_count). Each sets only its own family's counting prefix.
    IF NOT EXISTS (SELECT 1 FROM limit_groups) THEN
        INSERT INTO limit_groups (name, clone_cidr_v4, max_clones, max_ident, force_count)
            VALUES ('default32', 32, 5, 5, true);
        INSERT INTO limit_groups (name, clone_cidr_v4, max_clones, max_ident) VALUES ('default24', 24, 50, 5);
        INSERT INTO limit_groups (name, clone_cidr_v6, max_clones, max_ident) VALUES ('default48', 48, 25, 5);
        INSERT INTO limit_groups (name, clone_cidr_v6, max_clones, max_ident) VALUES ('default64', 64, 4, 5);
        INSERT INTO limit_netblocks (cidr, group_id)
            SELECT '0.0.0.0/0', id FROM limit_groups WHERE name IN ('default32', 'default24');
        INSERT INTO limit_netblocks (cidr, group_id)
            SELECT '::/0', id FROM limit_groups WHERE name IN ('default48', 'default64');
    END IF;
END
$$;
