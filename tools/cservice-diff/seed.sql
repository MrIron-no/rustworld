-- Seed for the mod.cservice differential runs, loaded by irc-up-cs/reseed.sh after GNUWorld's schema, languages,
-- translations, help, config and addme data. It uses GNUWorld's own schema (doc/cservice.sql) unchanged.
--
-- Accounts: Admin (id 1, from cservice.addme.sql; * access 1000), alice, bob and carol. reseed.sh sets the passwords
-- of alice, bob and carol afterwards (the placeholder below is replaced), and adds their users_lastseen rows.
--
-- Channels: #cs-a (manager alice 500, bob 200 autoop, carol 100 autovoice, Admin 75) and
--           #cs-b (manager bob 500, alice 100 autoop, carol 50, Admin 400 suspended).
-- Later phases add their own rows here.

INSERT INTO users (user_name, password, email, language_id, last_updated, last_updated_by)
SELECT n, 'placeholder', n || '@example.test', 1, EXTRACT(EPOCH FROM NOW())::int, 'cservice-diff seed'
FROM (VALUES ('alice'), ('bob'), ('carol')) AS t(n)
WHERE NOT EXISTS (SELECT 1 FROM users u WHERE lower(u.user_name) = t.n);

INSERT INTO channels (name, flags, channel_ts, registered_ts, last_updated, description, url)
VALUES ('#cs-a', 0, EXTRACT(EPOCH FROM NOW())::int, EXTRACT(EPOCH FROM NOW())::int - 86400 * 30,
        EXTRACT(EPOCH FROM NOW())::int, 'Differential test channel A', 'http://example.test/a'),
       ('#cs-b', 0, EXTRACT(EPOCH FROM NOW())::int, EXTRACT(EPOCH FROM NOW())::int - 86400 * 10,
        EXTRACT(EPOCH FROM NOW())::int, 'Differential test channel B', 'http://example.test/b');

-- levels.flags: 1 = AutoOp, 8 = AutoVoice.
INSERT INTO levels (channel_id, user_id, access, flags, added, added_by, last_modif, last_modif_by, last_updated)
SELECT c.id, u.id, v.access, v.flags, EXTRACT(EPOCH FROM NOW())::int - 86400, 'seed',
       EXTRACT(EPOCH FROM NOW())::int - 3600, 'seed', EXTRACT(EPOCH FROM NOW())::int
FROM (VALUES ('#cs-a', 'alice', 500, 1), ('#cs-a', 'bob', 200, 1), ('#cs-a', 'carol', 100, 8),
             ('#cs-a', 'admin', 75, 0),
             ('#cs-b', 'bob', 500, 1), ('#cs-b', 'alice', 100, 1), ('#cs-b', 'carol', 50, 0))
     AS v(chan, usr, access, flags)
JOIN channels c ON lower(c.name) = v.chan
JOIN users u ON lower(u.user_name) = v.usr;

-- Admin is suspended on #cs-b (for a year).
INSERT INTO levels (channel_id, user_id, access, flags, suspend_expires, suspend_level, suspend_by, suspend_reason,
                    added, added_by, last_modif, last_modif_by, last_updated)
SELECT c.id, u.id, 400, 0, EXTRACT(EPOCH FROM NOW())::int + 86400 * 365, 400, 'seed', 'seed suspension',
       EXTRACT(EPOCH FROM NOW())::int - 86400, 'seed', EXTRACT(EPOCH FROM NOW())::int - 3600, 'seed',
       EXTRACT(EPOCH FROM NOW())::int
FROM channels c, users u
WHERE lower(c.name) = '#cs-b' AND lower(u.user_name) = 'admin';
