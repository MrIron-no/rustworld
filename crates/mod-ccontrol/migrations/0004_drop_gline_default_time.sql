-- The length of a G-line set without one is the config's `default_gline`; the stored `gline_default_time` was never
-- read, so its row goes.
DELETE FROM settings WHERE key = 'gline_default_time';
