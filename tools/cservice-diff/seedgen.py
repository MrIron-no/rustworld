#!/usr/bin/env python3
"""Helpers for the phase 3 login stage of the differential run, and the generator of its seed rows.

Python 3 standard library only. `python3 -I tools/cservice-diff/seedgen.py` prints the SQL block that sits at the end
of `seed.sql` (between the `-- BEGIN login seed` and `-- END login seed` markers); `--check` compares it with the
block in `seed.sql`. The helpers are also imported by `diff.py`:

- `gw_password(password, salt)`: GNUWorld's stored password, 8 salt characters followed by the 32 hex digits of
  `md5(salt + password)` (cservice.cc `CryptPass`, NEWPASSCommand.cc; the port stores the same form).
- `new_totp_key(seed)` / `totp(key, t)`: a base32 TOTP key as GNUWorld's `users.totp_key` holds it, and the RFC 6238
  token (HMAC-SHA1, 30 s steps, 6 digits) a client would send as the last word of the password.

The users all start with `lg_` and are the same rows in both database copies (reseed.sh restores copy B from a dump of
copy A). Each one is used by one scenario of the login stage (`diff.py --login`), see `USERS` below.
"""
import argparse
import base64
import hashlib
import hmac
import struct
import sys

SALT_ALPHABET = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.$*_"


def gw_password(password, salt=None, name=""):
    """GNUWorld's `password` column: salt (8 characters) + md5 hex of salt + password."""
    salt = salt or hashlib.md5(("lgseed-" + name).encode()).hexdigest()[:8]
    return salt + hashlib.md5((salt + password).encode()).hexdigest()


def password_ok(stored, password):
    """Whether `stored` (a `users.password`) is the form of `password`."""
    return len(stored) == 40 and stored == gw_password(password, stored[:8])


def new_totp_key(seed):
    """A 16-character base32 key (80 bits) derived from `seed`, so a rerun gets the same rows."""
    return base64.b32encode(hashlib.sha1(("lgtotp-" + seed).encode()).digest()[:10]).decode()


def totp(key, t, step=30, digits=6):
    """RFC 6238 token of base32 `key` at unix time `t`."""
    k = base64.b32decode(key.upper() + "=" * (-len(key) % 8))
    mac = hmac.new(k, struct.pack(">Q", int(t) // step), hashlib.sha1).digest()
    off = mac[-1] & 0xF
    code = (struct.unpack(">I", mac[off:off + 4])[0] & 0x7FFFFFFF) % 10 ** digits
    return f"{code:0{digits}d}"


# users.flags (sqlUser.h)
GLOBAL_SUSPEND, FRAUD, NOADMIN, ALUMNI = 0x01, 0x08, 0x40, 0x80
TOTP_ENABLED, TOTP_REQ_IPR, CERTONLY, AUTOHIDE = 0x400, 0x800, 0x1000, 0x8000

# The addresses a plain client reaches the services from (the Docker bridge's gateway, 172.22.0.1): reseed.sh gives
# Admin 172.16.0.0/12 among others, so the same block lets the lg_ admins in; 203.0.113.0/24 (TEST-NET-3) never matches.
ALLOW, DENY = "172.16.0.0/12", "203.0.113.0/24"

# name: dict(password, level (access on `*`), flags, maxlogins, language, ipr [(value, expiry offset or None)], notices)
USERS = {
    "lg_u0": {},                                           # level 0, the plain success
    "lg_a1": {"level": 1, "ipr": [(ALLOW, None)]},         # admin levels
    "lg_a899": {"level": 899, "ipr": [(ALLOW, None)]},
    "lg_a900": {"level": 900, "ipr": [(ALLOW, None)]},
    "lg_a950": {"level": 950, "ipr": [(ALLOW, None)]},
    "lg_fail": {},                                         # wrong passwords to the alert, then a success
    "lg_fail2": {},                                        # the same, then the alert's rate limit
    "lg_cap": {},                                          # one client over MAX_FAILED_LOGINS
    "lg_susp": {"flags": GLOBAL_SUSPEND},
    "lg_eq": {"maxlogins": 2},                             # LOGIN =nick
    "lg_eq2": {"maxlogins": 2},                            # LOGIN =nick with the password
    "lg_again": {},                                        # LOGIN while logged in
    "lg_cert": {"flags": CERTONLY},
    "lg_ml1": {},                                          # maxlogins 1, a second session
    "lg_ml2": {"maxlogins": 2},                            # two sessions
    "lg_ml3": {"maxlogins": 2},                            # the multi-login warning in both directions
    "lg_totp": {"flags": TOTP_ENABLED, "totp": True},      # TOTP flag, enable_totp off on both sides
    "lg_totpadm": {"level": 1, "flags": TOTP_ENABLED, "totp": True, "ipr": [(DENY, None)]},   # R31
    "lg_totpreq": {"level": 1, "flags": TOTP_ENABLED | TOTP_REQ_IPR, "totp": True, "ipr": [(ALLOW, None)]},
    "lg_totpreqd": {"level": 1, "flags": TOTP_ENABLED | TOTP_REQ_IPR, "totp": True, "ipr": [(DENY, None)]},
    "lg_totpnokey": {"flags": TOTP_ENABLED},               # TOTP flag with an empty key (R11)
    "lg_ipdeny": {"level": 1, "ipr": [(DENY, None)]},      # IPR
    "lg_ipnone": {"level": 1},
    "lg_ipexp": {"level": 1, "ipr": [(ALLOW, -3600)]},     # only an expired row (R22)
    "lg_ipexpok": {"level": 1, "ipr": [(DENY, None), (ALLOW, 86400 * 30)]},   # a live expiring row matches
    "lg_ipuser": {"ipr": [(DENY, None)]},                  # a level 0 user with a row is checked
    "lg_ipuserok": {"ipr": [(ALLOW, None)]},
    "lg_np1": {}, "lg_np2": {}, "lg_np3": {}, "lg_np4": {}, "lg_np5": {},   # NEWPASS
    "lg_sm1": {}, "lg_sm2": {"maxlogins": 2}, "lg_sm3": {"maxlogins": 2}, "lg_sm4": {"maxlogins": 2},   # SUSPENDME
    "lg_nt": {"notices": ["Saved notice one: your channel was reviewed.",
                          "Saved notice two with {braces} and a quote ' and unicode café ☃ #x.",
                          "Saved notice three " + "z" * 200]},
    "lg_nta": {"level": 1, "ipr": [(ALLOW, None)], "notices": ["Saved notice for an admin."]},
    "lg_fr": {"language": 2},
    "lg_fraud": {"flags": FRAUD},
    "lg_hide": {"flags": AUTOHIDE},
    "lg_noadm": {"level": 500, "flags": NOADMIN, "ipr": [(ALLOW, None)]},
    "lg_alumni": {"level": 500, "flags": ALUMNI},
    "lg_sp": {"password": "two words here"},               # the password is the rest of the line
    "lg_q": {"password": "o'neil\\x;--"},                  # characters SQL would mind
    "lg_cs": {},                                           # the user name's case
    "lg_toolongname1": {},                                 # 15 characters: the mesh refuses an account this long (R5)
}
DEFAULT_PW = "Pw-{name}-1"


def password_of(name):
    return USERS[name].get("password", DEFAULT_PW.format(name=name))


def totp_key_of(name):
    return new_totp_key(name)


def q(s):
    return "'" + s.replace("'", "''") + "'"


def sql():
    out = ["-- BEGIN login seed (generated by tools/cservice-diff/seedgen.py; do not edit by hand)",
           "-- Phase 3 login stage users: passwords in GNUWorld's salted MD5 form, TOTP keys in base32, levels on '*', IPRs,",
           "-- saved notices. The fixed variables lower the failed-login limits so the alert and the cap are reachable.",
           "UPDATE variables SET contents = '2' WHERE var_name = 'FAILED_LOGINS';",
           "UPDATE variables SET contents = '2' WHERE var_name = 'MAX_FAILED_LOGINS';"]
    now = "EXTRACT(EPOCH FROM NOW())::int"
    for name, u in USERS.items():
        pw = gw_password(password_of(name), name=name)
        key = totp_key_of(name) if u.get("totp") else ""
        out.append(
            "INSERT INTO users (user_name, password, email, language_id, flags, maxlogins, totp_key, last_updated, "
            f"last_updated_by) VALUES ({q(name)}, {q(pw)}, {q(name + '@example.test')}, {u.get('language', 1)}, "
            f"{u.get('flags', 0)}, {u.get('maxlogins', 1)}, {q(key)}, {now}, 'cservice-diff login seed');")
    out.append("")
    out.append("-- levels on '*'")
    for name, u in USERS.items():
        if u.get("level"):
            out.append(
                "INSERT INTO levels (channel_id, user_id, access, flags, added, added_by, last_modif, last_modif_by, "
                f"last_updated) SELECT c.id, u.id, {u['level']}, 0, {now}, 'seed', {now}, 'seed', {now} "
                f"FROM channels c, users u WHERE c.name = '*' AND u.user_name = {q(name)};")
    out.append("")
    out.append("-- IP restrictions (type 1; expiry NULL or 0 is permanent)")
    for name, u in USERS.items():
        for value, exp in u.get("ipr", []):
            expiry = "0" if exp is None else f"{now} + ({exp})"
            out.append(
                "INSERT INTO ip_restrict (user_id, added, added_by, type, value, last_updated, last_used, expiry, "
                f"description) SELECT u.id, {now}, 1, 1, {q(value)}, {now}, 0, {expiry}, 'login seed' "
                f"FROM users u WHERE u.user_name = {q(name)};")
    out.append("")
    out.append("-- saved notices")
    for name, u in USERS.items():
        for i, text in enumerate(u.get("notices", [])):
            out.append(
                "INSERT INTO notices (user_id, message, last_updated) SELECT u.id, "
                f"{q(text)}, {now} - {100 - i} FROM users u WHERE u.user_name = {q(name)};")
    out.append("-- END login seed")
    return "\n".join(out) + "\n"


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--check", metavar="SEED_SQL", help="compare the generated block with the one in this seed file")
    ap.add_argument("--update", metavar="SEED_SQL", help="replace the block in this seed file (or append it)")
    args = ap.parse_args()
    block = sql()
    if args.check or args.update:
        path = args.check or args.update
        text = open(path).read()
        b, e = text.find("-- BEGIN login seed"), text.find("-- END login seed")
        have = text[b:text.find("\n", e) + 1] if b >= 0 and e >= 0 else None
        if args.check:
            ok = have == block
            print("seed block up to date" if ok else "seed block differs from seedgen.py's output")
            sys.exit(0 if ok else 1)
        new = text[:b] + block + text[text.find("\n", e) + 1:] if have else text.rstrip("\n") + "\n\n" + block
        open(path, "w").write(new)
        return
    sys.stdout.write(block)


if __name__ == "__main__":
    main()
