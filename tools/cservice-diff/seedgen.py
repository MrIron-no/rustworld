#!/usr/bin/env python3
"""Helpers for the phase 3 login stage of the differential run, and the generator of its seed rows.

The block also holds the phase 4 read stage's rows (users `rd_*`, channels `#rd-*`, their levels, lastseen rows, userlog
and channellog rows; `READ_*` below); the unit tests' `seeded_database` stops before the block and does not load them.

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
# Phase 4 read stage. `lastseen`: (days ago, hostmask, ip) for a users_lastseen row (a user without it has none);
# `level` is the access on `*` (admins get the ALLOW IP restriction so they can log in).
HM = "{n}!{n}@rd-{n}.example.test"
READ_USERS = {
    "rd_a1": {"level": 1, "ipr": [(ALLOW, None)], "lastseen": (1, "", "")},
    "rd_a500": {"level": 500, "ipr": [(ALLOW, None)], "lastseen": (2, "", "")},
    "rd_a800": {"level": 800, "ipr": [(ALLOW, None)], "lastseen": (3, "", "")},
    "rd_a950": {"level": 950, "ipr": [(ALLOW, None)], "lastseen": (4, "", "")},
    "rd_u0": {"lastseen": (5, "rdu0!rdident@rd-u0.example.test", "198.51.100.7")},     # plain, no access anywhere
    "rd_own": {"lastseen": (6, "rdown!own@rd-own.example.test", "198.51.100.8")},
    "rd_mgr": {"lastseen": (7, "rdmgr!mgr@rd-mgr.example.test", "198.51.100.9")},
    "rd_op": {"lastseen": (8, "rdop!op@rd-op.example.test", "198.51.100.10")},
    "rd_vo": {"lastseen": (9, "rdvo!vo@rd-vo.example.test", "198.51.100.11")},
    "rd_inv": {"flags": 0x04, "lastseen": (10, "rdinv!inv@rd-inv.example.test", "198.51.100.12")},
    "rd_fraud": {"flags": FRAUD, "lastseen": (11, "rdfraud!fr@rd-fraud.example.test", "198.51.100.13")},
    "rd_cmt": {"lastseen": (12, "rdcmt!cmt@rd-cmt.example.test", "198.51.100.14")},
    "rd_nols": {},                                                                       # no users_lastseen row
    "rd_susp": {"lastseen": (13, "rdsusp!susp@rd-susp.example.test", "198.51.100.15")},  # a suspended level
    "rd_gsusp": {"flags": GLOBAL_SUSPEND, "lastseen": (14, "rdgsusp!gs@rd-gsusp.example.test", "198.51.100.16")},
    "rd_ai": {"lastseen": (15, "rdai!ai@rd-ai.example.test", "198.51.100.17")},          # AUTOINVITE
    "rd_unsusp": {"lastseen": (16, "rdunsusp!us@rd-unsusp.example.test", "198.51.100.18")},   # was unsuspended
    "rd_web": {"flags": GLOBAL_SUSPEND, "lastseen": (17, "rdweb!web@rd-web.example.test", "198.51.100.19")},  # [Web] suspension
    "rd_oper": {"flags": 0x100, "lastseen": (18, "rdoper!op@rd-oper.example.test", "198.51.100.20")},   # F_OPER
    "rd_noadm": {"level": 600, "flags": NOADMIN, "ipr": [(ALLOW, None)], "lastseen": (19, "", "")},
    "rd_alumni": {"level": 600, "flags": ALUMNI, "ipr": [(ALLOW, None)], "lastseen": (19, "", "")},
    "rd_c100": {"lastseen": (20, "", "")},   # coder channel (#coder-com) levels: the VERIFY bands (S4)
    "rd_c199": {"lastseen": (20, "", "")},
    "rd_c200": {"lastseen": (20, "", "")},
    "rd_c399": {"lastseen": (20, "", "")},
    "rd_c400": {"lastseen": (20, "", "")},
    "rd_c498": {"lastseen": (20, "", "")},
    "rd_c499": {"lastseen": (20, "", "")},
    "rd_c1000": {"lastseen": (20, "", "")},
    "rd_sc1": {"lastseen": (21, "rdsc1!sc@rd-sc1.example.test", "198.51.100.31")},   # SHOWCOMMANDS per level (#rd-lv<N>)
    "rd_sc2": {"lastseen": (21, "rdsc2!sc@rd-sc2.example.test", "198.51.100.32")},
    "rd_sc3": {"lastseen": (21, "rdsc3!sc@rd-sc3.example.test", "198.51.100.33")},
}
USERS.update(READ_USERS)
SC_LEVELS = {"rd_sc1": [1, 25, 42, 50, 75, 100, 200], "rd_sc2": [400, 450, 500, 600, 750, 800, 900], "rd_sc3": [1000]}

# Channels: name: dict(flags, description, url, keywords, comment, welcome, userflags, extra columns, registered days
# ago; a purged channel has registered_ts 0). Levels: (channel, user, access, levels.flags, suspension) where the
# suspension is None or (expires offset in seconds from now, suspend_level, by, reason).
SUSP = 0x10
READ_CHANNELS = {
    "#rd-main": {"flags": 0x10000 | 0x80000 | 0x200000 | 0x01000000 | 0x02000000 | 0x200 | 0x800 | 0x08000000 | 0x00800000,
                 "description": "Read stage main channel", "url": "http://rd.example.test/main", "keywords": "alpha beta gamma",
                 "comment": "An administrative comment on the channel", "welcome": "Welcome to #rd-main, read the rules",
                 "userflags": 1, "no_take": 2, "flood_pro": 5, "limit_offset": 5, "limit_period": 30, "limit_grace": 2,
                 "limit_max": 50, "limit_joinmax": 4, "limit_joinsecs": 2, "limit_joinperiod": 200, "mass_deop_pro": 4,
                 "days": 40},
    "#rd-susp": {"flags": SUSP, "description": "A suspended channel", "days": 20},
    "#rd-special": {"flags": 0x02 | 0x01, "description": "A special channel", "keywords": "special", "days": 90},
    "#rd-purged": {"flags": 0, "description": "A purged channel", "days": None},
    "#rd-flags": {"flags": 0x01 | 0x20 | 0x40 | 0x80 | 0x100 | 0x400 | 0x20000 | 0x00040000 | 0x04000000,
                  "description": "Channel with the rarer flags", "welcome": "", "userflags": 2, "no_take": 1, "days": 5},
    "#rd-noforce": {"flags": 0x00400000, "description": "NOFORCE: FORCE needs 1000", "days": 8},
    "#rd-many": {"flags": 0, "description": "More than fifteen levels", "days": 30},
    "#rd-15": {"flags": 0, "description": "Exactly fifteen levels", "days": 30},
}
FILLERS = ["lg_u0", "lg_a1", "lg_a899", "lg_a900", "lg_a950", "lg_fail", "lg_fail2", "lg_cap", "lg_susp", "lg_eq", "lg_eq2",
           "lg_again", "lg_cert", "lg_ml1", "lg_ml2", "lg_ml3", "lg_totp", "lg_np1", "lg_np2", "lg_sm1"]
READ_LEVELS = [
    ("#rd-main", "rd_own", 500, 1, None), ("#rd-main", "rd_mgr", 450, 0x21, None), ("#rd-main", "rd_op", 200, 1, None),
    ("#rd-main", "rd_vo", 100, 8, None), ("#rd-main", "rd_inv", 50, 0, None), ("#rd-main", "rd_fraud", 20, 0, None),
    ("#rd-main", "rd_cmt", 30, 0, None), ("#rd-main", "rd_nols", 40, 0, None),
    ("#rd-main", "rd_susp", 150, 1, (86400 * 30, 150, "rd_own", "Suspended for the read stage")),
    ("#rd-main", "rd_unsusp", 120, 0, (-86400, 120, "rd_own", "An expired suspension")),
    ("#rd-main", "rd_gsusp", 60, 0, None), ("#rd-main", "rd_ai", 75, 0x20, None),
    ("#rd-main", "rd_u0", 1, 0, None), ("#rd-main", "rd_a800", 100, 8, None),   # a tie with rd_vo at 100
    ("#rd-main", "rd_c100", 100, 0, None),
    ("#rd-susp", "rd_own", 500, 0, None), ("#rd-susp", "rd_mgr", 400, 1, None),
    ("#rd-special", "rd_own", 500, 0, None), ("#rd-special", "rd_op", 100, 1, None),
    ("#rd-purged", "rd_own", 500, 0, None), ("#rd-purged", "rd_mgr", 300, 1, None),
    ("#rd-flags", "rd_own", 500, 0, None), ("#rd-flags", "rd_vo", 200, 8, None),
    # the coder channel #coder-com (loaded by GNUWorld's addme data): the VERIFY bands
    ("#coder-com", "rd_c100", 100, 0, None), ("#coder-com", "rd_c199", 199, 0, None), ("#coder-com", "rd_c200", 200, 0, None),
    ("#coder-com", "rd_c399", 399, 0, None), ("#coder-com", "rd_c400", 400, 0, None), ("#coder-com", "rd_c498", 498, 0, None),
    ("#coder-com", "rd_c499", 499, 0, None), ("#coder-com", "rd_c1000", 1000, 0, None),
]
for _u, _lv in SC_LEVELS.items():
    for _n in _lv:
        READ_CHANNELS[f"#rd-lv{_n}"] = {"flags": 0, "description": f"SHOWCOMMANDS at {_n}", "days": 10}
        READ_LEVELS.append((f"#rd-lv{_n}", _u, _n, 0, None))
# 20 fillers on #rd-many (access 100 + 10 * (i // 2): pairs of equal levels, S11) and 15 on #rd-15
# (levels equal in pairs at the top, but the 15th and 16th entries differ, so the cut at 15 does not fall inside a tie)
MANY = [300, 300, 290, 290, 280, 280, 270, 270, 260, 260, 250, 250, 240, 230, 220, 210, 200, 190, 180, 170]
FIFTEEN = [100, 100, 90, 90, 80, 80, 70, 60, 50, 50, 40, 30, 20, 10, 5]
READ_LEVELS += [("#rd-many", u, MANY[i], (1 if i % 3 == 0 else 8 if i % 3 == 1 else 0), None) for i, u in enumerate(FILLERS)]
READ_LEVELS += [("#rd-15", u, FIFTEEN[i], 0, None) for i, u in enumerate(FILLERS[:15])]
# userlog: (user, event, message, seconds ago); 1 suspension, 2 unsuspension, 5 admin comment
READ_USERLOG = [
    ("rd_cmt", 5, "first admin comment", 86400 * 5), ("rd_cmt", 5, "second admin comment", 86400 * 4),
    ("rd_cmt", 5, "third admin comment (with a ' quote)", 86400 * 3), ("rd_cmt", 5, "fourth admin comment, the oldest shown no more", 86400 * 2),
    ("rd_gsusp", 1, "Abusing the services", 86400 * 7),
    ("rd_web", 1, "[Web]: someadmin Spamming from the web form", 86400 * 6),
    ("rd_unsusp", 2, "[Web]: otheradmin Apologised, restored", 86400 * 8),
    ("rd_susp", 1, "An old suspension of the user (the user is not suspended now)", 86400 * 30),
]
# channellog: (channel, event, message, seconds ago)
READ_CHANLOG = [
    ("#rd-susp", 19, "Suspended for abuse of the channel", 86400 * 3),
    ("#rd-purged", 8, "Purged: the channel was idle for 90 days", 86400 * 15),
    ("#rd-purged", 8, "Purged again: no manager", 86400 * 2),
    ("#rd-main", 9, "A comment for the channel log", 86400 * 4),
]

# Phase 5 presence stage (`presence.py`): users `pr_*` (the admins, level 1 on `*` and the allowed address, are exempt from
# the flood checks, so they can send commands right after their LOGIN; the others are the recipients of automatic modes)
# and the channels `#pr-*`, all with the same levels (PR_LEVELS), mass_deop_pro 0 (MASSDEOPPRO is phase 9) and every
# one AUTOJOIN but the `#pr-n*` ones (X is not in them) and `#pr-idle-*`, see PR_CHANNELS.
PR_USERS = {
    "pr_own": {"level": 1, "ipr": [(ALLOW, None)]}, "pr_mgr": {"level": 1, "ipr": [(ALLOW, None)]},
    "pr_op": {"level": 1, "ipr": [(ALLOW, None)]}, "pr_v25": {"level": 1, "ipr": [(ALLOW, None)]},
    "pr_lo": {"level": 1, "ipr": [(ALLOW, None)]}, "pr_ai": {"level": 1, "ipr": [(ALLOW, None)]},
    "pr_vo": {}, "pr_ao": {}, "pr_avl": {}, "pr_sus": {}, "pr_none": {}, "pr_tsus": {}, "pr_str": {},
}
USERS.update(PR_USERS)
AJ, NOOP, STRICT, SUSPEND, AUTOTOPIC, OPLOG, FLOATLIM, SPECIAL = 0x200000, 0x40000, 0x20000, 0x10, 0x80000, 0x08000000, 0x200, 0x03
# (user, access, levels.flags, suspension): levels.flags 1 AUTOOP, 8 AUTOVOICE, 0x20 AUTOINVITE
PR_LEVELS = [
    ("pr_own", 500, 1, None), ("pr_mgr", 450, 0, None), ("pr_op", 200, 1, None), ("pr_vo", 100, 8, None),
    ("pr_ao", 150, 9, None), ("pr_avl", 60, 8, None), ("pr_v25", 25, 0, None), ("pr_lo", 10, 0, None),
    ("pr_sus", 300, 1, (86400 * 30, 300, "pr_own", "Suspended for the presence stage")),
    ("pr_ai", 100, 0x21, None), ("pr_tsus", 200, 1, None), ("pr_str", 99, 1, None),
]
PR_CHANNELS = {
    "#pr-aj": {"flags": AJ, "channel_mode": "+nt", "description": "Presence channel"},
    "#pr-mode": {"flags": AJ, "channel_mode": "+ntmC", "description": "Stored modes"},
    "#pr-key": {"flags": AJ, "channel_mode": "+ntk sekret", "description": "A stored key (T16)"},
    "#pr-fl": {"flags": AJ | FLOATLIM, "channel_mode": "+ntl 25", "description": "FLOATLIM leaves the limit out"},
    "#pr-topic": {"flags": AJ | AUTOTOPIC, "description": "Presence autotopic", "url": "http://pr.example.test/t"},
    "#pr-topic2": {"flags": AJ | AUTOTOPIC, "description": "Second autotopic channel"},
    "#pr-noop": {"flags": AJ | NOOP, "description": "NOOP"},
    "#pr-strict": {"flags": AJ | STRICT, "description": "STRICTOP"},
    "#pr-susp": {"flags": AJ | SUSPEND, "description": "Suspended channel"},
    "#pr-flipn": {"flags": AJ, "description": "NOOP turned on while X runs"},
    "#pr-flips": {"flags": AJ, "description": "STRICTOP turned on while X runs"},
    "#pr-flipx": {"flags": AJ, "description": "SUSPEND turned on while X runs"},
    "#pr-flipu": {"flags": AJ, "description": "A user suspended while logged in"},
    "#pr-oplog": {"flags": AJ | OPLOG, "description": "OPLOG"},
    "#pr-cmd": {"flags": AJ, "description": "Commands"},
    "#pr-mode2": {"flags": AJ, "description": "MODE and CLEARMODE"},
    "#pr-kick": {"flags": AJ, "description": "KICK"},
    "#pr-inv": {"flags": AJ, "description": "INVITE"},
    "#pr-inv2": {"flags": AJ, "description": "INVITE"},
    "#pr-topic3": {"flags": AJ, "description": "TOPIC"},
    "#pr-deopx": {"flags": AJ, "description": "X is deopped"},
    "#pr-na": {"flags": 0, "description": "Registered, X not in it"},
    "#pr-nb": {"flags": 0, "description": "Registered, X not in it (JOIN, PART)"},
    "#pr-nc": {"flags": 0, "description": "Registered, X not in it (client joins)"},
    "#pr-idle-a": {"flags": AJ, "description": "Unused: parted when idle"},
    "#pr-idle-b": {"flags": AJ, "description": "Kept used by a command"},
    "#pr-idle-c": {"flags": AJ | SPECIAL, "description": "SPECIAL: never parted"},
    "#pr-idle-d": {"flags": AJ, "description": "Kept used by channel messages"},
    "#pr-idle-e": {"flags": AJ, "description": "Joined once by a client, then unused: its PART is seen"},
}
PR_IDLE = [c for c in PR_CHANNELS if c.startswith("#pr-idle")]

# Phase 6 acl stage (`aclstage.py`, `diff.py --acl-only`): the access-list commands ADDUSER, REMUSER, MODINFO, SUSPEND,
# UNSUSPEND and ADDCOMMENT. Users `ac_*`, channels `#ac-*`.
#  - senders on the standard channels: ac_o500 (the channel manager), ac_e450 ... ac_e99 (admins of level 1 on `*` with the
#    allowed address: exempt from the flood checks, so they can send many commands) and ac_p400 ... ac_p99 (plain users: the
#    flood limits apply, 31 s after the LOGIN);
#  - targets on the standard channels (AC_TARGETS) and suspended levels (AC_SUSP);
#  - ac_n01 ...: registered, no access anywhere (ADDUSER's targets); ac_noadd: NOADDUSER;
#  - admin senders on `*` (ac_a1 ... ac_a800), admin targets and the global suspension's targets (AC_ADMIN_TARGETS).
NOADDUSER = 0x200
AC_SENDERS = [("ac_o500", 500, False), ("ac_e450", 450, True), ("ac_e400", 400, True), ("ac_e399", 399, True), ("ac_e100", 100, True),
              ("ac_e99", 99, True), ("ac_p400", 400, False), ("ac_p399", 399, False), ("ac_p100", 100, False), ("ac_p99", 99, False)]
AC_STD = ["#ac-add", "#ac-uf1", "#ac-uf2", "#ac-rem", "#ac-mod", "#ac-susp", "#ac-uns", "#ac-notes", "#ac-chsusp", "#ac-strict"]
# (name, access, levels.flags): the same rows on every channel of AC_TARGET_CHANNELS
AC_TARGETS = ([(f"ac_t{a}{x}", a, f) for a in (50, 100, 200, 300, 399) for x, f in zip("abcd", (1, 8, 0, 0))]
              + [("ac_t400a", 400, 0), ("ac_t450a", 450, 0), ("ac_t10a", 10, 0), ("ac_t10b", 10, 0), ("ac_t25a", 25, 0), ("ac_t25b", 25, 0),
                 ("ac_t60a", 60, 0), ("ac_t60b", 60, 0), ("ac_t60c", 60, 0), ("ac_t60d", 60, 0), ("ac_t60e", 60, 0), ("ac_t60f", 60, 0),
                 ("ac_t70a", 70, 0), ("ac_t70b", 70, 0), ("ac_t70c", 70, 0), ("ac_t70d", 70, 0), ("ac_t70e", 70, 0), ("ac_t70f", 70, 0),
                 ("ac_t70g", 70, 0), ("ac_t70h", 70, 0)])
AC_TARGET_CHANNELS = ["#ac-rem", "#ac-mod", "#ac-uf1", "#ac-uf2", "#ac-susp", "#ac-uns", "#ac-strict", "#ac-chsusp"]
# suspended levels (access, levels.flags, (expiry offset, suspend_level, by, reason)) on #ac-susp, #ac-uns and #ac-strict
AC_SUSP = {
    "ac_sus01": (100, 0, (777777, 100, "ac_o500", "Suspended for the acl stage")),
    "ac_sus02": (100, 0, (777777, 450, "ac_o500", "Suspended at a higher level")),
    "ac_sus03": (100, 0, (-777777, 100, "ac_o500", "An expired suspension")),
    "ac_sus04": (400, 0, (777777, 400, "ac_o500", "A suspended level 400")),
    "ac_sus05": (100, 0, (0, 0, "", "Stale reason")),
    "ac_sus06": (100, 0, (777777, 100, "ac_o500", "To be unsuspended with a reason")),
    "ac_sus07": (100, 0, (777777, 100, "ac_o500", "To be unsuspended with a short reason")),
    "ac_sus08": (100, 0, (777777, 100, "ac_o500", "To be unsuspended with a long reason")),
    "ac_sus09": (100, 0, (777777, 100, "ac_o500", "To be unsuspended with no reason")),
    "ac_sus10": (100, 0, (777777, 100, "ac_o500", "To be cancelled by SUSPEND 0")),
    "ac_sus11": (100, 0, (777777, 450, "ac_o500", "Cancelled by SUSPEND 0 at a higher level")),
    "ac_sus12": (100, 0, (777777, 100, "ac_o500", "Cancelled by SUSPEND 0 with a short reason")),
    "ac_sus13": (100, 0, (777777, 100, "ac_o500", "Already suspended, SUSPEND again")),
    "ac_sus14": (100, 0, (777777, 100, "ac_o500", "Unsuspended by a manager's note")),
    "ac_sus15": (100, 0, (777777, 100, "ac_o500", "Unsuspended by a level 100")),
}
AC_SUSP_CHANNELS = ["#ac-susp", "#ac-uns", "#ac-strict"]
AC_ADMINS = {"ac_a1": 1, "ac_a599": 599, "ac_a600": 600, "ac_a749": 749, "ac_a750": 750, "ac_a799": 799, "ac_a800": 800}
# admin targets: (access on `*`, flags). Online ones log in (the allowed address).
AC_ADMIN_TARGETS = {
    "ac_xm1": (100, 0), "ac_xm2": (100, 0), "ac_xm3": (300, 0), "ac_xm4": (800, 0), "ac_xr1": (600, 0), "ac_xr2": (800, 0), "ac_xr3": (100, 0),
    "ac_xr4": (100, 0), "ac_xs1": (100, 0), "ac_xs2": (100, 0), "ac_xs3": (700, 0), "ac_xu1": (100, 0), "ac_xu2": (100, 0),
    "ac_xu3": (100, 0), "ac_xu4": (100, 0),
    "ac_g01": (0, 0), "ac_g02": (0, 0), "ac_g03": (0, 0), "ac_g04": (0, 0), "ac_g05": (0, 0), "ac_g749": (749, 0), "ac_g750": (750, 0),
    "ac_g800": (800, 0), "ac_g200": (0, 0),
    "ac_gs1": (0, GLOBAL_SUSPEND), "ac_gs2": (0, GLOBAL_SUSPEND), "ac_gs3": (0, GLOBAL_SUSPEND), "ac_gs4": (0, GLOBAL_SUSPEND),
    "ac_c01": (0, 0), "ac_c02": (0, 0),
    "ac_tp1": (0, TOTP_ENABLED), "ac_tp2": (0, 0), "ac_tp3": (0, TOTP_ENABLED),
}
AC_EXTRA = {"ac_noadd": NOADDUSER, "ac_gsu": GLOBAL_SUSPEND, "ac_ls": 0, "ac_ow2": 0}
AC_USERS = {}
for _n, _lv, _ex in AC_SENDERS:
    AC_USERS[_n] = {"level": 1, "ipr": [(ALLOW, None)]} if _ex else {}
for _n, _lv in AC_ADMINS.items():
    AC_USERS[_n] = {"level": _lv, "ipr": [(ALLOW, None)]}
for _n, (_lv, _fl) in AC_ADMIN_TARGETS.items():
    AC_USERS[_n] = {"flags": _fl}
    if _lv:
        AC_USERS[_n].update({"level": _lv, "ipr": [(ALLOW, None)]})
for _n, _fl in AC_EXTRA.items():
    AC_USERS[_n] = {"flags": _fl}
for _i in range(1, 25):
    AC_USERS[f"ac_n{_i:02d}"] = {}
for _n, *_ in AC_TARGETS:
    AC_USERS[_n] = {}
for _n in AC_SUSP:
    AC_USERS[_n] = {}
USERS.update(AC_USERS)
# channels: name -> (flags, userflags, channel_mode)
AC_CHANNELS = {c: (0, 0, "") for c in AC_STD}
AC_CHANNELS["#ac-uf1"] = (0, 1, "")
AC_CHANNELS["#ac-uf2"] = (0, 2, "")
AC_CHANNELS["#ac-chsusp"] = (SUSP, 0, "")
AC_CHANNELS["#ac-strict"] = (0x20000 | 0x200000, 0, "+nt")   # STRICTOP, AUTOJOIN
AC_CHANNELS["#ac-off"] = (0, 0, "")                         # the manager (ac_ow2) is never logged in
AC_LEVELS = []   # (channel, user, access, levels.flags, suspension)
for _c in AC_STD:
    for _n, _lv, _ex in AC_SENDERS:
        AC_LEVELS.append((_c, _n, _lv, 1 if _c == "#ac-strict" and _n == "ac_o500" else 0, None))
for _c in AC_TARGET_CHANNELS:
    for _n, _a, _f in AC_TARGETS:
        AC_LEVELS.append((_c, _n, _a, _f, None))
for _c in AC_SUSP_CHANNELS:
    for _n, (_a, _f, _s) in AC_SUSP.items():
        AC_LEVELS.append((_c, _n, _a, _f, _s))
AC_LEVELS += [("#ac-add", "ac_d100", 100, 0, None), ("#ac-add", "ac_ls", 400, 0, (777777, 400, "ac_o500", "A level suspended: the sender")),
              ("#ac-add", "ac_gsu", 400, 0, None), ("#ac-chsusp", "ac_ls", 400, 0, None)]
AC_LEVELS += [("#ac-off", "ac_ow2", 500, 0, None), ("#ac-off", "ac_e400", 400, 0, None), ("#ac-off", "ac_t100a", 100, 1, None),
              ("#ac-off", "ac_t200a", 200, 0, None), ("#ac-off", "ac_t300a", 300, 0, None), ("#ac-off", "ac_t60a", 60, 0, None),
              ("#ac-off", "ac_t60b", 60, 0, None), ("#ac-off", "ac_t60c", 60, 0, None)]
# #ac-strict also holds the users the deop scenarios watch: autoop levels
AC_LEVELS += [("#ac-strict", "ac_g200", 200, 1, None)]
for _n in ("ac_ls", "ac_gsu", "ac_ow2"):
    AC_USERS[_n] = USERS[_n]
AC_USERS["ac_d100"] = USERS["ac_d100"] = {}

# Phase 7 SET stage (`setstage.py`, `diff.py --set-only`): users `set_*`, channels `#set-*`.
#  - channel senders on every SET channel at 449, 450, 499 and 500: `set_e*` (admins of level 1 on `*` with the allowed address,
#    exempt from the flood checks) and the plain `set_p450` and `set_p500` (the flood limits apply, 31 s after the LOGIN);
#  - `set_o200` (auto-op) and `set_v100` (auto-voice) are the members the NOOP, STRICTOP and SUSPEND deops are seen on;
#  - admin senders on `*` at the edges of the admin options (SET_ADMINS), an alumnus and a user with F_NOADMIN;
#  - the user options' users: `set_x*` (exempt, one scenario each), plain `set_pl*`, a user with a fingerprint and one without,
#    the NOPURGE targets `set_npt*`.
SET_SENDERS = [("set_e449", 449, True), ("set_e450", 450, True), ("set_e499", 499, True), ("set_e500", 500, True),
               ("set_p450", 450, False), ("set_p500", 500, False)]
SET_ADMINS = {f"set_a{_n}": _n for _n in (1, 500, 501, 599, 600, 749, 750, 799, 800, 999, 1000)}
SET_MEMBERS = [("set_o200", 200, 1), ("set_v100", 100, 8)]
SET_CHANNELS = {   # name: (flags, userflags, channel_mode, description)
    "#set-noop": (0, 0, "", "SET NOOP"), "#set-strict": (0, 0, "", "SET STRICTOP"), "#set-oplog": (0, 0, "", "SET OPLOG"),
    "#set-topic": (0, 0, "", "SET AUTOTOPIC"), "#set-join": (0, 0, "", "SET AUTOJOIN"), "#set-uf": (0, 0, "", "SET USERFLAGS"),
    "#set-mode": (0, 0, "", "SET MODE"), "#set-float": (0x200, 0, "+ntl 25", "SET MODE on a FLOATLIM channel"),
    "#set-desc": (0, 0, "", "SET DESCRIPTION"), "#set-url": (0, 0, "", "SET URL"), "#set-adm": (0, 0, "", "Admin flags"),
    "#set-adm2": (0, 0, "", "Admin flags, second channel"), "#set-susp": (0, 0, "", "SET SUSPEND"), "#set-force": (0, 0, "", "SET NOFORCE"),
    "#set-locked": (0x100, 0, "", "A LOCKED channel"), "#set-misc": (0, 0, "", "Unknown and phase 9 options"),
    "#set-chsusp": (SUSP, 0, "", "A suspended channel"), "#set-comment": (0, 0, "", "SET COMMENT"), "#set-plain": (0, 0, "", "Plain senders"),
    "#set-lockmgr": (0x100, 0, "", "LOCKED, settings by managers"),
}
SET_USERS = {}
for _n, _lv, _ex in SET_SENDERS:
    SET_USERS[_n] = {"level": 1, "ipr": [(ALLOW, None)]} if _ex else {}
for _n, _lv in SET_ADMINS.items():
    SET_USERS[_n] = {"level": _lv, "ipr": [(ALLOW, None)]}
SET_USERS["set_alum"] = {"level": 600, "flags": ALUMNI, "ipr": [(ALLOW, None)]}
SET_USERS["set_noadm"] = {"level": 1000, "flags": NOADMIN, "ipr": [(ALLOW, None)]}
for _n, _lv, _fl in SET_MEMBERS:
    SET_USERS[_n] = {}
for _i in range(1, 9):
    SET_USERS[f"set_x{_i}"] = {"level": 1, "ipr": [(ALLOW, None)]}      # exempt users of the user options
SET_USERS["set_xfr"] = {"level": 1, "ipr": [(ALLOW, None)], "language": 2}   # an account in French
SET_USERS["set_certno"] = {"level": 1, "ipr": [(ALLOW, None)]}               # no fingerprint
SET_USERS["set_certfp"] = {"level": 1, "ipr": [(ALLOW, None)], "fp": ["ab:cd:ef:01:23:45:67:89"]}
SET_USERS["set_certon"] = {"level": 1, "flags": CERTONLY, "ipr": [(ALLOW, None)], "fp": ["12:34:56:78:9a:bc:de:f0"]}   # F_CERTONLY set
SET_USERS["set_npadm"] = {"level": 1, "ipr": [(ALLOW, None)]}               # NOPURGE's sender (admin level 1)
SET_USERS["set_da1"] = {"level": 1, "ipr": [(ALLOW, None)]}                 # DISABLEAUTH at the lowest admin level
SET_USERS["set_daoff"] = {"level": 600, "flags": NOADMIN, "ipr": [(ALLOW, None)]}   # F_NOADMIN already: DISABLEAUTH OFF
for _i in range(1, 7):
    SET_USERS[f"set_pl{_i}"] = {}                                           # plain: no admin level
SET_USERS["set_npt1"] = {}
SET_USERS["set_npt2"] = {}
SET_USERS["set_npt3"] = {"flags": 0x20}                                     # F_NOPURGE already
USERS.update(SET_USERS)
SET_LEVELS = []   # (channel, user, access, levels.flags)
for _c in SET_CHANNELS:
    for _n, _lv, _ex in SET_SENDERS:
        SET_LEVELS.append((_c, _n, _lv, 0))
    for _n, _lv, _fl in SET_MEMBERS:
        SET_LEVELS.append((_c, _n, _lv, _fl))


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

    out.append("")
    out.append("-- phase 4 read stage: users_lastseen rows (a trigger of the schema makes one for every user: set them, and")
    out.append("-- delete the rows of the users that are to have none)")
    for name, u in READ_USERS.items():
        if "lastseen" in u:
            days, hm, ip = u["lastseen"]
            out.append(
                f"UPDATE users_lastseen SET last_seen = {now} - {days * 86400}, last_hostmask = {q(hm)}, last_ip = {q(ip)}, "
                f"last_updated = {now} WHERE user_id = (SELECT id FROM users WHERE user_name = {q(name)});")
        else:
            out.append(f"DELETE FROM users_lastseen WHERE user_id = (SELECT id FROM users WHERE user_name = {q(name)});")
    out.append("")
    out.append("-- phase 4 read stage: channels")
    for name, c in READ_CHANNELS.items():
        cols = {"flags": c.get("flags", 0), "description": q(c.get("description", "")), "channel_ts": now,
                "registered_ts": "0" if c["days"] is None else f"{now} - {c['days'] * 86400}", "last_updated": now}
        for k in ("url", "keywords", "comment", "welcome"):
            if k in c:
                cols[k] = q(c[k])
        for k in ("userflags", "no_take", "flood_pro", "limit_offset", "limit_period", "limit_grace", "limit_max",
                  "limit_joinmax", "limit_joinsecs", "limit_joinperiod", "mass_deop_pro"):
            if k in c:
                cols[k] = c[k]
        out.append(f"INSERT INTO channels (name, {', '.join(cols)}) VALUES ({q(name)}, {', '.join(str(v) for v in cols.values())});")
    out.append("")
    out.append("-- phase 4 read stage: levels")
    for ch, user, access, flags, susp in READ_LEVELS:
        se, sl, sb, sr = (f"{now} + ({susp[0]})", susp[1], q(susp[2]), q(susp[3])) if susp else ("0", 0, "NULL", "NULL")
        out.append(
            "INSERT INTO levels (channel_id, user_id, access, flags, suspend_expires, suspend_level, suspend_by, suspend_reason, "
            f"added, added_by, last_modif, last_modif_by, last_updated) SELECT c.id, u.id, {access}, {flags}, {se}, {sl}, {sb}, {sr}, "
            f"{now} - 86400 * 3, 'seed-adder', {now} - 7200, 'seed-modifier', {now} FROM channels c, users u "
            f"WHERE c.name = {q(ch)} AND u.user_name = {q(user)};")
    out.append("")
    out.append("-- phase 5 presence stage: channels (mass_deop_pro 0) and their levels")
    for name, c in PR_CHANNELS.items():
        cols = {"flags": c["flags"], "description": q(c.get("description", "")), "channel_ts": now,
                "registered_ts": f"{now} - 86400 * 20", "last_updated": now, "mass_deop_pro": 0}
        if "url" in c:
            cols["url"] = q(c["url"])
        if "channel_mode" in c:
            cols["channel_mode"] = q(c["channel_mode"])
        out.append(f"INSERT INTO channels (name, {', '.join(cols)}) VALUES ({q(name)}, {', '.join(str(v) for v in cols.values())});")
    for ch in PR_CHANNELS:
        for user, access, flags, susp in PR_LEVELS:
            if user == "pr_ai" and ch not in ("#pr-inv", "#pr-inv2"):
                flags = 0  # AUTOINVITE only where the invite scenario looks for it
            se, sl, sb, sr = (f"{now} + ({susp[0]})", susp[1], q(susp[2]), q(susp[3])) if susp else ("0", 0, "NULL", "NULL")
            out.append(
                "INSERT INTO levels (channel_id, user_id, access, flags, suspend_expires, suspend_level, suspend_by, suspend_reason, "
                f"added, added_by, last_modif, last_modif_by, last_updated) SELECT c.id, u.id, {access}, {flags}, {se}, {sl}, {sb}, {sr}, "
                f"{now} - 86400 * 3, 'seed-adder', {now} - 7200, 'seed-modifier', {now} FROM channels c, users u "
                f"WHERE c.name = {q(ch)} AND u.user_name = {q(user)};")
    out.append("")
    out.append("-- phase 4 read stage: userlog and channellog")
    for user, ev, msg, ago in READ_USERLOG:
        out.append(f"INSERT INTO userlog (ts, user_id, event, message, last_updated) SELECT {now} - {ago}, u.id, {ev}, {q(msg)}, {now} "
                   f"FROM users u WHERE u.user_name = {q(user)};")
    for ch, ev, msg, ago in READ_CHANLOG:
        out.append(f"INSERT INTO channellog (ts, channelid, event, message, last_updated) SELECT {now} - {ago}, c.id, {ev}, {q(msg)}, {now} "
                   f"FROM channels c WHERE c.name = {q(ch)};")
    out.append("")
    out.append("-- phase 6 acl stage: channels and levels")
    for name, (fl, uf, mode) in AC_CHANNELS.items():
        cols = {"flags": fl, "description": q("Acl stage channel"), "channel_ts": now, "registered_ts": f"{now} - 86400 * 20",
                "last_updated": now, "mass_deop_pro": 0, "userflags": uf}
        if mode:
            cols["channel_mode"] = q(mode)
        out.append(f"INSERT INTO channels (name, {', '.join(cols)}) VALUES ({q(name)}, {', '.join(str(v) for v in cols.values())});")
    for ch, user, access, flags, susp in AC_LEVELS:
        se, sl, sb, sr = ((f"{now} + ({susp[0]})" if susp[0] else "0"), susp[1], (q(susp[2]) if susp[2] else "NULL"), q(susp[3])) if susp else ("0", 0, "NULL", "NULL")
        out.append(
            "INSERT INTO levels (channel_id, user_id, access, flags, suspend_expires, suspend_level, suspend_by, suspend_reason, "
            f"added, added_by, last_modif, last_modif_by, last_updated) SELECT c.id, u.id, {access}, {flags}, {se}, {sl}, {sb}, {sr}, "
            f"{now} - 86400 * 3, 'seed-adder', {now} - 7200, 'seed-modifier', {now} FROM channels c, users u "
            f"WHERE c.name = {q(ch)} AND u.user_name = {q(user)};")
    out.append("")
    out.append("-- phase 7 SET stage: fingerprints, channels and levels")
    for name, u in SET_USERS.items():
        for i, fp in enumerate(u.get("fp", [])):
            out.append(f"INSERT INTO users_fingerprints (user_id, fingerprint, added_ts, added_by, note) SELECT u.id, {q(fp)}, {now}, "
                       f"'seed', 'set seed' FROM users u WHERE u.user_name = {q(name)};")
    for name, (fl, uf, mode, desc) in SET_CHANNELS.items():
        cols = {"flags": fl, "description": q(desc), "channel_ts": now, "registered_ts": f"{now} - 86400 * 20",
                "last_updated": now, "mass_deop_pro": 0, "userflags": uf}
        if mode:
            cols["channel_mode"] = q(mode)
        out.append(f"INSERT INTO channels (name, {', '.join(cols)}) VALUES ({q(name)}, {', '.join(str(v) for v in cols.values())});")
    for ch, user, access, flags in SET_LEVELS:
        out.append(
            "INSERT INTO levels (channel_id, user_id, access, flags, suspend_expires, suspend_level, suspend_by, suspend_reason, "
            f"added, added_by, last_modif, last_modif_by, last_updated) SELECT c.id, u.id, {access}, {flags}, 0, 0, NULL, NULL, "
            f"{now} - 86400 * 3, 'seed-adder', {now} - 7200, 'seed-modifier', {now} FROM channels c, users u "
            f"WHERE c.name = {q(ch)} AND u.user_name = {q(user)};")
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
