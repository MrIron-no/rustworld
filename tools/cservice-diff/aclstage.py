"""The phase 6 access-list stage of the differential run (`diff.py --acl-only`, README.md "Stage 6").

ADDUSER, REMUSER, MODINFO, SUSPEND, UNSUSPEND and ADDCOMMENT, played on X and then on X2 (one side after the other, as the
read stage does), from users of several levels (`seedgen.AC_*`: users `ac_*`, channels `#ac-*`). Compared, per scenario:

- the notices each client got for every step: the sender's replies, the target's notices when it is online (a second client
  logged in as the target) and the channel manager's notes (`ac_o500`, online);
- the channel events an observer sees (MODE, KICK, JOIN, PART in the scenario's channels; the STRICTOP deop of SUSPEND and
  REMUSER, the global SUSPEND's deop);
- the account the mesh holds for the clients after the steps marked so (the global suspension's flags);
- the relay-channel lines;
- the rows each database holds afterwards (`levels` of the scenario's channels, `users` (flags), `userlog`, `notices`,
  `adminlog`), nicks replaced by the client's label and times near now by `<now>`, a suspension's expiry as `<now+N s>`.

A scenario step is `(label, text)` or `(label, text, options)`; `!connect`, `!quit`, `!join #chan` (a raw JOIN) and `!snap`
(the rows are read here instead of at the end, for a scenario that undoes its own writes at the end) are the pseudo-steps.
Both services bind every client the mesh gives an account (Q9) and X reacts to the channel events of a client X2 is
serving, so a scenario that touches a STRICTOP channel ends by undoing its writes (X's cache is the database copy A, which
keeps the X half's writes while X2's half runs).
"""
import os
import re
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # python3 -I does not add the script's directory

import diff
import seedgen
from diff import GW, RW, Scn, psql_rows, DB_A, DB_B
from readstage import RSide, ReadStage, pw

# ---------------------------------------------------------------------------------------------------------------
# Normalisation

DUR = re.compile(r"(\d+) days?, (\d\d):(\d\d):(\d\d)")
DURS = [60, 120, 600, 1800, 2700, 3600, 5400, 7200, 10800, 86400, 172800, 604800, 2592000, 31536000, 32140800]


def mask_dur(text):
    """prettyDuration `<n> days, hh:mm:ss` of a suspension (`now - duration` seen from `now`): the two halves' clocks run
    a second or two apart, so the time is rounded to the minute."""
    def f(m):
        total = int(m.group(1)) * 86400 + int(m.group(2)) * 3600 + int(m.group(3)) * 60 + int(m.group(4))
        total = (total + 30) // 60 * 60
        return f"{total // 86400}d {total % 86400 // 3600:02d}:{total % 3600 // 60:02d}"
    return DUR.sub(f, text)


def j10(kind, g, r):
    """J10: the gateway's J10 link carries no account flags from GNUWorld (README stage 2): only the mesh flags differ."""
    if kind != "mesh":
        return None
    strip = lambda ls: [re.sub(r", \d+\)$", ")", l) for l in ls]
    return "J10" if strip(g) == strip(r) else None


# Tagged rules for the reply, event and row comparisons: (tag, fn(g, r) -> (g, r) or None). Filled as the run explains
# differences; each tag names a row of specs/cservice-deviations.md.
def rule_r7(g, r):
    """R7: GNUWorld sets F_LOGGEDIN (0x02) in `users.flags` of a user that logs in through it (and keeps it); X2 does not."""
    def f(ls):
        return [re.sub(r"flags=0x([0-9a-f]+)", lambda m: f"flags={int(m.group(1), 16) & ~0x02:#06x}", l) if l.split(": ", 1)[-1].startswith("flags=0x") else l
                for l in ls]
    ng, nr = f(g), f(r)
    return (ng, nr) if (ng != g or nr != r) else None


def rule_u7(g, r):
    """U7: X's trim of a user's saved notices (`DELETE FROM notices WHERE last_updated IN (SELECT MIN(last_updated) ...)`, cs:6608-6611)
    has no `user_id` in its outer condition, so it also deletes every other user's notice of that second. X's rows (and the
    notices a later LOGIN shows) are then a subset of X2's, which keeps them: the lines X lacks are dropped from X2's side."""
    if not g or len(g) >= len(r):
        return None
    it = iter(r)
    if not all(any(l == x for x in it) for l in g):  # g is a subsequence of r
        return None
    return g, list(g)




def relay_verdict(gw, rw):
    """Relay-channel lines: B2 (GNUWorld's trailing NUL or space), R28 (the stray `)`), S6 (an adminlog INSERT of an argument
    list over 255 bytes fails in X, which tells the relay channel; X2 cuts the arguments and writes the row)."""
    if gw == rw:
        return "same", []
    tags = []
    g = [l for l in gw if "value too long for type character varying(255)" not in l]
    if g != gw:
        tags.append("S6")
    stripped = [l.rstrip("\x00 ") for l in g]
    if stripped != g:
        tags.append("B2")
    fixed = [re.sub(r"(has authenticated (?:with TOTP )?at level \d+)\)$", r"\1", l) for l in stripped]
    if fixed != stripped:
        tags.append("R28")
    return ("expected" if fixed == rw else "unexpected"), tags


def rule_s6_adminlog(g, r):
    """S6: an `adminlog` row whose arguments pass 255 bytes is lost in X (the INSERT fails) and written cut to 255 by X2."""
    pat = re.compile(r"^(\S+): (\S+) '(.*)' by ")
    extra = [l for l in r if l not in g]
    cut = [l for l in extra if (m := pat.match(l)) and len(m.group(3).encode()) == 255]
    if not cut:
        return None
    nr = [l for l in r if l not in cut]
    return (g, nr) if nr == g else None


RULES = [("R7", rule_r7), ("U7", rule_u7), ("S6", rule_s6_adminlog)]


# The user's decisions of 2026-12-28 (U4a-U4e, U4i) make X2 differ from X on purpose. These rules see the step (or, for
# the rows, the scenario's steps): (tag, fn(g, r, kind, step, steps) -> (g, r) or None), `steps` the scenario's
# [(label, text, opts)].
STEP = re.compile(r"^\d+\. (\S+): (.*)$")
ZERO_SUSPEND = re.compile(r"^SUSPEND\s+([#*]\S*)\s+(\S+)\s+0+[smhd]?(?:\s|$)", re.I)
CHAN_UNSUSPEND = re.compile(r"^UNSUSPEND\s+([#*]\S*)\s+(\S+)(?:\s+(\S.*))?$", re.I)
GLOBAL_UNSUSPEND = re.compile(r"^UNSUSPEND\s+([^#*\s]\S*)\s+(\S.*)$", re.I)
AUTOMODE = re.compile(r"^MODINFO\s+([#*]\S*)\s+AUTOMODE\s+(\S+)\s+(OP|VOICE|NONE)\b", re.I)
TOTP_OFF = re.compile(r"^MODINFO\s+(\S+)\s+TOTP\s+OFF\b", re.I)
LEVEL_KEY = re.compile(r"^(\S+)/(\S+): ")


def step_of(step):
    """`<n>. <label>: <text>` as (label, text); (None, "") for a rows comparison."""
    m = STEP.match(step)
    return (m.group(1), m.group(2)) if m else (None, "")


def targets(steps, pat, groups=(1, 2)):
    """The (lower-cased) groups of `pat` over the scenario's step texts."""
    out = set()
    for st in steps:
        m = pat.match(st[1])
        if m:
            out.add(tuple((m.group(i) or "").lower() for i in groups))
    return out


def level_key(line):
    m = LEVEL_KEY.match(line)
    return (m.group(1).lower(), m.group(2).lower()) if m else None


def user_key(line):
    return line.split(":", 1)[0].lower()


def rule_u4a(g, r, kind, step, steps):
    """U4a: UNSUSPEND by a client not logged in: X follows the not-logged-in notice with `no_longer_auth` (74), X2 does
    not."""
    lab, text = step_of(step)
    if kind != "replies" or not text.upper().startswith("UNSUSPEND"):
        return None
    ng = [l for l in g if not re.match(re.escape(lab) + r": NOTICE .*authori[sz]ed with me", l)]
    return (ng, r) if ng != g else None


def rule_u4b(g, r, kind, step, steps):
    """U4b: X2 stores UNSUSPEND's reason, X does not: the channel form's level keeps it as `suspend_reason` (expiry 0),
    the global form's `userlog` row (event 2) has it before ` (By <user>)`. X2's reason is dropped from those rows."""
    if kind == "db:levels":
        keys = {(c, u) for c, u, why in targets(steps, CHAN_UNSUSPEND, (1, 2, 3)) if why}
        pat = re.compile(r"(susp_expires=0 susp_level=\S+ susp_by='' susp_reason=)('(?:[^'\\]|\\.)*'|\"(?:[^\"\\]|\\.)*\")")
        nr = [pat.sub(r"\1''", l) if level_key(l) in keys else l for l in r]
    elif kind == "db:userlog":
        users = {u for u, _ in targets(steps, GLOBAL_UNSUSPEND)}
        nr = [re.sub(r"event=2 message=(['\"]).*? \(By ", r"event=2 message=\1 (By ", l) if user_key(l) in users else l for l in r]
    else:
        return None
    return (g, nr) if nr != r else None


def rule_u4c(g, r, kind, step, steps):
    """U4c: SUSPEND with a duration of 0 cancels the suspension in X; X2 refuses it as an invalid duration (true, so an
    admin's gets its adminlog row where X's refusal had none). The rows of its targets (levels, saved notes) are left
    out of the comparison, and the adminlog rows of such a SUSPEND."""
    lab, text = step_of(step)
    if kind == "replies":
        if ZERO_SUSPEND.match(text) and r == [f"{lab}: NOTICE Invalid suspend duration."]:
            return list(r), r
        return None
    zero = targets(steps, ZERO_SUSPEND)
    if not zero:
        return None
    if kind == "db:levels":
        drop = lambda l: level_key(l) in zero
    elif kind == "db:notices":
        drop = lambda l: user_key(l) in {u for _, u in zero}
    elif kind == "db:adminlog":
        def drop(l):
            m = re.match(r"^\S+: SUSPEND (['\"])(.*?)\1 by ", l)
            return bool(m and ZERO_SUSPEND.match("SUSPEND " + m.group(2)))
    else:
        return None
    ng, nr = [l for l in g if not drop(l)], [l for l in r if not drop(l)]
    return (ng, nr) if (ng, nr) != (g, r) else None


def rule_u4d(g, r, kind, step, steps):
    """U4d: MODINFO INVITE ON/OFF and AUTOMODE OP/VOICE/NONE succeed in X2 (an admin's adminlog row) where X returns
    false, and X2's AUTOMODE sets `last_modif` and `last_modif_by` as ACCESS does: X2's extra adminlog rows are dropped
    and the last change of an AUTOMODE target's level is taken from X's row."""
    if kind == "db:adminlog":
        pat = re.compile(r"^\S+: MODINFO (['\"])\S+ (INVITE|AUTOMODE) ", re.I)
        nr = [l for l in r if not (pat.match(l) and l not in g)]
    elif kind == "db:levels":
        keys = targets(steps, AUTOMODE)
        tail = {level_key(l): l[l.index(" last_modif="):] for l in g if level_key(l) in keys and " last_modif=" in l}
        nr = [l[:l.index(" last_modif=")] + tail[level_key(l)] if level_key(l) in tail and " last_modif=" in l else l for l in r]
    else:
        return None
    return (g, nr) if nr != r else None


def rule_u4e(g, r, kind, step, steps):
    """U4e: X2 refuses MODINFO TOTP OFF with `enable_totp` off (the diff run's X2 has it off), "TOTP Authentication is
    not enabled", where X turns TOTP off (or says it is off already, or failed): the reply, the target's `users` row
    (flags and last update taken from X's) and X's adminlog row of the command."""
    lab, text = step_of(step)
    if kind == "replies":
        if (TOTP_OFF.match(text) and r == [f"{lab}: NOTICE TOTP Authentication is not enabled"] and len(g) == 1
                and re.match(re.escape(lab) + r": NOTICE (TOTP Authentication (already )?disabled for|Failed to disable totp for) ", g[0])):
            return list(r), r
        return None
    if kind == "db:users":
        users = {u for (u,) in targets(steps, TOTP_OFF, (1,))}
        mine = {user_key(l): l for l in g if user_key(l) in users}
        nr = [mine.get(user_key(l), l) for l in r]
    elif kind == "db:adminlog":
        pat = re.compile(r"^\S+: MODINFO (['\"])\S+ TOTP OFF\b", re.I)
        ng = [l for l in g if not (pat.match(l) and l not in r)]
        return (ng, r) if ng != g else None
    else:
        return None
    return (g, nr) if nr != r else None


def rule_u4i(g, r, kind, step, steps):
    """U4i: the channel UNSUSPEND of a target without a level: X says `not_registered` (73) with the target's name, X2
    `doesnt_have_access` (75)."""
    lab, text = step_of(step)
    m = CHAN_UNSUSPEND.match(text)
    if kind != "replies" or not m or len(g) != 1 or len(r) != 1:
        return None
    mg = re.match(re.escape(lab) + r": NOTICE I don't know who (\S+) is\.$", g[0])
    mr = re.match(re.escape(lab) + r": NOTICE (\S+) doesn't appear to have access in (\S+)\.$", r[0])
    if mg and mr and mg.group(1) == mr.group(1) and mr.group(2).lower() == m.group(1).lower():
        return list(r), r
    return None


DECISION_RULES = [("U4a", rule_u4a), ("U4b", rule_u4b), ("U4c", rule_u4c), ("U4d", rule_u4d), ("U4e", rule_u4e),
                  ("U4i", rule_u4i)]
_CASE_STEPS = {}


def case_steps(case, cumulative=False):
    """The steps of scenario `case` (empty for an unknown one); cumulative: those of every scenario up to and including it (the rows
    a scenario leaves in the databases stay for the later ones, so a difference an earlier scenario made on purpose shows in theirs)."""
    if not _CASE_STEPS:
        _CASE_STEPS.update({sc.name: sc.steps for sc in acl_scenarios()})
    if not cumulative:
        return _CASE_STEPS.get(case, [])
    out = []
    for name, steps in _CASE_STEPS.items():
        out += steps
        if name == case:
            return out
    return []


def acl_normalise(g, r, kind="replies", step="", case=""):
    g = [mask_dur(l).rstrip() for l in g]
    r = [mask_dur(l).rstrip() for l in r]
    if g == r:
        return "same", [], g, r
    tags = []
    for tag, fn in RULES:
        if tag == "U7" and not (kind == "db:notices" or (kind == "replies" and " LOGIN " in step)):
            continue  # only the saved notices and the LOGIN that shows them
        res = fn(g, r)
        if res:
            g, r = res
            tags.append(tag)
    steps = case_steps(case, kind.startswith("db:")) if case else []
    for tag, fn in DECISION_RULES:
        if g == r:
            break
        res = fn(g, r, kind, step, steps)
        if res:
            g, r = res
            tags.append(tag)
    if g != r and kind == "db:notices":   # X's notice trim (U7) after the decisions took their rows out
        res = rule_u7(g, r)
        if res:
            g, r = res
            tags.append("U7")
    return ("expected" if g == r else "unexpected"), tags, g, r


# ---------------------------------------------------------------------------------------------------------------
# Scenarios

EXEMPT = {"Admin"} | {u for u, d in seedgen.USERS.items() if d.get("level") and not d.get("flags", 0) & (seedgen.NOADMIN | seedgen.ALUMNI)}


def scn(name, clients, steps, chans=(), users=(), mesh=False):
    """clients: {label: user | None}; steps: [(label, text[, opts])]. Every login comes first; if a plain (flood-limited)
    client sends commands a 31 s wait follows the logins. `users`: users not logged in whose rows are compared too."""
    out, opts, logged, user_of = [], {}, [], {}
    for lab, user in clients.items():
        opts[lab], user_of[lab] = {}, user
        if user:
            assert user in seedgen.USERS, f"{name}: {user} is not in the seed"
            logged.append(user)
            out.append((lab, f"LOGIN {user} {pw(user)}", {}))
        else:
            out.append((lab, "!connect", {}))
    sends = [s for s in steps if not s[1].startswith("!")]
    need = any(user_of.get(s[0]) and user_of[s[0]] not in EXEMPT for s in sends)
    first = True
    for s in steps:
        o = dict(s[2]) if len(s) > 2 else {}
        if first and need and not s[1].startswith("!"):
            o["wait"] = o.get("wait", 0) + 31
            first = False
        out.append((s[0], s[1], o))
    for u in users:
        assert u in seedgen.USERS, f"{name}: {u} is not in the seed"
    sc = Scn(name, list(dict.fromkeys(logged + list(users))), out, clients=opts, group="acl")
    sc.chans = list(chans)
    sc.watch = [lab for lab, u in user_of.items() if lab.startswith("obs")]
    return sc


def acl_scenarios():
    S = []
    add = S.append
    W = lambda text, **o: text  # readability

    # ADDUSER --------------------------------------------------------------------------------------------------
    add(scn("add-usage", {"q": None, "e4": "ac_e400"}, [
        ("q", "ADDUSER"), ("q", "ADDUSER #ac-add"), ("q", "ADDUSER #ac-add ac_n01"), ("q", "ADDUSER #ac-add ac_n01 100"),
        ("e4", "ADDUSER"), ("e4", "ADDUSER #ac-add ac_n01"), ("e4", "ADDUSER #ac-add ac_n01 100 extra words after the level"),
        ("e4", "adduser #AC-ADD AC_N02 100"),
    ], chans=["#ac-add"], users=["ac_n01", "ac_n02"]))
    add(scn("add-levels", {"p3": "ac_p399", "p4": "ac_p400", "o": "ac_o500", "n": "ac_n03"}, [
        ("p3", "ADDUSER #ac-add ac_n03 50"),
        ("p4", "ADDUSER #ac-add ac_n03 400"), ("p4", "ADDUSER #ac-add ac_n03 0"), ("p4", "ADDUSER #ac-add ac_n03 abc"),
        ("p4", "ADDUSER #ac-add ac_n03 399"), ("p4", "ADDUSER #ac-add ac_n03 50"),
        ("o", "ADDUSER #ac-add ac_n04 499"), ("o", "ADDUSER #ac-add ac_n05 500"), ("o", "ADDUSER #ac-add ac_n05 1"),
    ], chans=["#ac-add"], users=["ac_n04", "ac_n05"]))
    add(scn("add-boundaries", {"e4": "ac_e400", "e45": "ac_e450", "e3": "ac_e399"}, [
        ("e3", "ADDUSER #ac-add ac_n06 50"), ("e4", "ADDUSER #ac-add ac_n06 399"), ("e4", "ADDUSER #ac-add ac_n07 1"),
        ("e4", "ADDUSER #ac-add ac_n08 -1"), ("e4", "ADDUSER #ac-add ac_n08 99999999999"), ("e45", "ADDUSER #ac-add ac_n08 449"),
        ("e45", "ADDUSER #ac-add ac_n09 450"), ("e45", "ADDUSER #ac-add ac_n09 1000"), ("e4", "ADDUSER #ac-add ac_n09 12x"),
    ], chans=["#ac-add"], users=["ac_n06", "ac_n07", "ac_n08", "ac_n09"]))
    add(scn("add-errors", {"e4": "ac_e400"}, [
        ("e4", "ADDUSER #ac-add nobodyhere 100"), ("e4", "ADDUSER #ac-add ac_d100 50"), ("e4", "ADDUSER #ac-add ac_noadd 50"),
        ("e4", "ADDUSER #nosuch ac_n10 50"), ("e4", "ADDUSER ac-add ac_n10 50"), ("e4", "ADDUSER #ac-add AC_N10 25"),
        ("e4", "ADDUSER #ac-add ac_n10 30"), ("e4", "ADDUSER #ac-add ac_e400 10"),
    ], chans=["#ac-add"], users=["ac_noadd", "ac_n10"]))
    add(scn("add-sender-suspended", {"ls": "ac_ls", "gsu": "ac_gsu", "e4": "ac_e400"}, [
        ("ls", "ADDUSER #ac-add ac_n11 10"), ("gsu", "ADDUSER #ac-add ac_n11 10"), ("e4", "ADDUSER #ac-chsusp ac_n11 10"),
        ("e4", "ADDUSER #ac-add ac_n11 10"),
    ], chans=["#ac-add", "#ac-chsusp"], users=["ac_n11"]))
    add(scn("add-flags", {"e4": "ac_e400", "o": "ac_o500", "n7": "ac_n12", "n8": "ac_n13"}, [
        ("e4", "ADDUSER #ac-uf1 ac_n12 100"), ("e4", "ADDUSER #ac-uf2 ac_n13 100"), ("e4", "ADDUSER #ac-add ac_n14 100"),
        ("e4", "ADDUSER #ac-uf1 ac_n14 25"),
    ], chans=["#ac-uf1", "#ac-uf2", "#ac-add"], users=["ac_n14"]))
    add(scn("add-star", {"a8": "ac_a800", "a7": "ac_a799", "n": "ac_n15", "e4": "ac_e400"}, [
        ("e4", "ADDUSER * ac_n15 10"), ("a7", "ADDUSER * ac_n15 100"), ("a8", "ADDUSER * ac_n15 800"), ("a8", "ADDUSER * ac_n15 1000"),
        ("a8", "ADDUSER * ac_n15 799"), ("a8", "ADDUSER * ac_n16 1"), ("a8", "ADDUSER * ac_n15 5"),
    ], chans=["*"], users=["ac_n16"]))
    add(scn("add-manager-offline", {"e4": "ac_e400"}, [
        ("e4", "ADDUSER #ac-off ac_n17 50"), ("e4", "ADDUSER #ac-off ac_n18 50"), ("e4", "REMUSER #ac-off ac_n17"),
    ], chans=["#ac-off"], users=["ac_ow2", "ac_n17", "ac_n18"]))
    notes = []
    for i in range(5):
        notes += [("e4", "ADDUSER #ac-off ac_n19 50", {"wait": 1.1}), ("e4", "REMUSER #ac-off ac_n19", {"wait": 1.1})]
    add(scn("notes-trim", {"e4": "ac_e400"}, notes, chans=["#ac-off"], users=["ac_ow2", "ac_n19"]))

    # REMUSER --------------------------------------------------------------------------------------------------
    add(scn("rem-usage", {"q": None, "e4": "ac_e400"}, [
        ("q", "REMUSER"), ("q", "REMUSER #ac-rem"), ("q", "REMUSER #ac-rem ac_t50a"), ("e4", "REMUSER"), ("e4", "REMUSER #ac-rem"),
        ("e4", "REMUSER #nosuch ac_t50a"), ("e4", "REMUSER #ac-rem nobodyhere"), ("e4", "remuser #AC-REM AC_T50A extra"),
    ], chans=["#ac-rem"], users=["ac_t50a"]))
    add(scn("rem-levels", {"p3": "ac_p399", "e4": "ac_e400", "o": "ac_o500", "t": "ac_t300a"}, [
        ("p3", "REMUSER #ac-rem ac_t50b"), ("p3", "REMUSER #ac-rem nobodyhere"), ("p3", "REMUSER #ac-rem ac_p399"),
        ("e4", "REMUSER #ac-rem ac_t400a"), ("e4", "REMUSER #ac-rem ac_t450a"), ("e4", "REMUSER #ac-rem ac_n20"),
        ("e4", "REMUSER #ac-rem ac_t300a"), ("e4", "REMUSER #ac-rem ac_e400"),
        ("o", "REMUSER #ac-rem ac_o500"), ("o", "REMUSER #ac-rem ac_t399a"), ("o", "REMUSER #ac-rem ac_e450"),
    ], chans=["#ac-rem"], users=["ac_t50b", "ac_t400a", "ac_t450a", "ac_t399a", "ac_n20"]))
    add(scn("rem-star", {"a8": "ac_a800", "a7": "ac_a799", "x1": "ac_xr1", "e4": "ac_e400"}, [
        ("e4", "REMUSER * ac_xr3"), ("a7", "REMUSER * ac_xr1"), ("a8", "REMUSER * ac_xr2"), ("a8", "REMUSER * ac_xr1"),
        ("a8", "REMUSER * ac_xr3"), ("a8", "REMUSER * ac_a800"), ("a7", "REMUSER * ac_a799"), ("a8", "REMUSER * ac_xr4 extra"),
    ], chans=["*"], users=["ac_xr2", "ac_xr3", "ac_xr4"]))

    # MODINFO --------------------------------------------------------------------------------------------------
    add(scn("mod-usage", {"q": None, "e4": "ac_e400"}, [
        ("q", "MODINFO"), ("q", "MODINFO #ac-mod"), ("q", "MODINFO #ac-mod ACCESS"), ("q", "MODINFO #ac-mod ACCESS ac_t50a"),
        ("q", "MODINFO #ac-mod BOGUS ac_t50a 5"), ("q", "MODINFO #ac-mod ACCESS ac_t50a 60"), ("q", "MODINFO #ac-mod INVITE ON"),
        ("e4", "MODINFO #ac-mod INVITE"), ("e4", "MODINFO #ac-mod AUTOMODE ac_t50a"), ("e4", "MODINFO #ac-mod bogus ac_t50a 5"),
        ("e4", "modinfo #nosuch ACCESS ac_t50a 5"), ("e4", "MODINFO #nosuch INVITE ON"), ("e4", "MODINFO #nosuch TOTP OFF"),
    ], chans=["#ac-mod"]))
    add(scn("mod-access", {"p3": "ac_p399", "e4": "ac_e400", "o": "ac_o500", "t3": "ac_t300a"}, [
        ("p3", "MODINFO #ac-mod ACCESS ac_t50a 60"),
        ("e4", "MODINFO #ac-mod ACCESS nobodyhere 50"), ("e4", "MODINFO #ac-mod ACCESS ac_n21 50"),
        ("e4", "MODINFO #ac-mod ACCESS ac_t400a 50"), ("e4", "MODINFO #ac-mod ACCESS ac_t450a 50"),
        ("e4", "MODINFO #ac-mod ACCESS ac_t300a 0"), ("e4", "MODINFO #ac-mod ACCESS ac_t300a abc"),
        ("e4", "MODINFO #ac-mod ACCESS ac_t300a 1000"), ("e4", "MODINFO #ac-mod ACCESS ac_t300a 400"),
        ("e4", "MODINFO #ac-mod ACCESS ac_t300a 399"), ("e4", "modinfo #AC-MOD access AC_T300A 350 extra"),
        ("e4", "MODINFO #ac-mod ACCESS ac_t200a 20"), ("e4", "MODINFO #ac-mod ACCESS ac_t100b 10"),
        ("e4", "MODINFO #ac-mod ACCESS ac_t100a 25"), ("e4", "MODINFO #ac-mod ACCESS ac_t200b 99"), ("e4", "MODINFO #ac-mod ACCESS ac_t200b 100"),
        ("e4", "MODINFO #ac-mod ACCESS ac_e400 100"), ("o", "MODINFO #ac-mod ACCESS ac_e450 300"), ("o", "MODINFO #ac-mod ACCESS ac_t399a 499"),
        ("o", "MODINFO #ac-mod ACCESS ac_t399b 500"),
    ], chans=["#ac-mod"], users=["ac_n21", "ac_t50a", "ac_t400a", "ac_t450a", "ac_t100a", "ac_t100b", "ac_t200a", "ac_t200b", "ac_t399a", "ac_t399b"]))
    add(scn("mod-access-flags", {"e4": "ac_e400"}, [
        ("e4", "MODINFO #ac-uf1 ACCESS ac_t50c 150"), ("e4", "MODINFO #ac-uf1 ACCESS ac_t50c 50"), ("e4", "MODINFO #ac-uf1 ACCESS ac_t50c 99"),
        ("e4", "MODINFO #ac-uf1 ACCESS ac_t50d 100"), ("e4", "MODINFO #ac-uf1 ACCESS ac_t50a 300"),
        ("e4", "MODINFO #ac-uf2 ACCESS ac_t50c 30"), ("e4", "MODINFO #ac-uf2 ACCESS ac_t50c 24"), ("e4", "MODINFO #ac-uf2 ACCESS ac_t50b 20"),
        ("e4", "MODINFO #ac-uf2 ACCESS ac_t100c 300"), ("e4", "MODINFO #ac-uf2 ACCESS ac_t100a 200"),
        ("e4", "MODINFO #ac-susp ACCESS ac_sus05 90"), ("e4", "MODINFO #ac-susp ACCESS ac_sus01 90"), ("e4", "MODINFO #ac-susp ACCESS ac_sus03 90"),
    ], chans=["#ac-uf1", "#ac-uf2", "#ac-susp"], users=[]))
    add(scn("mod-automode", {"e4": "ac_e400", "a8": "ac_a800", "t": "ac_t100c"}, [
        ("e4", "MODINFO #ac-mod AUTOMODE ac_t100c OP"), ("e4", "MODINFO #ac-mod AUTOMODE ac_t100c VOICE"),
        ("e4", "MODINFO #ac-mod AUTOMODE ac_t100c NONE"), ("e4", "MODINFO #ac-mod AUTOMODE ac_t100c bogus"),
        ("e4", "modinfo #ac-mod automode ac_t100d op"), ("e4", "MODINFO #ac-mod AUTOMODE ac_t400a OP"),
        ("e4", "MODINFO #ac-mod AUTOMODE ac_t450a OP"), ("e4", "MODINFO #ac-mod AUTOMODE ac_e400 OP"),
        ("e4", "MODINFO #ac-mod AUTOMODE nobodyhere OP"), ("e4", "MODINFO #ac-mod AUTOMODE ac_n22 OP"),
        ("e4", "MODINFO * AUTOMODE ac_xm1 OP"), ("a8", "MODINFO * AUTOMODE ac_xm1 OP"), ("a8", "MODINFO * AUTOMODE ac_xm1 bogus"),
    ], chans=["#ac-mod", "*"], users=["ac_t100d", "ac_t400a", "ac_t450a", "ac_n22", "ac_xm1"]))
    add(scn("mod-invite", {"p1": "ac_p100", "n": "ac_n23", "a1": "ac_a1", "e4": "ac_e400"}, [
        ("p1", "MODINFO #ac-mod INVITE ON"), ("p1", "MODINFO #ac-mod INVITE OFF"), ("p1", "MODINFO #ac-mod INVITE bogus"),
        ("p1", "MODINFO * INVITE ON"), ("n", "MODINFO #ac-mod INVITE ON"), ("a1", "MODINFO * INVITE ON"),
        ("e4", "modinfo #ac-mod invite on"), ("e4", "MODINFO #ac-mod INVITE ON extra words"),
    ], chans=["#ac-mod", "*"], users=[]))
    add(scn("mod-star", {"a8": "ac_a800", "a7": "ac_a799", "x1": "ac_xm1"}, [
        ("a7", "MODINFO * ACCESS ac_xm2 50"), ("a8", "MODINFO * ACCESS ac_xm4 50"), ("a8", "MODINFO * ACCESS ac_xm3 800"),
        ("a8", "MODINFO * ACCESS ac_xm3 799"), ("a8", "MODINFO * ACCESS ac_xm1 50"), ("a8", "MODINFO * ACCESS ac_xm2 0"),
        ("a8", "MODINFO * ACCESS ac_a800 500"),
    ], chans=["*"], users=["ac_xm2", "ac_xm3", "ac_xm4"]))
    add(scn("mod-totp", {"a8": "ac_a800", "a7": "ac_a799", "p4": "ac_p400"}, [
        ("p4", "MODINFO ac_tp1 TOTP OFF"), ("a7", "MODINFO ac_tp1 TOTP OFF"), ("a8", "MODINFO ac_tp1 TOTP OFF"),
        ("a8", "MODINFO ac_tp1 TOTP OFF"), ("a8", "MODINFO ac_tp2 TOTP OFF"), ("a8", "MODINFO ac_tp3 TOTP ON"),
        ("a8", "MODINFO ac_tp3 TOTP maybe"), ("a8", "MODINFO ac_tp3 TOTP"), ("a8", "MODINFO nobodyhere TOTP OFF"),
        ("a8", "MODINFO ac_a800 TOTP OFF"), ("a8", "modinfo AC_TP3 totp off"),
    ], chans=[], users=["ac_tp1", "ac_tp2", "ac_tp3"]))

    # SUSPEND --------------------------------------------------------------------------------------------------
    sp = lambda t, rest: ("e4", f"SUSPEND #ac-susp {t} {rest}".rstrip())
    add(scn("susp-forms", {"e4": "ac_e400", "o": "ac_o500", "t": "ac_t60a", "t2": "ac_t60b"}, [
        sp("ac_t60a", ""), sp("ac_t60a", "abuse"), sp("ac_t60b", "30m flooding the channel"), sp("ac_t60c", "2d 300 spam spam"),
        sp("ac_t60d", "1d 50 x"), sp("ac_t60e", "1d 500 reasonable"), sp("ac_t60f", "1h"), sp("ac_t70a", "90 ninety minutes"),
        sp("ac_t70b", "45s short"), sp("ac_t70c", "400d too long"), sp("ac_t70d", "372d a year or so"), sp("ac_t70e", "373d one over"),
        sp("ac_t70f", "0 cancel"), sp("ac_t70g", "0 x"), sp("ac_t70h", "1h 77"), sp("ac_t70h", "1h again"),
        sp("ac_t50a", "1D Mixed Case Reason"), sp("ac_t50b", "1h 0 level zero"), sp("ac_t50c", "1h -5 negative level"),
        sp("ac_t50d", "5x not a time spec"), sp("ac_t25a", "1h 25 reason"), sp("ac_t25b", "1h 400"),
        sp("nobodyhere", "1h reason"), sp("ac_n24", "1h reason"), sp("ac_t400a", "1h reason"), sp("ac_t450a", "1h reason"),
        ("e4", "SUSPEND #nosuch ac_t50a 1h x"), ("e4", "SUSPEND #ac-susp ac_t60b 1h again"), sp("ac_sus13", "1h again"),
        sp("ac_sus10", "0 cancelling it"), sp("ac_sus11", "0 nope"), sp("ac_sus12", "0 x"), sp("ac_sus03", "1h after expiry"),
        sp("ac_t10a", "99999999999 huge"), sp("ac_t10b", "1y year"),
    ], chans=["#ac-susp"], users=[f"ac_t{x}" for x in ("60c", "60d", "60e", "60f", "70a", "70b", "70c", "70d", "70e", "70f", "70g", "70h",
                                                       "50a", "50b", "50c", "50d", "25a", "25b", "400a", "450a", "10a", "10b")] + ["ac_n24"]))
    add(scn("susp-plain", {"p1": "ac_p100", "p9": "ac_p99", "p4": "ac_p400", "t": "ac_t50a"}, [
        ("p9", "SUSPEND #ac-susp ac_t50a 1h reason"), ("p9", "SUSPEND ac_n24 abuse"),
        ("p1", "SUSPEND #ac-susp ac_t50a 1h plain reason"), ("p1", "SUSPEND #ac-susp ac_t100a 1h equal"),
        ("p1", "SUSPEND #ac-susp ac_t50b 5m 300 high level"), ("p1", "SUSPEND #ac-susp ac_t50b 5m again"),
        ("p4", "SUSPEND #ac-susp ac_t60a 4h by a plain 400"),
    ], chans=["#ac-susp"], users=["ac_t50b", "ac_t60a", "ac_t100a"]))
    add(scn("susp-star", {"a6": "ac_a600", "a5": "ac_a599", "x1": "ac_xs1", "e4": "ac_e400"}, [
        ("e4", "SUSPEND * ac_xs1 1h x"), ("a5", "SUSPEND * ac_xs1 1h x"), ("a6", "SUSPEND * ac_xs3 1h higher admin"),
        ("a6", "SUSPEND * ac_xs1 1h bad admin"), ("a6", "SUSPEND * ac_xs1 1h again"), ("a6", "SUSPEND * ac_xs2 2h 300 level three hundred"),
        ("a6", "SUSPEND * ac_xs2 0 cancel it"),
    ], chans=["*"], users=["ac_xs2", "ac_xs3"]))
    add(scn("susp-global", {"a7": "ac_a750", "a749": "ac_a749", "p4": "ac_p400", "a1": "ac_a1", "g1": "ac_g01"}, [
        ("p4", "SUSPEND ac_g01 not allowed"), ("a1", "SUSPEND ac_g01 not allowed"), ("a749", "SUSPEND ac_g01 not allowed"),
        ("a7", "SUSPEND ac_g01 abuse of the network", {"mesh": True}), ("a7", "SUSPEND ac_g01 again"), ("a7", "SUSPEND ac_g02 offline target with 'quote'"),
        ("a7", "SUSPEND nobodyhere reason"), ("a7", "SUSPEND ac_g749 an admin below"), ("a7", "SUSPEND ac_g750 equal"),
        ("a7", "SUSPEND ac_g800 higher"), ("a7", "SUSPEND ac_g03"), ("a7", "suspend AC_G04 mixed case"), ("a7", "SUSPEND ac_gs1 already flagged"),
    ], chans=[], users=["ac_g02", "ac_g749", "ac_g750", "ac_g800", "ac_g03", "ac_g04", "ac_gs1"]))
    add(scn("unsusp-global", {"a7": "ac_a750", "a749": "ac_a749", "a8": "ac_a800", "p4": "ac_p400", "g": "ac_gs1"}, [
        ("p4", "UNSUSPEND ac_gs3"), ("a749", "UNSUSPEND ac_gs3"), ("a7", "UNSUSPEND"), ("a7", "UNSUSPEND ac_gs1", {"mesh": True}),
        ("a7", "UNSUSPEND ac_gs1"), ("a7", "UNSUSPEND ac_gs2"), ("a7", "UNSUSPEND nobodyhere"), ("a7", "UNSUSPEND ac_g05"),
        ("a8", "unsuspend AC_GS3 ignored words"),
    ], chans=[], users=["ac_gs2", "ac_gs3", "ac_g05"]))

    # UNSUSPEND ------------------------------------------------------------------------------------------------
    up = lambda lab, t, rest="": (lab, f"UNSUSPEND #ac-uns {t} {rest}".rstrip())
    add(scn("unsusp-forms", {"q": None, "e4": "ac_e400", "e45": "ac_e450", "p9": "ac_p99", "p1": "ac_p100", "o": "ac_o500", "t": "ac_sus06"}, [
        ("q", "UNSUSPEND #ac-uns ac_sus01"), ("q", "UNSUSPEND"),
        ("e4", "UNSUSPEND #ac-uns"), ("e4", "UNSUSPEND #nosuch ac_sus01"), up("e4", "nobodyhere"), up("e4", "ac_n24"), up("e4", "ac_t50a"),
        up("e4", "ac_sus04"), up("e4", "ac_sus02"), up("e4", "ac_sus06", "cleared the matter"), up("e4", "ac_sus07", "x"),
        up("e4", "ac_sus08", "y" * 301), up("e4", "ac_sus08", "y" * 300), up("e4", "ac_sus09"), up("e4", "ac_sus03"), up("e4", "ac_sus05"),
        up("e45", "ac_sus14", "by 450"), up("p9", "ac_sus15"), up("p1", "ac_sus15"), up("e4", "ac_sus01", "AFTER"),
        ("e4", "UNSUSPEND ac-uns ac_sus02"),
    ], chans=["#ac-uns"], users=["ac_sus01", "ac_sus02", "ac_sus03", "ac_sus04", "ac_sus05", "ac_sus07", "ac_sus08", "ac_sus09", "ac_sus14", "ac_sus15", "ac_n24", "ac_t50a"]))
    add(scn("unsusp-star", {"a6": "ac_a600", "a8": "ac_a800", "a7": "ac_a799", "x1": "ac_xu1"}, [
        ("a6", "SUSPEND * ac_xu1 1h to be undone"), ("a6", "SUSPEND * ac_xu2 1h to be undone"), ("a7", "UNSUSPEND * ac_xu1"),
        ("a6", "UNSUSPEND * ac_xu1"), ("a8", "UNSUSPEND * ac_xu1"), ("a8", "UNSUSPEND * ac_xu2 with a reason"), ("a8", "UNSUSPEND * ac_xu3"),
    ], chans=["*"], users=["ac_xu2", "ac_xu3"]))

    # ADDCOMMENT -----------------------------------------------------------------------------------------------
    add(scn("addcomment", {"q": None, "a6": "ac_a600", "a5": "ac_a599", "p4": "ac_p400"}, [
        ("q", "ADDCOMMENT ac_c01 not logged in"), ("a6", "ADDCOMMENT"), ("a6", "ADDCOMMENT ac_c01 a plain comment"),
        ("a6", "ADDCOMMENT ac_c01"), ("a6", "ADDCOMMENT nobodyhere x"), ("a6", "ADDCOMMENT AC_C02 it's a 'quoted' 100% %s %n comment"),
        ("a5", "ADDCOMMENT ac_c02 too low"), ("p4", "ADDCOMMENT ac_c02 plain user"), ("a6", "addcomment ac_c02   spaced    words  "),
    ], chans=[], users=["ac_c01", "ac_c02"]))

    # STRICTOP -------------------------------------------------------------------------------------------------
    def strict(name, clients, steps, users=()):
        add(scn(name, clients, steps, chans=["#ac-strict"], users=users))
    strict("strict-susp", {"obs": None, "o": "ac_o500", "e45": "ac_e450", "t": "ac_t200a", "t2": "ac_t100a", "t3": "ac_t300a"}, [
        ("obs", "!join #ac-strict"), ("t", "!join #ac-strict"), ("t2", "!join #ac-strict"), ("t3", "!join #ac-strict"),
        ("e45", "SUSPEND #ac-strict ac_t200a 1h strict test"), ("e45", "REMUSER #ac-strict ac_t100a"),
        ("e45", "SUSPEND #ac-strict ac_t300a 0 cancel without a suspension"), ("e45", "SUSPEND #ac-strict ac_t300a 1h now"),
        ("e45", "UNSUSPEND #ac-strict ac_t200a undo"), ("e45", "UNSUSPEND #ac-strict ac_t300a undo"), ("e45", "!snap"),
        ("e45", "ADDUSER #ac-strict ac_t100a 100"), ("e45", "MODINFO #ac-strict AUTOMODE ac_t100a OP"),
    ])
    strict("strict-global", {"obs": None, "a7": "ac_a750", "g": "ac_g200", "t": "ac_t200a"}, [
        ("obs", "!join #ac-strict"), ("g", "!join #ac-strict"), ("t", "!join #ac-strict"),
        ("a7", "SUSPEND ac_g200 strict global", {"mesh": True}), ("a7", "UNSUSPEND ac_g200", {"mesh": True}),
    ], users=["ac_g200"])
    return S


# ---------------------------------------------------------------------------------------------------------------
# The stage

EVENT = re.compile(r"^:(\S+) (MODE|KICK|JOIN|PART) (#\S+)(?: (.*))?$")


class AclStage(ReadStage):
    def watch_marks(self, side, sc):
        return {lab: (side.clients[lab].mark() if lab in side.clients else 0) for lab in getattr(sc, "watch", [])}

    def events(self, side, sc, marks):
        out = set()
        for lab in getattr(sc, "watch", []):
            c = side.clients.get(lab)
            if not c:
                continue
            for _, line in c.since(marks.get(lab, 0)):
                m = EVENT.match(line)
                if not m or m.group(3).lower() not in {x.lower() for x in sc.chans}:
                    continue
                src = m.group(1).split("!", 1)[0]
                out.add(f"{lab} (event): " + side.norm(f"{src} {m.group(2)} {m.group(3)} {m.group(4) or ''}").rstrip())
        return sorted(out)

    def step(self, sc, side, n, label, text, opts):
        marks = self.watch_marks(side, sc)
        if text.startswith("!join "):
            if opts.get("wait"):
                time.sleep(opts["wait"])
            c = side.client(label, sc.clients.get(label))
            marks = self.watch_marks(side, sc)
            c.send("JOIN " + text.split(" ", 1)[1])
            time.sleep(2.5)
            return f"{n}. {label}: {text}", self.events(side, sc, marks), None
        name, rep, mesh = super().step(sc, side, n, label, text, opts)
        return name, rep + self.events(side, sc, marks), mesh

    def play(self, sc, side, obs):
        mark_obs = obs.mark()
        steps, meshes, snap = [], [], None
        cont = DB_A if side.svc == GW else DB_B
        try:
            for n, st in enumerate(sc.steps, 1):
                opts = st[2] if len(st) > 2 else {}
                if st[1] == "!snap":
                    snap = self.db_read(cont, side, sc, self.since)
                    continue
                name, rep, mesh = self.step(sc, side, n, st[0], st[1], opts)
                steps.append((name, rep))
                if mesh is not None:
                    meshes.append((f"{n}. mesh account after {st[0]}'s step", mesh))
            time.sleep(self.args.quiet + 0.8)
            relay = self.relay_lines(obs, mark_obs, side)
            if snap is None:
                snap = self.db_read(cont, side, sc, self.since)
        finally:
            for c in side.clients.values():
                c.quit()
            time.sleep(1.0)
        return {"steps": steps, "meshes": meshes, "relay": relay, "side": side, "db": snap}

    # -- rows ------------------------------------------------------------------------------------------------------

    def db_read(self, container, side, sc, since):
        now = int(time.time())
        ts = lambda v: "-" if v in ("", None) else ("0" if v == "0" else ("<now>" if abs(int(v) - now) < 3600 else v))

        def expiry(v):
            if v in ("", None, "0"):
                return "0"
            d = int(v) - now
            for c in DURS:
                if abs(d - c) <= 400:
                    return f"<now+{c}s>"
            return v
        out = {}
        if sc.chans:
            names = ", ".join("'" + c + "'" for c in sc.chans)
            out["levels"] = [
                f"{r[0]}/{r[1]}: access={r[2]} flags={r[3]} susp_expires={expiry(r[4])} susp_level={r[5]} susp_by={side.norm(r[6])!r} "
                f"susp_reason={r[7]!r} added={ts(r[8])} added_by={side.norm(r[9])!r} last_modif={ts(r[10])} last_modif_by={side.norm(r[11])!r}"
                for r in psql_rows(container, "SELECT c.name, u.user_name, l.access, l.flags, l.suspend_expires, l.suspend_level, "
                                              "COALESCE(l.suspend_by,''), COALESCE(l.suspend_reason,''), l.added, COALESCE(l.added_by,''), "
                                              "l.last_modif, COALESCE(l.last_modif_by,'') FROM levels l JOIN channels c ON c.id = l.channel_id "
                                              f"JOIN users u ON u.id = l.user_id WHERE c.name IN ({names}) ORDER BY c.name, u.user_name;")]
        if sc.users:
            names = ", ".join("'" + u.lower() + "'" for u in sc.users)
            out["users"] = [
                f"{r[0]}: flags={int(r[1]):#06x} last_updated_by={side.norm(r[2])!r} last_updated={ts(r[3])}"
                for r in psql_rows(container, "SELECT user_name, flags, COALESCE(last_updated_by,''), last_updated FROM users "
                                              f"WHERE lower(user_name) IN ({names}) ORDER BY user_name;")]
            out["userlog"] = [
                f"{r[0]}: event={r[1]} message={side.norm(r[2])!r} ts={ts(r[3])}"
                for r in psql_rows(container, "SELECT u.user_name, l.event, l.message, l.ts FROM userlog l JOIN users u ON u.id = l.user_id "
                                              f"WHERE lower(u.user_name) IN ({names}) ORDER BY u.user_name, l.ts, l.event, l.message;")]
            out["notices"] = [
                f"{r[0]}: {side.norm(r[1])!r} at {ts(r[2])}"
                for r in psql_rows(container, "SELECT u.user_name, n.message, n.last_updated FROM notices n JOIN users u ON u.id = n.user_id "
                                              f"WHERE lower(u.user_name) IN ({names}) ORDER BY u.user_name, n.last_updated, n.message;")]
            out["adminlog"] = [
                f"{r[0]}: {r[1]} {side.norm(r[2])!r} by {side.norm(r[4])!r} ts={ts(r[3])}"
                for r in psql_rows(container, "SELECT u.user_name, a.cmd, a.args, a.timestamp, a.issue_by FROM adminlog a "
                                              f"JOIN users u ON u.id = a.user_id WHERE lower(u.user_name) IN ({names}) "
                                              f"AND a.timestamp >= {since} ORDER BY a.id;")]
        return out

    # -- comparison ------------------------------------------------------------------------------------------------

    def record(self, sc, step, kind, gw, rw, extra=None):
        if kind == "mesh":
            sc.expect = {"all": j10}
            return diff.LoginStage.record(self, sc, step, kind, gw, rw, extra)
        if kind == "relay":
            verdict, tags = relay_verdict(gw, rw)
            res = {"case": sc.name, "step": step, "group": sc.group, "kind": kind, "verdict": verdict, "tags": tags, "gw": gw, "rw": rw}
            self.results.append(res)
            print(f"{verdict.upper():10s} {sc.name}: {step} ({kind}){' [' + ','.join(tags) + ']' if tags else ''}  (X {len(gw)}, X2 {len(rw)})", flush=True)
            if verdict != "same" or self.args.verbose:
                for l in gw:
                    print(f"      X : {l}")
                for l in rw:
                    print(f"      X2: {l}")
            return
        verdict, tags, g, r = acl_normalise(gw, rw, kind, step, sc.name)
        res = {"case": sc.name, "step": step, "group": sc.group, "kind": kind, "verdict": verdict, "tags": tags, "gw": gw, "rw": rw}
        self.results.append(res)
        mark = {"same": "SAME      ", "expected": "EXPECTED  ", "unexpected": "UNEXPECTED"}[verdict]
        tg = f" [{','.join(tags)}]" if tags else ""
        print(f"{mark} {sc.name}: {step} ({kind}){tg}  (X {len(gw)}, X2 {len(rw)})", flush=True)
        if verdict == "unexpected" or self.args.verbose:
            for l in gw:
                print(f"      X : {l}")
            for l in rw:
                print(f"      X2: {l}")

    def run_scenario(self, sc, obs):
        self.sid += 1
        print(f"\n== {sc.name} ==", flush=True)
        self.since = int(time.time()) - 2
        sides = (RSide(GW, self.runner.run_id, self.sid, self.runner), RSide(RW, self.runner.run_id, self.sid, self.runner))
        g = self.play(sc, sides[0], obs)
        r = self.play(sc, sides[1], obs)
        for (name, gr), (_, rr) in zip(g["steps"], r["steps"]):
            if name.endswith(": connects") or name.endswith(": quits"):
                continue
            self.record(sc, name, "replies", gr, rr)
        for (name, gm), (_, rm) in zip(g["meshes"], r["meshes"]):
            self.record(sc, name, "mesh", gm, rm)
        gl = [f"{k} {t}" for _, k, t in g["relay"]]
        rl = [f"{k} {t}" for _, k, t in r["relay"]]
        if gl or rl:
            self.record(sc, "relay channel lines", "relay", gl, rl)
        for table in ("levels", "users", "userlog", "notices", "adminlog"):
            a, b = g["db"].get(table, []), r["db"].get(table, [])
            if a or b:
                self.record(sc, f"rows of {table} after the scenario", f"db:{table}", a, b)

    def run(self):
        obs = self.runner.new_client(label="o")
        for ch in (diff.RELAY_GW, diff.RELAY_RW, diff.RELAY_PRIV_RW):
            obs.send(f"JOIN {ch}")
        time.sleep(2.0)
        for sc in acl_scenarios():
            if self.args.only and not any(o in sc.name for o in self.args.only):
                continue
            self.run_scenario(sc, obs)
        obs.quit()
        counts, by_tag, by_kind = {"same": 0, "expected": 0, "unexpected": 0}, {}, {}
        for r in self.results:
            counts[r["verdict"]] += 1
            for t in r["tags"]:
                by_tag[t] = by_tag.get(t, 0) + 1
            k = by_kind.setdefault(r["kind"], {"same": 0, "expected": 0, "unexpected": 0})
            k[r["verdict"]] += 1
        print(f"\n== acl stage ==\ncompared: {sum(counts.values())}  same: {counts['same']}  expected difference: "
              f"{counts['expected']}  unexpected difference: {counts['unexpected']}  by tag: {by_tag}\nby kind: {by_kind}")
        return counts["unexpected"]


def reeval(path):
    """Recomputes the verdicts of a saved run's comparisons with the current rules (replies and rows)."""
    import json
    import difflib
    rows = [r for r in json.load(open(path)) if r.get("group") == "acl" and (r["kind"] in ("replies", "relay") or str(r.get("kind", "")).startswith("db:"))]
    counts, tags = {"same": 0, "expected": 0, "unexpected": 0}, {}
    for r in rows:
        if r["kind"] == "relay":
            v, t = relay_verdict(r["gw"], r["rw"])
            g, w = r["gw"], r["rw"]
        else:
            v, t, g, w = acl_normalise(r["gw"], r["rw"], r["kind"], r["step"], r["case"])
        counts[v] += 1
        for x in t:
            tags[x] = tags.get(x, 0) + 1
        if v == "unexpected":
            print(f"UNEXPECTED {r['case']}: {r['step']}")
            for l in difflib.unified_diff(g, w, "X", "X2", lineterm="", n=1):
                print("   " + l)
    print(counts, tags)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--reeval":
        reeval(sys.argv[2])
