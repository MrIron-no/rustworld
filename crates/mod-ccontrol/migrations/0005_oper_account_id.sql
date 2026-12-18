-- The services account ID an oper is bound to (ircu2's acc_id, X's user id), as GNUWorld's ccontrol keeps it: a
-- re-registered account of the same name has another ID and is no oper. NULL: not bound yet; the oper's first
-- command from an account with a non-zero ID binds it.
ALTER TABLE opers ADD COLUMN account_id bigint CHECK (account_id > 0);
