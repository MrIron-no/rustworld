"""The phase 4 read stage of the differential run (`diff.py --read-only`, README.md "Stage 4").

Logs clients in to X and X2 (one side after the other, as the login stage does) and compares what each answers to the
read commands: ACCESS, CHANINFO / INFO, STATUS, ISREG, VERIFY, SHOWCOMMANDS, FORCE and UNFORCE; then the rows each
database holds (`adminlog`, `channellog`) and the relay-channel lines. It reuses the login stage's machinery
(`LoginStage.play`: the sides, the clients, the relay observer) and adds:

- the scenarios (`read_scenarios()`): who logs in as which seed user (`seedgen.READ_*`) and what each client sends;
- the normalisation of the replies (`read_normalise`): times (`prettyDuration`'s clock part), then the expected
  differences, each tagged with its row of specs/cservice-deviations.md (S2, S7, S9, S11, S12). J5 (channel presence
  X had and X2 lacked) was removed with phase 5: the two now report the same.
"""
import os
import re
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # python3 -I does not add the script's directory

import diff
import seedgen
from diff import GW, RW, LoginStage, Scn, psql_rows, DB_A, DB_B

ADMIN_PW = "temPass2020@"  # accounts.txt: "# Admin (id 1, * access 1000, from cservice.addme.sql): Admin temPass2020@"
LOGIN_CMDS = ("LOGIN", "NEWPASS", "SUSPENDME")

# ---------------------------------------------------------------------------------------------------------------
# Normalisation


def split_line(l):
    lab, rest = l.split(": ", 1)
    return lab, rest


def mask_times(text):
    """`prettyDuration` is `<n> day(s), hh:mm:ss`: the two halves run minutes apart, so the clock part is masked."""
    text = re.sub(r"(\d+ days?), \d\d:\d\d:\d\d", r"\1, <hh:mm:ss>", text)
    return text


def rule_s2(cmd, g, r):
    """S2: GNUWorld's `L` after a user's access marks a user in its cache; X2's marks a bound session. Dropped."""
    if cmd != "ACCESS":
        return None
    f = lambda ls: [re.sub(r"(ACCESS: \d+) ?L?\s*$", r"\1 ", l) for l in ls]
    ng, nr = f(g), f(r)
    return (ng, nr) if (ng != g or nr != r) else None


def rule_s11(cmd, g, r):
    """S11: entries of equal access come back in the database's order from X and by name from X2: each run of equal
    access is sorted (ACCESS); CHANINFO's owner list and STATUS' Auth list are compared as sets of lines."""
    if cmd == "ACCESS":
        def srt(ls):
            blocks, pre, post = [], [], []
            for l in ls:
                m = re.search(r"USER: \S+ ACCESS: (\d+)", l)
                if m:
                    blocks.append([int(m.group(1)), [l]])
                elif re.search(r"NOTICE (End of access list|There are more than|Please restrict)", l):
                    post.append(l)
                elif blocks:
                    blocks[-1][1].append(l)
                else:
                    pre.append(l)
            out, i = list(pre), 0
            while i < len(blocks):
                j = i
                while j < len(blocks) and blocks[j][0] == blocks[i][0]:
                    j += 1
                run = sorted(blocks[i:j], key=lambda b: b[1][0].split(": ", 1)[1:] + b[1][1:])
                for _, ls2 in run:
                    out += ls2
                i = j
            return out + post

        def cut_tie(ls):
            """A list cut at 15 inside a run of equal access: which members of the last run are shown depends on the
            order (database order in X, by name in X2); the run is reduced to its length."""
            if not any("There are more than 15" in l for l in ls):
                return ls
            idx = [i for i, l in enumerate(ls) if re.search(r"USER: \S+ ACCESS: \d+", l)]
            if not idx:
                return ls
            lvl = lambda i: re.search(r"ACCESS: (\d+)", ls[i]).group(1)
            last = lvl(idx[-1])
            run = [i for i in idx if lvl(i) == last]
            first, end = run[0], next((i for i, l in enumerate(ls) if i > run[-1] and not re.match(r"^\S+: NOTICE (CHANNEL:|LAST SEEN:|\*\* SUSPENDED|Reason:)", l)), len(ls))
            return ls[:first] + [f"<{len(run)} entries of access {last}, cut at 15>"] + ls[end:]
        ng, nr = srt(g), srt(r)
        if ng != nr:
            cg, cr = cut_tie(ng), cut_tie(nr)
            if cg == cr:
                ng, nr = cg, cr
        return (ng, nr) if (ng != g or nr != r) else None
    if cmd in ("CHANINFO", "INFO"):
        # INFO's `Channels: #a (500), #b (500), #c (200)`: sorted by name inside each run of equal access
        def chans(ls):
            out = []
            for l in ls:
                m = re.match(r"^(\S+: NOTICE Channels: )(.*)$", l)
                if m and m.group(2):
                    items = [x.strip() for x in m.group(2).split(", ")]
                    lvl = lambda x: re.search(r"\((\d+)\)$", x).group(1) if re.search(r"\((\d+)\)$", x) else ""
                    runs, cur = [], []
                    for x in items:
                        if cur and lvl(cur[-1]) != lvl(x):
                            runs.append(cur)
                            cur = []
                        cur.append(x)
                    runs.append(cur)
                    l = m.group(1) + ", ".join(x for run in runs for x in sorted(run))
                out.append(l)
            return out
        ng, nr = chans(g), chans(r)
        if ng != g or nr != r:
            return ng, nr
    if cmd == "STATUS":
        # the Auth list `user/[500] user/<label> [100] ...`: sorted by name inside each run of equal access
        def auth(ls):
            out = []
            for l in ls:
                m = re.match(r"^(\S+: NOTICE Auth: )(.*)$", l)
                if m and m.group(2).strip():
                    items = re.findall(r"[^\s/]+/(?:\x02\S+ \x02|\x02\x02)?\[\d+\]", m.group(2))
                    if " ".join(items) == m.group(2).strip():
                        lv = lambda x: re.search(r"\[(\d+)\]$", x).group(1)
                        runs, cur = [], []
                        for x in items:
                            if cur and lv(cur[-1]) != lv(x):
                                runs.append(cur)
                                cur = []
                            cur.append(x)
                        runs.append(cur)
                        l = m.group(1) + " ".join(x for run in runs for x in sorted(run)) + (" " if m.group(2).endswith(" ") else "")
                out.append(l.rstrip())
            return out
        ng, nr = auth(g), auth(r)
        if ng != g or nr != r:
            return ng, nr
    return None


def rule_s9(cmd, g, r):
    """S9: the welcome line. X passes the welcome alone to a format with two `%s`: `WELCOME for <welcome> is: `;
    X2 prints `WELCOME for <channel> is: <welcome>`."""
    if cmd not in ("CHANINFO", "INFO"):
        return None
    pat_g = re.compile(r"^(\S+: NOTICE )WELCOME for (.*) is:\s*$")
    pat_r = re.compile(r"^(\S+: NOTICE )WELCOME for (#\S+) is: (.*)$")
    ng, nr, hit = list(g), list(r), False
    for i, (a, b) in enumerate(zip(g, r)):
        ma, mb = pat_g.match(a), pat_r.match(b)
        if ma and mb and ma.group(2) == mb.group(3):
            ng[i] = nr[i] = f"{ma.group(1)}WELCOME for <channel> is: {ma.group(2)}"
            hit = True
    return (ng, nr) if hit else None


def rule_s7(cmd, g, r, arg=""):
    """S7: `STATUS *`: no user-cache hit-rate and memory lines, every user cached (D1), the commands counted from the
    load, the variables by name. (J5, the channels X is a member of, is gone: phase 5 gives X2 the same presence.)"""
    if cmd != "STATUS" or arg.strip() != "*":
        return None

    def f(ls):
        out = []
        for l in ls:
            body = split_line(l)[1] if ": " in l else l
            if "[User Record Stats]" in body or "Memory usage:" in body:
                continue
            l = re.sub(r"\(in cache: \d+ \([\d.]+% of total\)\)", "(in cache: <n>)", l)
            l = re.sub(r"I've received \d+ commands since I started \([\d.]+ commands per second\)", "I've received <n> commands since I started.", l)
            out.append(l)
        # the variables: GNUWorld's table order, X2's by name
        idx = [i for i, l in enumerate(out) if re.search(r"NOTICE [A-Z_]+: ", l)]
        if idx:
            a, b = idx[0], idx[-1] + 1
            out[a:b] = sorted(out[a:b])
        return out
    ng, nr = f(g), f(r)
    return (ng, nr) if (ng != g or nr != r) else None


def rule_d19(cmd, g, r):
    """D19: MOTD is not ported: `motd*` is left out of SHOWCOMMANDS' level lines."""
    if cmd != "SHOWCOMMANDS":
        return None
    res = diff.rule_d19(g, r)
    return res


CODER_ROLE = [(1, 199, "Representative"), (200, 399, "Contributer"), (400, 498, "Developer"), (499, 10 ** 9, "Senior")]


def rule_s4(cmd, g, r):
    """S4: GNUWorld's VERIFY has no coder-role answers (the block is dead); X2 answers `is an Official Coder-Com <role>
    and logged in as rd_c<N>` where X says `is logged in as rd_c<N>`. The role must be the one of N's band (levels.h)."""
    if cmd != "VERIFY" or len(g) != len(r):
        return None
    ng, nr, hit = list(g), list(r), False
    for i, (a, b) in enumerate(zip(g, r)):
        ma = re.match(r"^(\S+: NOTICE .*) is logged in as (rd_c(\d+))$", a)
        if not ma:
            continue
        role = next(n for lo, hi, n in CODER_ROLE if lo <= int(ma.group(3)) <= hi)
        if b == f"{ma.group(1)} is an Official Coder-Com {role} and logged in as {ma.group(2)}":
            ng[i] = nr[i] = a
            hit = True
    return (ng, nr) if hit else None


def rule_s12(cmd, g, r):
    """S12's fixed part (the user's decision of 2026-12-26): X2 tells a last-seen time of 0 `LAST SEEN: Never.` (ACCESS,
    INFO) and `<user> - last seen: Never` (CHANINFO's owners) where X adds ` ago`; ACCESS with exactly 15 entries ends
    with `End of access list` where X says "more than 15" (ACCESSCommand.cc 344-353). X's lines are put in X2's form;
    the STATUS and FORCE / UNFORCE fixes need a revenge outside 1-3 or a changed admin level, which the seed has not."""
    if cmd not in ("ACCESS", "INFO", "CHANINFO"):
        return None
    ng = [re.sub(r"(NOTICE LAST SEEN: Never) ago\.$", r"\1.", l) for l in g]
    ng = [re.sub(r"( - last seen: Never) ago$", r"\1", l) for l in ng]
    more = [i for i, l in enumerate(ng) if re.search(r"NOTICE There are more than 15 matching entries\.$", l)]
    shown = sum(1 for l in ng if re.search(r"USER: \S+ ACCESS: \d+", l))
    if cmd == "ACCESS" and len(more) == 1 and shown == 15 and more[0] + 1 < len(ng) \
            and re.search(r"NOTICE Please restrict your query\.$", ng[more[0] + 1]):
        end = [l for l in r if re.search(r"NOTICE End of access list$", l)]
        if end:
            ng = ng[:more[0]] + end[:1] + ng[more[0] + 2:]
    return (ng, r) if ng != g else None


def _access_blocks(ls):
    """ACCESS's reply as (head, blocks, tail): each block a `USER:` line and the lines after it up to the next."""
    idx = [i for i, l in enumerate(ls) if re.search(r"NOTICE USER: \S+ ACCESS: \d+", l)]
    if not idx:
        return None
    end = idx[-1] + 1
    while end < len(ls) and re.match(r"^\S+: NOTICE (CHANNEL:|LAST SEEN:|\*\* SUSPENDED|Reason:)", ls[end]):
        end += 1
    blocks = [ls[a:b] for a, b in zip(idx, idx[1:] + [end])]
    return ls[:idx[0]], blocks, ls[end:]


def rule_s10c(cmd, g, r):
    """S10 (c) (the user's decision of 2026-12-26): X2 shows a level whose user has no `users_lastseen` row (`LAST SEEN:
    Never.`, a left join); X's inner join leaves it out (ACCESSCommand.cc 56-58). X2's such blocks that X lacks are
    dropped."""
    if cmd != "ACCESS":
        return None
    pr, pg = _access_blocks(r), _access_blocks(g)
    if not pr or not pg:
        return None
    users = lambda bs: {b[0].split("USER: ", 1)[1].split()[0] for b in bs}
    gu = users(pg[1])
    kept = [b for b in pr[1] if not (b[0].split("USER: ", 1)[1].split()[0] not in gu
                                     and any(l.endswith("LAST SEEN: Never.") for l in b))]
    if len(kept) == len(pr[1]):
        return None
    return g, pr[0] + [l for b in kept for l in b] + pr[2]


TAG_RULES = [("D19", rule_d19), ("S4", rule_s4), ("S2", rule_s2), ("S11", rule_s11), ("S9", rule_s9), ("S7", rule_s7),
             ("S12", rule_s12), ("S10c", rule_s10c)]


def read_normalise(step_text, gw, rw):
    """-> (verdict, tags). The times are masked first (not a tag); each tagged rule that changes something is a tag."""
    words = step_text.split()
    cmd = words[0].upper() if words else ""
    arg = " ".join(words[1:])
    g = [mask_times(l).rstrip() for l in gw]
    r = [mask_times(l).rstrip() for l in rw]
    if g == r:
        return "same", []
    tags = []
    for tag, fn in TAG_RULES:
        res = fn(cmd, g, r, arg) if fn is rule_s7 else fn(cmd, g, r)
        if res:
            g, r = res
            tags.append(tag)
    if g == r:
        return "expected", tags
    return "unexpected", tags


# ---------------------------------------------------------------------------------------------------------------
# Scenarios


def pw(user):
    return ADMIN_PW if user == "Admin" else seedgen.password_of(user)


def scn(name, clients, cmds, chans=(), waits=True):
    """clients: {label: user, or (user, {options}) or None for a client that does not log in}. cmds: [(label, text)].
    Every login comes first; if a non-admin client sends commands a 31 s wait follows the logins (LOGIN costs 30 flood
    points: the window must pass before the next command; admins are exempt from the flood checks)."""
    exempt = {"Admin"} | {u for u, d in seedgen.USERS.items() if d.get("level") and not d.get("flags", 0) & (seedgen.NOADMIN | seedgen.ALUMNI)}
    steps, opts, users, user_of = [], {}, [], {}
    for lab, spec in clients.items():
        user, o = (spec if isinstance(spec, tuple) else (spec, {}))
        opts[lab], user_of[lab] = dict(o), user
        if user:
            users.append(user)
            steps.append((lab, f"LOGIN {user} {pw(user)}", {}))
        else:
            steps.append((lab, "!connect", {}))
    need_wait = waits and any(user_of.get(lab) and user_of[lab] not in exempt for lab, _ in cmds)
    first = True
    for lab, text in cmds:
        o = {}
        if first and need_wait:
            o["wait"] = 31
        first = False
        steps.append((lab, text, o))
    sc = Scn(name, users, steps, clients=opts, group="read")
    sc.chans = list(chans)
    return sc


def read_scenarios():
    S = []

    # ACCESS ---------------------------------------------------------------------------------------------------
    access_admin = [
        "ACCESS #rd-main *", "ACCESS #rd-main * -min 100", "ACCESS #rd-main * -max 100", "ACCESS #rd-main * -min 100 -max 450",
        "ACCESS #rd-main * -op", "ACCESS #rd-main * -voice", "ACCESS #rd-main * -none", "ACCESS #rd-main * -op -voice",
        "ACCESS #rd-main * -op -none", "ACCESS #rd-main * -voice -none", "ACCESS #rd-main * -modif", "ACCESS #rd-main rd_o*",
        "ACCESS #rd-main *c*", "ACCESS #rd-main r?_op", "ACCESS #rd-main RD_OWN", "ACCESS #rd-main =<<own>>",
        "ACCESS #rd-main =nobodyhere", "ACCESS #rd-main -min 400", "ACCESS #rd-main -max 60 -min 50", "ACCESS #rd-main * -min 1001",
        "ACCESS #rd-main * -max 1001", "ACCESS #rd-main * -min abc", "ACCESS #rd-main * -min", "ACCESS #rd-main * -all",
        "ACCESS #rd-main nomatch*", "ACCESS #rd-main * -modif rd_o*", "ACCESS #rd-main * -MIN 100 -MAX 200 -OP",
        "ACCESS #rd-main * -min 100 -min 400", "ACCESS #rd-main -op", "ACCESS #rd-main -modif",
        "ACCESS #rd-many *", "ACCESS #rd-many * -min 200", "ACCESS #rd-many * -max 200", "ACCESS #rd-many * -op",
        "ACCESS #rd-many * -min 250", "ACCESS #rd-many lg_np*", "ACCESS #rd-15 *", "ACCESS #rd-15 * -min 20", "ACCESS #rd-15 * -min 21",
        "ACCESS #rd-susp *", "ACCESS #rd-special *", "ACCESS #rd-flags *", "ACCESS #rd-purged *", "ACCESS #rd-purged * -modif",
        "ACCESS #RD-PURGED *", "ACCESS #nosuch *", "ACCESS * *", "ACCESS * rd_a*", "ACCESS * * -min 500", "ACCESS #coder-com *",
        "ACCESS #coder-com rd_c*", "ACCESS #rd-main", "ACCESS", "access #RD-MAIN *", "ACCESS #rd-lv42 *", "ACCESS #cs-b *",
        "ACCESS #cs-b * -modif",
    ]
    S.append(scn("access-admin", {"ad": "Admin", "own": "rd_own"}, [("ad", c) for c in access_admin], chans=["#rd-main"]))
    S.append(scn("access-admin1", {"a1": "rd_a1", "own": "rd_own"}, [("a1", c) for c in (
        "ACCESS #rd-main *", "ACCESS #rd-purged *", "ACCESS * *", "ACCESS #rd-main * -all", "ACCESS #rd-main =<<own>>",
        "ACCESS #rd-many *", "ACCESS #nosuch *")]))
    # non-admins: a manager, a user with no access, a user with a suspended level, an admin cut by NOADMIN
    S.append(scn("access-nonadmin", {"own": "rd_own", "u0": "rd_u0", "susp": "rd_susp", "noadm": "rd_noadm"}, (
        [("own", c) for c in ("ACCESS #rd-main *", "ACCESS #rd-main * -min 100 -max 450 -voice", "ACCESS * *",
                              "ACCESS #rd-purged *", "ACCESS #nosuch *", "ACCESS #rd-main * -all")]
        + [("u0", c) for c in ("ACCESS #rd-main *", "ACCESS #rd-main =<<own>>", "ACCESS #rd-many *", "ACCESS #rd-main rd_a*")]
        + [("susp", c) for c in ("ACCESS #rd-main * -modif", "ACCESS #rd-main *")]
        + [("noadm", c) for c in ("ACCESS * *", "ACCESS #rd-main *")])))

    # ISREG ----------------------------------------------------------------------------------------------------
    S.append(scn("isreg", {"q": None, "ad": "Admin"}, (
        [("q", c) for c in ("ISREG #rd-main", "ISREG #rd-special", "ISREG #rd-purged", "ISREG #rd-susp", "ISREG #nosuch", "ISREG")]
        + [("ad", c) for c in ("ISREG #rd-main", "ISREG #rd-purged", "ISREG #RD-MAIN", "ISREG *", "ISREG #rd-main extra words", "ISREG")])))

    # VERIFY ---------------------------------------------------------------------------------------------------
    targets = {"a1": "rd_a1", "a500": "rd_a500", "a800": "rd_a800", "a950": "rd_a950", "adm": "Admin", "noadm": "rd_noadm",
               "alumni": "rd_alumni", "c100": "rd_c100", "c199": "rd_c199", "c200": "rd_c200", "c399": "rd_c399",
               "c400": "rd_c400", "c498": "rd_c498", "c499": "rd_c499", "c1000": "rd_c1000", "u0": "rd_u0", "own": "rd_own",
               "opr": (None, {"oper": True}), "opl": ("rd_oper", {"oper": True})}
    cl = {"q1": None, "q2": None, "q3": None, "ad": "Admin"}
    cl.update(targets)
    vq = [("q1", f"VERIFY <<{t}>>") for t in ("a1", "a500", "a800", "a950", "adm", "noadm")]
    vq += [("q2", f"VERIFY <<{t}>>") for t in ("alumni", "c100", "c199", "c200", "c399", "c400")]
    vq += [("q3", f"VERIFY <<{t}>>") for t in ("c498", "c499", "c1000", "u0", "own", "opr")]
    vq += [("q1", "VERIFY <<opl>>"), ("q1", "VERIFY X"), ("q1", "VERIFY X2"), ("q2", "VERIFY nobodyhere"), ("q2", "VERIFY"),
           ("q2", "VERIFY <<q2>>"), ("q3", "verify <<A500>>".replace("A500", "a500")), ("q3", "VERIFY <<a500>> extra")]
    vq += [("ad", f"VERIFY <<{t}>>") for t in ("a1", "a500", "c1000", "opr", "u0", "ad")]
    S.append(scn("verify", cl, vq))

    # SHOWCOMMANDS per level -----------------------------------------------------------------------------------
    sc_cl = {"sc1": "rd_sc1", "sc2": "rd_sc2", "sc3": "rd_sc3", "a1": "rd_a1", "a500": "rd_a500", "a800": "rd_a800",
             "a950": "rd_a950", "adm": "Admin", "own": "rd_own", "susp": "rd_susp", "unsusp": "rd_unsusp", "noadm": "rd_noadm",
             "u0": "rd_u0", "opl": ("rd_oper", {"oper": True}), "opr": (None, {"oper": True}), "q": None}
    cmds = [("sc1", "SHOWCOMMANDS #rd-main")]
    cmds += [("sc1", f"SHOWCOMMANDS #rd-lv{n}") for n in (1, 25, 42, 50, 75, 100, 200)]
    cmds += [("sc2", f"SHOWCOMMANDS #rd-lv{n}") for n in (400, 450, 500, 600, 750, 800, 900)]
    cmds += [("sc3", "SHOWCOMMANDS #rd-lv1000"), ("sc3", "SHOWCOMMANDS"), ("sc3", "SHOWCOMMANDS #nosuch"),
             ("sc3", "SHOWCOMMANDS *"), ("sc3", "SHOWCOMMANDS #rd-lv1000 extra"), ("sc3", "showcommands #RD-LV1000")]
    cmds += [("own", c) for c in ("SHOWCOMMANDS #rd-main", "SHOWCOMMANDS #rd-susp", "SHOWCOMMANDS #rd-purged", "SHOWCOMMANDS *")]
    cmds += [("susp", "SHOWCOMMANDS #rd-main"), ("unsusp", "SHOWCOMMANDS #rd-main"), ("u0", "SHOWCOMMANDS #rd-main"),
             ("u0", "SHOWCOMMANDS #rd-special"), ("noadm", "SHOWCOMMANDS *"), ("noadm", "SHOWCOMMANDS #rd-main")]
    cmds += [(a, f"SHOWCOMMANDS {c}") for a in ("a1", "a500", "a800", "a950", "adm") for c in ("#rd-main", "*", "#rd-lv100")]
    cmds += [("opl", "SHOWCOMMANDS"), ("opl", "SHOWCOMMANDS #rd-main"), ("opr", "SHOWCOMMANDS"), ("opr", "SHOWCOMMANDS #rd-main"),
             ("q", "SHOWCOMMANDS"), ("q", "SHOWCOMMANDS #rd-main")]
    S.append(scn("showcommands-levels", sc_cl, cmds))

    # CHANINFO / INFO -------------------------------------------------------------------------------------------
    info_users = ["rd_cmt", "rd_web", "rd_susp", "rd_unsusp", "rd_gsusp", "rd_fraud", "rd_inv", "rd_nols", "rd_a500", "rd_oper",
                  "rd_own", "rd_u0", "Admin", "nobodyhere", "=<<cmt>>", "=<<inv>>", "=<<own>>", "=nobodyhere", "rd_a1", "rd_c100",
                  "RD_OWN", "lg_u0", "*"]
    info_chans = ["#rd-main", "#rd-special", "#rd-susp", "#rd-purged", "#rd-flags", "#rd-many", "#nosuch", "#coder-com", "*", "#rd-lv42",
                  "#RD-MAIN"]
    inf_cl = {"own": "rd_own", "u0": "rd_u0", "opr": ("rd_oper", {"oper": True}), "cmt": "rd_cmt", "inv": "rd_inv",
              "a1": "rd_a1", "a800": "rd_a800", "a500": "rd_a500", "adm": "Admin", "alumni": "rd_alumni"}
    cmds = []
    cmds += [("own", c) for c in ("INFO rd_own", "INFO rd_u0", "INFO rd_a500", "INFO nobodyhere", "CHANINFO #rd-main", "INFO")]
    cmds += [("u0", c) for c in ("INFO rd_own", "INFO rd_inv", "INFO rd_cmt", "INFO rd_fraud", "INFO rd_nols", "CHANINFO #rd-special",
                                 "CHANINFO #rd-susp")]
    cmds += [("opr", c) for c in ("INFO rd_own", "INFO rd_a500", "INFO rd_inv", "INFO rd_oper", "CHANINFO #rd-main", "CHANINFO #rd-special")]
    cmds += [("alumni", c) for c in ("INFO rd_a500", "INFO rd_own", "CHANINFO #rd-main")]
    cmds += [("a1", f"INFO {u}") for u in info_users] + [("a1", f"CHANINFO {c}") for c in info_chans] + [("a1", "INFO #rd-main"), ("a1", "CHANINFO rd_own"), ("a1", "CHANINFO")]
    cmds += [("a800", f"INFO {u}") for u in info_users] + [("a800", f"CHANINFO {c}") for c in info_chans]
    cmds += [("a500", f"INFO {u}") for u in ("rd_web", "rd_gsusp", "rd_unsusp", "rd_a500", "rd_a800", "rd_oper")]
    cmds += [("adm", f"INFO {u}") for u in ("rd_web", "rd_gsusp", "rd_cmt", "rd_a800", "Admin")] + [("adm", "CHANINFO #rd-purged")]
    S.append(scn("info", inf_cl, cmds))

    # STATUS ----------------------------------------------------------------------------------------------------
    st_chans = ["#rd-main", "#rd-flags", "#rd-susp", "#rd-special", "#rd-purged", "#rd-many", "#nosuch", "#coder-com", "*", "#rd-noforce"]
    st_cl = {"own": "rd_own", "vo": "rd_vo", "u0": "rd_u0", "op": "rd_op", "a1": "rd_a1", "a800": "rd_a800", "adm": "Admin",
             "c499": "rd_c499", "c100": "rd_c100", "obs": None}
    cmds = [("own", c) for c in ("STATUS #rd-main", "STATUS #rd-flags", "STATUS #rd-susp", "STATUS #rd-purged", "STATUS *", "STATUS")]
    cmds += [("vo", "STATUS #rd-main"), ("vo", "STATUS #rd-flags"), ("op", "STATUS #rd-main"), ("op", "STATUS #rd-special")]
    cmds += [("u0", "STATUS #rd-main"), ("u0", "STATUS #rd-special"), ("u0", "STATUS #nosuch"), ("u0", "STATUS *")]
    cmds += [("a1", f"STATUS {c}") for c in st_chans] + [("a1", "STATUS #rd-main extra")]
    cmds += [("adm", f"STATUS {c}") for c in st_chans] + [("adm", "status #RD-MAIN")]
    cmds += [("a800", "STATUS *"), ("a800", "STATUS #rd-main")]
    cmds += [("c499", "STATUS *"), ("c499", "STATUS #coder-com"), ("c100", "STATUS *"), ("c100", "STATUS #coder-com")]
    S.append(scn("status", st_cl, cmds))

    # FORCE / UNFORCE ------------------------------------------------------------------------------------------
    f_cl = {"u0": "rd_u0", "a1": "rd_a1", "adm": "Admin", "a800": "rd_a800", "noadm": "rd_noadm"}
    cmds = [("u0", "FORCE #rd-main"), ("u0", "UNFORCE #rd-main"), ("noadm", "FORCE #rd-main")]
    cmds += [("a1", c) for c in (
        "SHOWCOMMANDS #rd-main", "STATUS #rd-main", "FORCE", "FORCE #rd-main", "FORCE #rd-main", "SHOWCOMMANDS #rd-main",
        "STATUS #rd-main", "FORCE rd-main", "FORCE #nosuch", "FORCE #rd-noforce", "FORCE #rd-purged", "FORCE *", "FORCE #rd-susp",
        "SHOWCOMMANDS #rd-susp", "UNFORCE #rd-susp", "UNFORCE", "UNFORCE #rd-main", "UNFORCE #rd-main", "SHOWCOMMANDS #rd-main",
        "UNFORCE rd-main", "UNFORCE #nosuch", "force #RD-MAIN", "unforce #RD-MAIN")]
    cmds += [("adm", c) for c in ("FORCE #rd-noforce", "SHOWCOMMANDS #rd-noforce", "STATUS #rd-noforce", "UNFORCE #rd-noforce",
                                  "FORCE #rd-susp", "SHOWCOMMANDS #rd-susp", "STATUS #rd-susp", "UNFORCE #rd-susp")]
    cmds += [("a800", c) for c in ("FORCE #rd-main", "FORCE #rd-main extra words", "STATUS #rd-main", "UNFORCE #rd-main")]
    S.append(scn("force", f_cl, cmds, chans=["#rd-main", "#rd-susp", "#rd-noforce", "#rd-purged", "*"]))
    return S


# ---------------------------------------------------------------------------------------------------------------
# The stage


class RSide(diff.Side):
    """The mesh's nick length is 12 (NICKLEN): the nick and ident carry a two-digit code of the label, not the label."""

    def __init__(self, *a):
        super().__init__(*a)
        self.codes = {}

    def code(self, label):
        return self.codes.setdefault(label, f"{len(self.codes):02d}")

    def nick_of(self, label):
        return f"lg{self.run}{self.sid:02d}{self.code(label)}{self.suffix}"

    def ident_of(self, label):
        return f"i{self.run}{self.sid:02d}{self.code(label)}"[:10]


class ReadStage(LoginStage):
    def target(self, side, text):
        word = text.split(" ", 1)[0].upper()
        return diff.TARGET[side.svc] if word in LOGIN_CMDS else side.svc

    def record(self, sc, step, kind, gw, rw, extra=None):
        if kind != "replies":
            return super().record(sc, step, kind, gw, rw, extra)
        text = step.split(": ", 1)[1] if ": " in step else step
        verdict, tags = read_normalise(text, gw, rw)
        if verdict == "same" and gw != rw:
            tags = []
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

    def db_read(self, container, side, sc, since):
        now = int(time.time())
        ts = lambda v: "-" if v in ("", None) else ("0" if v == "0" else ("<now>" if abs(int(v) - now) < 3600 else v))
        out = {}
        if sc.users:
            names = ", ".join("'" + u.lower() + "'" for u in sc.users)
            out["adminlog"] = [
                f"{r[0]}: {r[1]} {side.norm(r[2])!r} by {side.norm(r[4])!r} ts={ts(r[3])}"
                for r in psql_rows(container, f"SELECT u.user_name, a.cmd, a.args, a.timestamp, a.issue_by FROM adminlog a "
                                              f"JOIN users u ON u.id = a.user_id WHERE lower(u.user_name) IN ({names}) "
                                              f"AND a.timestamp >= {since} ORDER BY a.id;")]
        if getattr(sc, "chans", None):
            names = ", ".join("'" + c + "'" for c in sc.chans)
            out["channellog"] = [
                f"{r[0]}: event {r[1]} {side.norm(r[2])!r} ts={ts(r[3])}"
                for r in psql_rows(container, f"SELECT c.name, l.event, l.message, l.ts FROM channellog l JOIN channels c ON c.id = l.channelid "
                                              f"WHERE c.name IN ({names}) AND l.ts >= {since} ORDER BY l.ts, l.event, l.message;")]
        return out

    def s4_adminlog(self, sc, a, b):
        """S4: X2's coder-role answers return true (as the commented code), so an admin's VERIFY of a coder writes an
        adminlog row on X2 only. Reclassifies the last record when that is the whole difference."""
        extra = [l for l in b if l not in a and re.search(r"VERIFY '<c\d+>'", l)]
        rest_b = [l for l in b if l not in extra]
        last = self.results[-1]
        if extra and last["verdict"] == "unexpected" and a == rest_b:
            last["verdict"], last["tags"] = "expected", ["S4"]
            print(f"      (reclassified: S4, X2's row(s) for coder-role VERIFYs only: {extra})")

    def run_scenario(self, sc, obs):
        self.sid += 1
        print(f"\n== {sc.name} ==", flush=True)
        since = int(time.time()) - 2
        sides = (RSide(GW, self.runner.run_id, self.sid, self.runner), RSide(RW, self.runner.run_id, self.sid, self.runner))
        g = self.play(sc, sides[0], obs)
        r = self.play(sc, sides[1], obs)
        for (name, gr), (_, rr) in zip(g["steps"], r["steps"]):
            if name.endswith(": connects"):
                continue
            self.record(sc, name, "replies", gr, rr)
        # X has one relay channel (#coder-com); X2's privileged lines go to its priv channel: the channel is not compared
        gl = [f"relay {t}" for _, _, t in g["relay"]]
        rl = [f"relay {t}" for _, _, t in r["relay"]]
        if gl or rl:
            self.record(sc, "relay channel lines", "relay", gl, rl)
        dg, dr = self.db_read(DB_A, g["side"], sc, since), self.db_read(DB_B, r["side"], sc, since)
        for table in ("adminlog", "channellog"):
            a, b = dg.get(table, []), dr.get(table, [])
            if a or b:
                self.record(sc, f"rows of {table} written by the scenario", f"db:{table}", a, b)
                if table == "adminlog":
                    self.s4_adminlog(sc, a, b)

    def run(self):
        obs = self.runner.new_client(label="o")
        for ch in (diff.RELAY_GW, diff.RELAY_RW, diff.RELAY_PRIV_RW, "#rd-main"):
            obs.send(f"JOIN {ch}")
        time.sleep(2.0)
        for sc in read_scenarios():
            if self.args.only and not any(o in sc.name for o in self.args.only):
                continue
            self.run_scenario(sc, obs)
        obs.quit()
        counts = {"same": 0, "expected": 0, "unexpected": 0}
        by_tag = {}
        for r in self.results:
            counts[r["verdict"]] += 1
            for t in r["tags"]:
                by_tag[t] = by_tag.get(t, 0) + 1
        by_kind = {}
        for r in self.results:
            k = by_kind.setdefault(r["kind"], {"same": 0, "expected": 0, "unexpected": 0})
            k[r["verdict"]] += 1
        print(f"\n== read stage ==\ncompared: {sum(counts.values())}  same: {counts['same']}  expected difference: "
              f"{counts['expected']}  unexpected difference: {counts['unexpected']}  by tag: {by_tag}\nby kind: {by_kind}")
        return counts["unexpected"]


def reeval(path):
    """Recomputes the verdicts of a saved run's reply comparisons with the current rules (a rule change needs no new run)."""
    import json
    rows = [r for r in json.load(open(path)) if r.get("group") == "read" and r.get("kind") == "replies"]
    counts, tags = {"same": 0, "expected": 0, "unexpected": 0}, {}
    for r in rows:
        v, t = read_normalise(r["step"].split(": ", 1)[1], r["gw"], r["rw"])
        if v == "same" and r["gw"] != r["rw"]:
            t = []
        counts[v] += 1
        for x in t:
            tags[x] = tags.get(x, 0) + 1
        if v == "unexpected":
            print(f"UNEXPECTED {r['case']}: {r['step']}")
            import difflib
            g = [mask_times(l).rstrip() for l in r["gw"]]
            w = [mask_times(l).rstrip() for l in r["rw"]]
            for l in difflib.unified_diff(g, w, "X", "X2", lineterm="", n=1):
                print("   " + l)
    print(counts, tags)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--reeval":
        reeval(sys.argv[2])
