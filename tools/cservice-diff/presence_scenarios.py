"""The scenarios of the phase 5 presence stage (`presence.py`).

Labels: `own` pr_own (500, auto-op), `mgr` pr_mgr (450), `op` pr_op (200, auto-op), `vo` pr_vo (100, auto-voice), `ao` pr_ao
(150, auto-op and auto-voice), `avl` pr_avl (60, auto-voice), `v25` pr_v25 (25), `lo` pr_lo (10), `sus` pr_sus (300, suspended),
`none` pr_none (no level), `str` pr_str (99, auto-op), `tsus` pr_tsus (200, suspended globally during the scenario), `ai` pr_ai
(100, auto-invite on `#pr-inv` and `#pr-inv2`); `u0`, `t1`, `t2`... are clients that do not log in; `w` is a witness (a plain
client in the channels, which sees every change); `o` an IRC operator. `own`, `mgr`, `op`, `v25`, `lo` and `ai` are admins of level 1
(exempt from the flood checks, so they can send commands at once; every command they run writes an `adminlog` row). In a
step text `<<label>>` is that client's nick, `<<svc>>` the service's nick and `<<id:label>>` a client's ident.
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import re

import seedgen
from presence import Pn

NOOP_SQL = "UPDATE channels SET flags = flags | {bit}, last_updated = EXTRACT(EPOCH FROM NOW())::int WHERE name = '{ch}';"


def L(l):
    return (l, "login")


def SAY(l, t):
    return (l, "say", t)


def IRC(l, t):
    return (l, "irc", t)


def J(l, chans):
    return (l, "irc", f"JOIN {chans}")


def SNAP(l, chans):
    return (l, "snap", chans)


def SQL(t):
    return ("*", "sql", t)


def WAIT(n):
    return ("*", "wait", n)


def registered_channels():
    """Every channel the seed registers (the `*` pseudo-channel and nothing else left out)."""
    names = ["#coder-com", "#cs-a", "#cs-b"] + list(seedgen.READ_CHANNELS) + list(seedgen.PR_CHANNELS)
    return sorted(set(names), key=str.lower)


def scenarios():
    S = []
    reg = registered_channels()

    # 1. After the start: what a plain client sees of every registered channel, before anyone has joined: the channel
    #    list, and for each the modes and their TS (329), the members (353) and the topic. A channel X is not in does not exist.
    steps = [("p", "irc", "LIST")]
    for i in range(0, len(reg), 8):
        steps.append(SNAP("p", " ".join(reg[i:i + 8])))
    S.append(Pn("burst", {"p": None}, steps))

    # 2. A plain client joins channels: the AUTOJOIN ones X holds, and the registered ones it does not (T13: the TS)
    ch_aj = ["#pr-aj", "#pr-mode", "#pr-fl", "#pr-topic", "#rd-main"]
    ch_na = ["#pr-na", "#pr-nb", "#pr-nc", "#cs-a", "#cs-b", "#rd-susp", "#rd-special", "#rd-purged", "#rd-flags", "#rd-many", "#rd-lv100"]
    steps = [("c1", "connect")] + [J("c1", c) for c in ch_aj + ch_na]
    steps += [SNAP("c1", " ".join(ch_aj + ch_na))]
    S.append(Pn("join-plain", {"c1": None}, steps, chans=ch_aj + ch_na))

    # 3. Auto-op and auto-voice on join, for each kind of user, in the plain, NOOP, STRICTOP and suspended channels
    four = "#pr-aj,#pr-noop,#pr-strict,#pr-susp"
    users = ["own", "ao", "vo", "avl", "sus", "none", "str", "v25"]
    cl = {u: f"pr_{u}" for u in users}
    cl.update({"anon": None, "w": None})
    steps = [L(u) for u in users] + [J("w", four)]
    steps += [J(u, four) for u in users] + [J("anon", four)]
    steps += [SNAP("w", four.replace(",", " "))]
    sc = Pn("automodes-join", cl, steps, chans=four.split(","), users=[f"pr_{u}" for u in users])
    sc.rules = [("T12", t12_join)]
    S.append(sc)

    # 4. Auto-op, auto-voice and auto-invite at login: the users are in the channels already and log in then
    cl = {u: f"pr_{u}" for u in users + ["ai"]}
    cl.update({"w": None})
    steps = [J("w", four)] + [J(u, four) for u in users] + [SNAP("w", four.replace(",", " "))]
    steps += [L(u) for u in users] + [L("ai")]
    steps += [SNAP("w", four.replace(",", " "))]
    sc = Pn("automodes-login", cl, steps, chans=four.split(",") + ["#pr-inv", "#pr-inv2"], users=[f"pr_{u}" for u in users + ["ai"]])
    sc.rules = [("T12", t12_login)]
    S.append(sc)

    # 5. STRICTOP enforcement and the setter notices
    cl = {"own": "pr_own", "op": "pr_op", "lo": "pr_lo", "anon": None, "w": None}
    ch = "#pr-strict"
    steps = [L("own"), L("op"), L("lo"), J("w", ch), J("own", ch), J("op", ch), J("lo", ch), J("anon", ch),
             IRC("own", f"MODE {ch} +o <<anon>>"),
             SAY("own", f"OP {ch}"),
             IRC("own", f"MODE {ch} +o <<lo>>"),
             SAY("own", f"OP {ch}"),
             IRC("own", f"MODE {ch} +oo <<lo>> <<anon>>"),
             SAY("own", f"OP {ch}"),
             IRC("own", f"MODE {ch} +o <<op>>"),
             IRC("own", f"MODE {ch} +v <<anon>>"),
             SAY("own", f"OP {ch} <<anon>>"),
             SAY("own", f"OP {ch} <<lo>>"),
             SAY("own", f"OP {ch} <<op>>"),
             IRC("op", f"MODE {ch} +o <<lo>>"),
             SNAP("w", ch)]
    S.append(Pn("enforce-strictop", cl, steps, chans=[ch], users=["pr_own", "pr_op", "pr_lo"]))

    # 6. NOOP turned on while X runs (the cached row reaches GNUWorld at its poll, X2 at once), then ops are deopped
    cl = {"own": "pr_own", "lo": "pr_lo", "anon": None, "w": None}
    ch = "#pr-flipn"
    steps = [L("own"), L("lo"), J("w", ch), J("own", ch), J("lo", ch), J("anon", ch),
             SQL(NOOP_SQL.format(bit=0x40000, ch=ch)), WAIT(9),
             IRC("own", f"MODE {ch} +o <<lo>>"),
             IRC("own", f"MODE {ch} +oo <<lo>> <<anon>>"),
             SAY("own", f"OP {ch} <<lo>>"),
             SAY("own", f"OP {ch}"),
             IRC("own", f"MODE {ch} +v <<anon>>"),
             SNAP("w", ch)]
    S.append(Pn("enforce-noop", cl, steps, chans=[ch], users=["pr_own", "pr_lo"]))

    # 7. A user suspended while logged in is deopped, the setter is told
    cl = {"own": "pr_own", "tsus": "pr_tsus", "w": None}
    ch = "#pr-flipu"
    steps = [L("own"), L("tsus"), J("w", ch), J("own", ch), J("tsus", ch),
             SQL("UPDATE users SET flags = flags | 1, last_updated = EXTRACT(EPOCH FROM NOW())::int WHERE user_name = 'pr_tsus';"), WAIT(9),
             IRC("own", f"MODE {ch} -o <<tsus>>"),
             IRC("own", f"MODE {ch} +o <<tsus>>"),
             SAY("own", f"OP {ch} <<tsus>>"),
             SNAP("w", ch),
             SQL("UPDATE users SET flags = flags & ~1, last_updated = EXTRACT(EPOCH FROM NOW())::int WHERE user_name = 'pr_tsus';")]
    S.append(Pn("enforce-globalsuspend", cl, steps, chans=[ch], users=["pr_own", "pr_tsus"]))

    # 7b. X deopped (by an operator's OPMODE; the mesh's `opmode` feature on): X ops itself again, tells the relay channel, and
    #     runs the enforcement of the channel (SUSPEND and STRICTOP turned on while it runs deop the operators)
    cl = {"o": (None, {"oper": True}), "own": "pr_own", "lo": "pr_lo", "w": None}
    three = "#pr-deopx,#pr-flipx,#pr-flips"
    steps = [L("own"), L("lo"), J("w", three), J("own", three), J("lo", three), J("o", "#pr-deopx"),
             IRC("own", "MODE #pr-flips +o <<lo>>"), IRC("own", "MODE #pr-flipx +o <<lo>>"),
             SQL(NOOP_SQL.format(bit=0x20000, ch="#pr-flips")), SQL(NOOP_SQL.format(bit=0x10, ch="#pr-flipx")), WAIT(9),
             SNAP("w", "#pr-deopx #pr-flipx #pr-flips"),
             IRC("o", "OPMODE #pr-deopx -o <<svc>>"), WAIT(12), SNAP("w", "#pr-deopx"),
             IRC("o", "OPMODE #pr-flipx -o <<svc>>"), WAIT(12), SNAP("w", "#pr-flipx"),
             IRC("o", "OPMODE #pr-flips -o <<svc>>"), WAIT(12), SNAP("w", "#pr-flips"),
             IRC("o", "OPMODE #pr-deopx -o <<own>>"), WAIT(3), SNAP("w", "#pr-deopx")]
    sc = Pn("xdeopped", cl, steps, chans=["#pr-deopx", "#pr-flipx", "#pr-flips"], users=["pr_own", "pr_lo"])
    sc.segments = True
    S.append(sc)

    # 8. The auto-topic: on a join, when the description changes (T4), when only another column does (T4)
    cl = {"w": None, "c1": None, "own": "pr_own"}
    steps = [J("w", "#pr-topic,#pr-topic2"), SNAP("w", "#pr-topic #pr-topic2"), J("c1", "#pr-topic,#pr-topic2"),
             SQL("UPDATE channels SET description = 'A new description', last_updated = EXTRACT(EPOCH FROM NOW())::int WHERE name = '#pr-topic2';"), WAIT(9),
             SNAP("w", "#pr-topic2"),
             SQL("UPDATE channels SET url = 'http://pr.example.test/new', last_updated = EXTRACT(EPOCH FROM NOW())::int WHERE name = '#pr-topic';"), WAIT(9),
             SNAP("w", "#pr-topic"),
             SQL("UPDATE channels SET comment = 'a comment only', last_updated = EXTRACT(EPOCH FROM NOW())::int WHERE name = '#pr-topic2';"), WAIT(9),
             SQL("UPDATE channels SET flags = flags | 524288, description = 'Autotopic turned on', last_updated = EXTRACT(EPOCH FROM NOW())::int WHERE name = '#pr-aj';"), WAIT(9),
             SNAP("w", "#pr-topic2 #pr-aj")]
    sc = Pn("autotopic", cl, steps, chans=["#pr-topic", "#pr-topic2", "#pr-aj"], users=[])
    sc.segments = True  # GNUWorld's poll (5 s) lands a topic change in the wait step, X2's notification in the sql step
    S.append(sc)

    # 9. The commands ------------------------------------------------------------------------------------------------
    S += command_scenarios()
    # 10. Idle channels (a lowered part_idle_chan and cache_interval on both: the idle half)
    S.append(idle_scenario())
    return S


def command_scenarios():
    S = []
    ch, lg = "#pr-cmd", "#pr-oplog"
    both = f"{ch},{lg}"

    # OP and DEOP
    cl = {"own": "pr_own", "lo": "pr_lo", "u0": None, "t1": None, "t2": None, "t3": None, "w": None}
    steps = [L("own"), L("lo"), J("w", both), J("own", both), J("lo", both), J("t1", both), J("t2", both), J("t3", both),
             SAY("u0", f"OP {ch}"), SAY("lo", f"OP {ch}"), SAY("lo", f"DEOP {ch} <<own>>")]
    for c in (ch, lg):
        steps += [SAY("own", f"OP {c}"), SAY("own", f"DEOP {c}"), SAY("own", f"OP {c}"),
                  SAY("own", f"OP {c} <<t1>>"), SAY("own", f"OP {c} <<t1>>"), SAY("own", f"OP {c} <<t2>> <<t3>>"),
                  SAY("own", f"DEOP {c} <<t1>> <<t2>>"), SAY("own", f"DEOP {c} <<t1>>"), SAY("own", f"OP {c} nobodyhere"),
                  SAY("own", f"OP {c} <<t1>> <<t1>>"), SAY("own", f"OP {c} <<t2>>,<<t3>>"), SAY("own", f"DEOP {c} <<svc>>"),
                  SAY("own", f"OP {c} <<lo>>"), SAY("own", f"DEOP {c} <<lo>> <<t2>> <<t3>> <<t1>>")]
    steps += [SAY("own", "OP"), SAY("own", "OP #nosuchchannel"), SAY("own", "OP #pr-nb"), SAY("own", "DEOP #pr-nb"), SAY("own", f"OP {ch} #x"),
              SNAP("w", both)]
    S.append(Pn("cmd-op-deop", cl, steps, chans=[ch, lg, "#pr-nb"], users=["pr_own", "pr_lo"]))

    # OP under NOOP and STRICTOP, and in a suspended channel
    cl = {"own": "pr_own", "t1": None, "w": None}
    steps = [L("own"), J("w", "#pr-noop,#pr-strict,#pr-susp"), J("own", "#pr-noop,#pr-strict,#pr-susp"), J("t1", "#pr-noop,#pr-strict,#pr-susp"),
             SAY("own", "OP #pr-noop"), SAY("own", "OP #pr-noop <<t1>>"), SAY("own", "OP #pr-strict <<t1>>"), SAY("own", "OP #pr-strict"),
             SAY("own", "OP #pr-susp"), SAY("own", "OP #pr-susp <<t1>>"), SAY("own", "DEOP #pr-strict"),
             SNAP("w", "#pr-noop #pr-strict #pr-susp")]
    S.append(Pn("cmd-op-refused", cl, steps, chans=["#pr-noop", "#pr-strict", "#pr-susp"], users=["pr_own"]))

    # VOICE and DEVOICE
    cl = {"v25": "pr_v25", "lo": "pr_lo", "own": "pr_own", "t1": None, "t2": None, "w": None}
    steps = [L("v25"), L("lo"), L("own"), J("w", both), J("v25", both), J("lo", both), J("own", both), J("t1", both), J("t2", both),
             SAY("lo", f"VOICE {ch}"), SAY("lo", f"DEVOICE {ch}")]
    for c in (ch, lg):
        steps += [SAY("v25", f"VOICE {c}"), SAY("v25", f"VOICE {c}"), SAY("v25", f"DEVOICE {c}"), SAY("v25", f"DEVOICE {c}"),
                  SAY("v25", f"VOICE {c} <<t1>>"), SAY("v25", f"VOICE {c} <<t1>> <<t2>>"), SAY("v25", f"DEVOICE {c} <<t1>> <<t2>>"),
                  SAY("v25", f"VOICE {c} <<t1>> <<t1>>"), SAY("v25", f"VOICE {c} nobodyhere"), SAY("v25", f"VOICE {c} <<own>>"),
                  SAY("v25", f"DEVOICE {c} <<own>>"), SAY("v25", f"VOICE {c} <<svc>>"), SAY("v25", f"DEVOICE {c} <<svc>>"),
                  SAY("v25", f"VOICE {c} <<t1>>,<<t2>>")]
    steps += [SAY("v25", "VOICE"), SAY("v25", "DEVOICE #nosuchchannel"), SAY("v25", "VOICE #pr-nb"), SAY("v25", "DEVOICE #pr-nb"), SNAP("w", both)]
    S.append(Pn("cmd-voice-devoice", cl, steps, chans=[ch, lg, "#pr-nb"], users=["pr_v25", "pr_lo", "pr_own"]))

    # INVITE
    many = ["#pr-aj", "#pr-mode", "#pr-fl", "#pr-topic", "#pr-topic2", "#pr-noop", "#pr-strict", "#pr-susp", "#pr-flipn", "#pr-flips", "#pr-cmd"]
    cl = {"own": "pr_own", "lo": "pr_lo", "mgr": "pr_mgr", "t1": None}
    steps = [L("own"), L("lo"), L("mgr"),
             SAY("t1", "INVITE #pr-inv"), SAY("lo", "INVITE #pr-inv"), SAY("own", "INVITE #pr-inv"), SAY("own", "INVITE #pr-inv #pr-inv2"),
             SAY("own", "INVITE #pr-inv,#pr-inv2"), SAY("own", "INVITE #nosuchchannel"), SAY("own", "INVITE #pr-na"),
             SAY("own", "INVITE #pr-na #pr-inv"), SAY("own", "INVITE"), SAY("own", "INVITE #pr-inv #pr-inv"),
             SAY("mgr", "INVITE " + " ".join(many[:10])), SAY("mgr", "INVITE " + ",".join(many[:11])),
             J("own", "#pr-inv"), SAY("own", "INVITE #pr-inv")]
    sc = Pn("cmd-invite", cl, steps, chans=["#pr-inv", "#pr-inv2", "#pr-na"] + many, users=["pr_own", "pr_lo", "pr_mgr"])
    sc.rules = [("T12", t12_invite)]
    S.append(sc)

    # TOPIC
    cl = {"own": "pr_own", "v25": "pr_v25", "mgr": "pr_mgr", "w": None}
    t145, t146 = "x" * 145, "y" * 146
    steps = [L("own"), L("v25"), L("mgr"), J("w", "#pr-topic3"), J("own", "#pr-topic3"),
             SAY("v25", "TOPIC #pr-topic3 not allowed"), SAY("own", "TOPIC #pr-topic3 Hello, topic one"), SNAP("w", "#pr-topic3"),
             SAY("mgr", "TOPIC #pr-topic3 " + t145), SAY("mgr", "TOPIC #pr-topic3 " + t146), SAY("mgr", "TOPIC #pr-topic3"),
             SAY("mgr", "TOPIC"), SAY("mgr", "TOPIC #nosuchchannel hello"), SAY("mgr", "TOPIC #pr-nb hello"),
             SAY("mgr", "TOPIC #pr-topic3 café ☃ snow"), SAY("mgr", "TOPIC #pr-topic3 with   spaces  kept"), SNAP("w", "#pr-topic3")]
    sc = Pn("cmd-topic", cl, steps, chans=["#pr-topic3", "#pr-nb"], users=["pr_own", "pr_v25", "pr_mgr"])
    sc.rules = [("T12", t12_topic_limit)]
    sc.rules_db = [("T12", t12_topic_rows)]
    S.append(sc)

    # MODE
    ch = "#pr-mode2"
    cl = {"op": "pr_op", "lo": "pr_lo", "own": "pr_own", "t1": None, "w": None}
    steps = [L("op"), L("lo"), L("own"), J("w", ch), J("op", ch), J("lo", ch), J("t1", ch), SNAP("w", ch)]
    for m in ("+m", "-m", "+l 10", "+l", "-l", "+k sekrit", "+k other", "-k sekrit", "-k", "+nt", "+n", "+ntm-t", "+b *!*@banned.example.test", "-b *!*@banned.example.test",
              "+o <<t1>>", "+v <<t1>>", "nosign", "+z", "+s", "-s", "+MC", "+u", "+D", "-C", "+kl", "+l abc", "+l 10x", "+b", "+i", "-i", "+R", "-R", "+k", "+c", "-c"):
        steps.append(SAY("op", f"MODE {ch} {m}"))
    steps += [SAY("lo", f"MODE {ch} +m"), SAY("own", f"MODE {ch} +m"), SAY("own", f"MODE {ch}"), SAY("own", "MODE"), SAY("own", f"MODE #nosuchchannel +m"),
              SAY("own", "MODE #pr-nb +m"), SNAP("w", ch)]
    S.append(Pn("cmd-mode", cl, steps, chans=[ch, "#pr-nb"], users=["pr_op", "pr_lo", "pr_own"]))

    # KICK
    ch = "#pr-kick"
    cl = {"own": "pr_own", "mgr": "pr_mgr", "op": "pr_op", "v25": "pr_v25", "t1": None, "t2": None, "t3": None, "t4": None, "t5": None, "w": None}
    jn = [J(t, ch) for t in ("t1", "t2", "t3", "t4", "t5")]
    steps = [L("own"), L("mgr"), L("op"), L("v25"), J("w", ch), J("own", ch), J("mgr", ch), J("op", ch), J("v25", ch)] + jn
    steps += [SAY("v25", f"KICK {ch} <<t1>>"), SAY("op", f"KICK {ch} <<t1>>"), SAY("op", f"KICK {ch} <<t2>> a reason with words"),
              SAY("op", f"KICK {ch} <<t2>>"), SAY("own", f"KICK {ch} nobodyhere"), SAY("own", f"KICK {ch} <<t3>>,<<t4>>"), SAY("own", f"KICK {ch} <<t5>> <<t3>>")] + [J("t3", ch), J("t4", ch)]
    steps += [SAY("op", f"KICK {ch} *!*<<id:t3>>@*"), SAY("mgr", f"KICK {ch} *!*<<id:t3>>@*"), SAY("mgr", f"KICK {ch} *!*<<id:t4>>@* masked kick"),
              J("t3", ch), J("t4", ch), SAY("mgr", f"KICK {ch} <<t3>> *!*<<id:t3>>@*"), SAY("mgr", f"KICK {ch} <<t3>> <<t3>>"), SAY("own", f"KICK {ch} <<svc>>"),
              SAY("own", f"KICK {ch} <<own>>"), SAY("op", f"KICK {ch} <<mgr>>"), SAY("own", f"KICK {ch} <<op>> bye"), SAY("own", "KICK"), SAY("own", f"KICK {ch}"),
              SAY("own", "KICK #nosuchchannel <<t1>>"), SAY("own", "KICK #pr-nb <<t1>>"), SNAP("w", ch)]
    S.append(Pn("cmd-kick", cl, steps, chans=[ch, "#pr-nb"], users=["pr_own", "pr_mgr", "pr_op", "pr_v25"]))

    # CLEARMODE
    ch = "#pr-clear"
    cl = {"own": "pr_own", "mgr": "pr_mgr", "op": "pr_op", "t1": None, "w": None}
    steps = [L("own"), L("mgr"), L("op"), J("w", ch), J("own", ch), J("mgr", ch), J("op", ch), J("t1", ch),
             IRC("own", f"MODE {ch} +imsk sekrit"), IRC("own", f"MODE {ch} +l 7"), SNAP("w", ch),
             SAY("op", f"CLEARMODE {ch}"), SNAP("w", ch), SAY("mgr", f"CLEARMODE {ch}"), SNAP("w", ch),
             IRC("own", f"MODE {ch} +ntC"), SAY("own", f"CLEARMODE {ch}"), SNAP("w", ch), SAY("own", "CLEARMODE"), SAY("own", "CLEARMODE #nosuchchannel"),
             SAY("own", "CLEARMODE #pr-nb")]
    S.append(Pn("cmd-clearmode", cl, steps, chans=[ch, "#pr-nb"], users=["pr_own", "pr_mgr", "pr_op"]))

    # JOIN and PART (a registered channel X is not in), and the forced forms
    ch = "#pr-nb"
    cl = {"op": "pr_op", "mgr": "pr_mgr", "own": "pr_own", "adm": "rd_a800", "t1": None, "w": None}
    steps = [L("op"), L("mgr"), L("own"), L("adm"),
             SAY("op", f"JOIN {ch}"), SAY("mgr", f"JOIN {ch}"), SAY("mgr", f"JOIN {ch}"), SNAP("w", ch), J("own", ch), J("t1", ch), SNAP("w", ch),
             SAY("mgr", f"PART {ch}"), SAY("own", f"PART {ch}"), SAY("own", f"PART {ch}"), SAY("own", f"JOIN {ch}"), SAY("own", "JOIN #nosuchchannel"),
             SAY("own", "JOIN"), SAY("own", "PART"), SAY("own", "PART #nosuchchannel"), SAY("own", "JOIN #rd-purged"),
             SAY("adm", f"FORCE {ch}"), SAY("adm", f"PART {ch}"), SAY("adm", f"JOIN {ch}"), SAY("adm", f"UNFORCE {ch}"), SNAP("w", ch),
             SAY("own", f"PART {ch}"), SAY("own", "JOIN #pr-na"), SNAP("w", "#pr-na"), SAY("own", "PART #pr-na")]
    S.append(Pn("cmd-join-part", cl, steps, chans=[ch, "#pr-na", "#rd-purged"], users=["pr_op", "pr_mgr", "pr_own", "rd_a800"]))

    # every command from a client that is not logged in (three clients: each stays under the 30 flood points)
    cl = {"u0": None, "u1": None, "u2": None, "w": None}
    steps = [J("w", "#pr-cmd")]
    steps += [SAY("u0", c) for c in ("OP #pr-cmd", "DEOP #pr-cmd", "VOICE #pr-cmd", "DEVOICE #pr-cmd", "INVITE #pr-inv", "TOPIC #pr-cmd hi", "MODE #pr-cmd +m")]
    steps += [SAY("u1", c) for c in ("KICK #pr-cmd nobody", "CLEARMODE #pr-cmd", "JOIN #pr-nb", "PART #pr-cmd")]
    steps += [SAY("u2", c) for c in ("OP", "MODE", "JOIN")]
    steps += [SNAP("w", "#pr-cmd")]
    S.append(Pn("cmd-unauthenticated", cl, steps, chans=["#pr-cmd", "#pr-nb"], users=[]))
    return S


def idle_scenario():
    """Run in the idle half (cache_interval 20 s, part_idle_chan 45 s on both). `#pr-idle-a` is touched by nothing and is parted;
    `-b` is kept used by a command, `-c` is SPECIAL, `-d` by channel messages, `-e` is joined once, then left alone: its PART
    (So long! ...) is seen. The times: the services started about 25 s before the first step."""
    steps = [("w", "connect"), J("w", "#pr-idle-b,#pr-idle-c,#pr-idle-d,#pr-idle-e"), SNAP("w", "#pr-idle-a #pr-idle-b #pr-idle-c #pr-idle-d #pr-idle-e")]
    for i in range(9):
        steps += [WAIT(10), SAY("w", "ISREG #pr-idle-b"), IRC("w", "PRIVMSG #pr-idle-d :still here")]
    steps += [SNAP("w", "#pr-idle-a #pr-idle-b #pr-idle-c #pr-idle-d #pr-idle-e")]
    sc = Pn("idle-part", {"w": None}, steps, chans=[f"#pr-idle-{c}" for c in "abcde"], users=[], only="idle")
    sc.merge = True
    sc.rules = [("F2", f2_idle_messages)]
    sc.rules_db = [("F2", f2_idle_messages)]
    return sc


# ---------------------------------------------------------------------------------------------------------------
# The scenario rules: each states a deviation row and checks the whole difference it explains (a rule gives nothing back,
# and the step stays unexpected, when what it expects is not there).


def _sort_names(lines):
    out = []
    for l in lines:
        m = re.match(r"^(\S+: \S+ 353 \S+ \S+ \S+ :)(.*)$", l)
        out.append(m.group(1) + " ".join(sorted(m.group(2).split())) if m else l)
    return out


def t12_join(g, r):
    """T12 (a): on a join AUTOOP is first (both flags op); GNUWorld's AUTOVOICE comes first, so `pr_ao` (AUTOOP and AUTOVOICE)
    is voiced by X and opped by X2. The rewrite turns X's voice of `<ao>` in `#pr-aj` and `#pr-strict` into X2's op, and
    its `+<ao>` in a NAMES into `@<ao>`."""
    ng = []
    for l in g:
        l = re.sub(r"^(\S+: X MODE (?:#pr-aj|#pr-strict)) \+v (<ao>)$", r"\1 +o \2", l)
        l = re.sub(r"^(\S+: \S+ 353 \S+ \S+ (?:#pr-aj|#pr-strict) :.*?)\+<ao>", r"\1@<ao>", l)
        ng.append(l)
    ng = _sort_names(ng)
    return (ng, _sort_names(r)) if ng != g else None


def t12_login(g, r):
    """T12 (a, b): at login NOOP no longer stops AUTOVOICE (X2 voices `ao`, `vo` and `avl` in `#pr-noop`, X does not), and
    STRICTOP is checked (X ops `str` at login and the enforcement deops it at once; X2 never ops it)."""
    nr = [l for l in r if not re.match(r"^\S+: X MODE #pr-noop \+v <(ao|vo|avl)>$", l)]
    nr = [re.sub(r"^(\S+: \S+ 353 \S+ \S+ #pr-noop :.*)$", lambda m: re.sub(r"\+(<(?:ao|vo|avl)>)", r"\1", m.group(1)), l) for l in nr]
    ng = [l for l in g if not re.match(r"^\S+: X MODE #pr-strict [+-]o <str>$", l)]
    ng, nr = _sort_names(ng), _sort_names(nr)
    return (ng, nr) if (ng != g or nr != r) else None


def t12_invite(g, r):
    """T12 (c): INVITE in the space form takes 10 channels (GNUWorld 9): X2's tenth invite is the extra line."""
    extra = [l for l in r if re.match(r"^\S+: X INVITE \S+ :#pr-flips$", l)]
    if len(extra) == 1 and not any(re.match(r"^\S+: X INVITE \S+ :#pr-flips$", l) for l in g):
        nr = [l for l in r if l not in extra]
        return (g, nr)
    return None


def t12_topic_limit(g, r):
    """T12 (e): the 145-character limit counts the `(user) ` prefix. A topic whose body is 145 characters is set by GNUWorld
    (prefix beyond the limit) and refused by X2."""
    err = [l for l in r if re.match(r"^\S+: X NOTICE \S+ :ERROR: Topic cannot exceed 145 chars$", l)]
    if not err:
        return None
    long = [l for l in g if re.match(r"^\S+: X TOPIC #\S+ :\(\w+\) x{100,}[\x00 ]*$", l)]
    if not long:
        return None
    return ([l for l in g if l not in long], [l for l in r if l not in err])


def t12_topic_rows(g, r):
    """T12 (e) in the rows: GNUWorld's adminlog row of the long TOPIC (the command succeeded) is not written by X2."""
    extra = [l for l in g if re.search(r"TOPIC '#pr-topic3 x{100,}'", l)]
    return ([l for l in g if l not in extra], r) if extra else None


def f2_idle_messages(g, r):
    """F2 (a finding): GNUWorld's X is +d (deaf), so a channel message never reaches it and keeps no channel used; X2 is told
    of the messages of its channels and counts them (`mark_used`). `#pr-idle-d`, kept alive by messages, stays under X2 and is
    parted by GNUWorld."""
    ng = [l for l in g if "#pr-idle-d" not in l]
    nr = [l for l in r if "#pr-idle-d" not in l]
    return (ng, nr) if (ng != g or nr != r) else None
