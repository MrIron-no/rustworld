-- A new oper starts without copies of the log lines, as GNUWorld's ADDUSER adds one; MODUSER -gl turns them on.
-- Existing opers keep their setting.
ALTER TABLE opers ALTER COLUMN get_logs SET DEFAULT false;
