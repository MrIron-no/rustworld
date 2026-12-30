"""The phase 7 SET stage of the differential run (`diff.py --set-only`, README.md "Stage 7").

SET, played on X and then on X2 (one side after the other, as the read and acl stages do), from channel senders at 449, 450,
499 and 500, admins at the edges of every admin option, plain users, an alumnus and a user with F_NOADMIN (`seedgen.SET_*`:
users `set_*`, channels `#set-*`). Compared, per scenario:

- the notices each client got for every step (the sender's replies, the notices to the forced users of NOFORCE);
- the channel events an observer sees (`obs*` clients: the deops of NOOP, STRICTOP and SUSPEND, the topics of AUTOTOPIC,
  DESCRIPTION and URL, AUTOJOIN's join and part, X's own JOIN and PART), as a sorted list so a second topic shows;
- the account the mesh holds for a client after the steps marked so (CERTONLY, DISABLEAUTH);
- the relay-channel lines;
- the rows each database holds afterwards: `users` (flags, `language_id`, `maxlogins`, `last_updated_by`, whether a
  `totp_key` is set), `channels` (flags, `description`, `url`, `comment`, `channel_mode`, `userflags`), `levels` of the
  scenario's channels, `channellog` and `adminlog`.

A scenario step is `(label, text)` or `(label, text, options)`; the pseudo-steps are aclstage's (`!connect`, `!quit`,
`!join #chan`, `!snap`) and `!raw <line>` (a raw line from the client, for the observer's MODE). A scenario that leaves a
channel changed in a way X reacts to (NOOP, STRICTOP, SUSPEND, AUTOTOPIC, AUTOJOIN, X in the channel) ends by undoing it, after
`!snap`: X's cache keeps its half's writes while X2's half runs.
"""
import os
import re
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # python3 -I does not add the script's directory

import diff
import seedgen
from diff import GW, RW, psql_rows, DB_A, DB_B
from readstage import RSide
import aclstage
from aclstage import AclStage, relay_verdict, mask_dur, rule_r7, rule_u7, rule_s6_adminlog, j10

# ---------------------------------------------------------------------------------------------------------------
# Scenarios

PHASE9 = {"FLOODPRO", "FLOODPROGLINE", "MSGFLOOD", "MESSAGEFLOOD", "PRIVMSGFLOOD", "NOTICEFLOOD", "CTCPFLOOD", "FLOODPERIOD",
          "FLOODPRD", "REPEATFLOOD", "REPFLOOD", "MASSDEOPPRO", "NOTAKE", "TAKEREVENGE", "JOINLIM", "JOINMAX", "JOINMODE",
          "JOINPERIOD", "FLOATLIM", "FLOATMARGIN", "FLOATPERIOD", "FLOATGRACE", "FLOATMAX"}


def scn(name, clients, steps, chans=(), users=(), skipdb=()):
    sc = aclstage.scn(name, clients, steps, chans=chans, users=users)
    sc.group = "set"
    sc.skipdb = set(skipdb)
    return sc


def set_scenarios():
    S = []
    add = S.append
    M = lambda t: ("m", t)

    # entry, user options -------------------------------------------------------------------------------------------
    add(scn("usage", {"q": None, "m": "set_e500"}, [
        ("q", "SET"), ("q", "SET INVISIBLE"), ("q", "SET INVISIBLE ON"), ("q", "SET #set-noop NOOP ON"),
        M("SET"), M("SET #set-noop"), M("SET #set-noop NOOP"), M("SET INVISIBLE"), M("SET #set-none NOOP ON"),
        M("SET #SET-NOOP bogus on"), M("SET set-noop NOOP ON"), M("SET * ON"), M("SET #set-noop NOOP maybe"),
    ], chans=["#set-noop"], users=["set_e500"]))
    add(scn("user-flags", {"x": "set_x1"}, [
        ("x", "SET INVISIBLE ON"), ("x", "SET INVISIBLE ON"), ("x", "set invisible off"), ("x", "SET INVISIBLE maybe"),
        ("x", "SET INVISIBLE ON extra words"), ("x", "SET NOADDUSER ON"), ("x", "SET NOADDUSER OFF"), ("x", "SET NOADDUSER x"),
        ("x", "SET AUTOHIDE ON"), ("x", "SET AUTOHIDE OFF"), ("x", "SET autohide Off"), ("x", "SET AUTOHIDE"),
        ("x", "SET AUTOHIDE ON"), ("x", "SET NOADDUSER ON"),
    ], users=["set_x1"]))
    add(scn("user-certonly", {"n": "set_certno", "f": "set_certfp"}, [
        ("n", "SET CERTONLY ON", {"mesh": True}), ("n", "SET CERTONLY OFF", {"mesh": True}), ("n", "SET CERTONLY maybe"),
        ("f", "SET CERTONLY ON", {"mesh": True}), ("f", "SET CERTONLY ON"), ("f", "SET CERTONLY maybe"),
        ("f", "SET CERTONLY OFF", {"mesh": True}), ("f", "SET CERTONLY OFF"), ("f", "set certonly on", {"mesh": True}),
        ("f", "SET CERTONLY OFF", {"mesh": True}),
    ], users=["set_certno", "set_certfp"]))
    add(scn("user-lang", {"f": "set_xfr", "e": "set_x2"}, [
        ("f", "SET LANG EN"), ("f", "SET LANG fr"), ("f", "SET LANG xx"), ("f", "SET LANG ES"), ("f", "SET LANG"),
        ("f", "SET LANG EN extra"), ("e", "SET LANG FR"), ("e", "SET LANG DE"), ("e", "SET LANG fr"), ("e", "SET LANG ZZ"),
        ("e", "SET LANG EN"),
    ], users=["set_xfr", "set_x2"]))
    add(scn("disableauth", {"a": "set_a600", "p": "set_pl1", "d": "set_da1", "o": "set_daoff", "al": "set_alum", "n": "set_noadm"}, [
        ("a", "SET DISABLEAUTH ON", {"mesh": True}), ("a", "SET DISABLEAUTH ON"), ("a", "SET DISABLEAUTH maybe"),
        ("a", "SET DISABLEAUTH OFF", {"mesh": True}), ("a", "SET DISABLEAUTH OFF"), ("a", "SET DISABLEAUTH maybe"),
        ("a", "SET DISABLEAUTH ON"), ("a", "SET DISABLEAUTH OFF"),
        ("d", "SET DISABLEAUTH ON"), ("d", "SET DISABLEAUTH OFF"),
        ("o", "SET DISABLEAUTH OFF"), ("o", "SET DISABLEAUTH OFF"), ("o", "SET DISABLEAUTH ON"), ("o", "SET DISABLEAUTH OFF"),
        ("p", "SET DISABLEAUTH ON"), ("p", "SET DISABLEAUTH OFF"), ("p", "SET DISABLEAUTH maybe"),
        ("al", "SET DISABLEAUTH ON"), ("al", "SET DISABLEAUTH OFF"),
        ("n", "SET DISABLEAUTH ON"), ("n", "SET DISABLEAUTH OFF"), ("n", "SET DISABLEAUTH ON"),
    ], users=["set_a600", "set_pl1", "set_da1", "set_daoff", "set_alum", "set_noadm"]))
    add(scn("nopurge-user", {"a": "set_npadm", "p": "set_pl2", "t": "set_npt2"}, [
        ("a", "SET NOPURGE ON"), ("a", "SET NOPURGE OFF"), ("a", "SET NOPURGE set_npt1 ON"), ("a", "SET NOPURGE set_npt1 off"),
        ("a", "SET NOPURGE set_npt3 OFF"), ("a", "SET NOPURGE set_npt3 ON"), ("a", "SET NOPURGE set_npt2"),
        ("a", "SET NOPURGE set_npt2 maybe"), ("a", "SET NOPURGE nobodyhere ON"), ("a", "SET NOPURGE =<<t>> ON"),
        ("a", "SET NOPURGE =<<t>> OFF"), ("a", "SET NOPURGE maybe"), ("a", "SET NOPURGE"), ("a", "SET NOPURGE set_npt1 ON extra"),
        ("a", "SET NOPURGE SET_NPT1 OFF"), ("a", "SET NOPURGE set_npadm ON"),
        ("p", "SET NOPURGE ON"), ("p", "SET NOPURGE set_npt1 ON"), ("p", "SET NOPURGE maybe"),
    ], users=["set_npadm", "set_pl2", "set_npt1", "set_npt2", "set_npt3"]))
    add(scn("user-misc", {"q": None, "x": "set_x3", "a": "set_a1"}, [
        ("q", "SET NOPURGE ON"), ("x", "SET MAXLOGINS 2"), ("x", "SET MAXLOGINS 0"), ("x", "SET TOTP ON"),
        ("x", "SET TOTP CONFIRM 123456"), ("x", "SET NONOTES ON"), ("x", "SET BOGUS ON"), ("x", "SET * ON"),
        ("x", "SET KEYWORDS foo"), ("x", "SET NOPURGE ON"), ("x", "SET DISABLEAUTH ON"),
        ("a", "SET TOTP CONFIRM x"), ("a", "SET TOTP ON"), ("a", "SET MAXLOGINS 2"),
    ], users=["set_x3", "set_a1"]))

    # channel manager options -----------------------------------------------------------------------------------------
    add(scn("noop", {"obs": None, "m": "set_e500", "e4": "set_e499", "o": "set_o200", "v": "set_v100"}, [
        ("m", "JOIN #set-noop"), ("obs", "!join #set-noop"), ("o", "!join #set-noop"), ("v", "!join #set-noop"),
        ("e4", "SET #set-noop NOOP ON"), M("SET #set-noop NOOP maybe"), M("SET #set-noop NOOP"), M("SET #set-noop NOOP ON"),
        M("SET #set-noop NOOP on"), ("o", "!join #set-noop"), M("SET #set-noop NOOP OFF"), M("SET #set-noop NOOP OFF"),
        ("e4", "SET #set-noop NOOP OFF"), ("m", "!snap"), M("PART #set-noop"),
    ], chans=["#set-noop"], users=["set_e500", "set_e499", "set_o200", "set_v100"]))
    add(scn("strictop", {"obs": None, "m": "set_e500", "e4": "set_e499", "o": "set_o200", "v": "set_v100"}, [
        ("m", "JOIN #set-strict"), ("obs", "!join #set-strict"), ("o", "!join #set-strict"), ("v", "!join #set-strict"),
        ("o", "!raw MODE #set-strict +o <<obs>>"),
        ("e4", "SET #set-strict STRICTOP ON"), M("SET #set-strict STRICTOP maybe"), M("SET #set-strict STRICTOP ON"),
        M("SET #set-strict STRICTOP ON"), M("SET #set-strict STRICTOP OFF"), M("SET #set-strict STRICTOP OFF"),
        ("m", "!snap"), M("PART #set-strict"),
    ], chans=["#set-strict"], users=["set_e500", "set_e499", "set_o200", "set_v100"]))
    add(scn("strictop-before", {"obs": None, "m": "set_e500", "o": "set_o200"}, [
        ("obs", "!join #set-strict"), ("m", "JOIN #set-strict"), ("o", "!join #set-strict"),
        M("SET #set-strict STRICTOP ON"), M("SET #set-strict STRICTOP OFF"), ("m", "!snap"), M("PART #set-strict"),
    ], chans=["#set-strict"], users=["set_e500", "set_o200"]))
    add(scn("oplog", {"m": "set_e500", "e4": "set_e499"}, [
        ("e4", "SET #set-oplog OPLOG ON"), M("SET #set-oplog OPLOG ON"), M("SET #set-oplog OPLOG ON"), M("SET #set-oplog OPLOG maybe"),
        M("SET #set-oplog OPLOG"), M("SET #set-oplog oplog off"), M("SET #set-oplog OPLOG OFF"), ("e4", "SET #set-oplog OPLOG OFF"),
        M("SET #set-oplog OPLOG ON"),
    ], chans=["#set-oplog"], users=["set_e500", "set_e499"]))
    add(scn("autotopic", {"obs": None, "m": "set_e500", "e5": "set_e450", "e4": "set_e449"}, [
        ("obs", "!join #set-topic"), ("m", "JOIN #set-topic"),
        M("SET #set-topic DESC First description"), M("SET #set-topic URL http://topic.example.test/a"),
        ("e4", "SET #set-topic AUTOTOPIC ON"), ("e5", "SET #set-topic AUTOTOPIC maybe"), ("e5", "SET #set-topic AUTOTOPIC ON"),
        ("e5", "SET #set-topic AUTOTOPIC ON"), M("SET #set-topic DESC Second description"), M("SET #set-topic URL"),
        M("SET #set-topic URL http://topic.example.test/b"), M("SET #set-topic DESC"), M("SET #set-topic DESC Third description"),
        ("e5", "SET #set-topic DESCRIPTION Fourth, with   spaces"), ("e5", "SET #set-topic AUTOTOPIC OFF"),
        M("SET #set-topic DESC Fifth, no topic"), ("e5", "SET #set-topic AUTOTOPIC OFF"), ("m", "!snap"), M("PART #set-topic"),
    ], chans=["#set-topic"], users=["set_e500", "set_e450", "set_e449"]))
    add(scn("autojoin", {"obs": None, "m": "set_e500", "e4": "set_e499"}, [
        ("obs", "!join #set-join"), ("e4", "SET #set-join AUTOJOIN ON"), M("SET #set-join AUTOJOIN maybe"), M("SET #set-join AUTOJOIN ON"),
        M("SET #set-join AUTOJOIN ON"), M("SET #set-join AUTOJOIN OFF"), M("SET #set-join AUTOJOIN OFF"), M("SET #set-join AUTOJOIN"),
        ("e4", "SET #set-join AUTOJOIN OFF"), M("SET #set-join AUTOJOIN ON"), M("PART #set-join"), M("SET #set-join AUTOJOIN OFF"),
        M("JOIN #set-join"), M("SET #set-join AUTOJOIN ON"), M("SET #set-join AUTOJOIN OFF"), M("SET #set-join AUTOJOIN OFF"),
    ], chans=["#set-join"], users=["set_e500", "set_e499"]))
    add(scn("userflags", {"m": "set_e450", "e4": "set_e449"}, [
        M("SET #set-uf USERFLAGS"), M("SET #set-uf USERFLAGS OP"), M("SET #set-uf USERFLAGS"), M("SET #set-uf USERFLAGS VOICE"),
        M("SET #set-uf USERFLAGS NONE"), M("SET #set-uf USERFLAGS 1"), M("SET #set-uf USERFLAGS 2"), M("SET #set-uf USERFLAGS 0"),
        M("SET #set-uf USERFLAGS 3"), M("SET #set-uf USERFLAGS -1"), M("SET #set-uf USERFLAGS abc"), M("SET #set-uf userflags op"),
        M("SET #set-uf USERFLAGS 99999999999"), M("SET #set-uf USERFLAGS 01"), M("SET #set-uf USERFLAGS 1x"), M("SET #set-uf USERFLAGS OP VOICE"),
        ("e4", "SET #set-uf USERFLAGS"), ("e4", "SET #set-uf USERFLAGS 1"), M("SET #set-uf USERFLAGS NONE"),
    ], chans=["#set-uf"], users=["set_e450", "set_e449"]))
    add(scn("mode", {"obs": None, "m": "set_e450", "e4": "set_e449"}, [
        M("SET #set-mode MODE"), ("obs", "!join #set-mode"), M("SET #set-mode MODE"), ("e4", "SET #set-mode MODE"),
        ("obs", "!raw MODE #set-mode +smi"), M("SET #set-mode MODE"), ("obs", "!raw MODE #set-mode +l 30"), M("SET #set-mode mode"),
        ("obs", "!raw MODE #set-mode +k secretkey"), M("SET #set-mode MODE"),
        ("obs", "!raw MODE #set-mode +rcCDMk 99999 abcdefghijklmnopqrstuvw"), M("SET #set-mode MODE"), ("m", "!snap"),
        ("obs", "!raw MODE #set-mode -smirlkcCDM"), M("SET #set-mode MODE extra words"),
    ], chans=["#set-mode"], users=["set_e450", "set_e449"]))
    add(scn("mode-float", {"obs": None, "m": "set_e450"}, [
        M("SET #set-float MODE"), ("obs", "!join #set-float"), ("obs", "!raw MODE #set-float +l 40"), M("SET #set-float MODE"),
        ("obs", "!raw MODE #set-float +k keyk"), M("SET #set-float MODE"),
    ], chans=["#set-float"], users=["set_e450"]))
    desc300 = "d" * 300
    add(scn("desc", {"m": "set_e450", "e4": "set_e449"}, [
        M("SET #set-desc DESC"), M("SET #set-desc DESC A plain description"), M("SET #set-desc DESCRIPTION  words   spaced   out "),
        M("SET #set-desc DESC it's a \"quoted\" 100% %s %n description"), M("SET #set-desc desc " + "d" * 100),
        M("SET #set-desc DESC " + desc300), M("SET #set-desc DESC " + "d" * 301), M("SET #set-desc DESC " + "e" * 380),
        M("SET #set-desc DESC " + "e" * 381), M("SET #set-desc DESC " + "é" * 200), M("SET #set-desc DESC " + "é" * 150),
        M("SET #set-desc DESC café ☃"), ("e4", "SET #set-desc DESC refused"), ("e4", "SET #set-desc DESC"),
        M("SET #set-desc DESC " + " ".join(["wordy"] * 60)), M("SET #set-desc DESC end"),
    ], chans=["#set-desc"], users=["set_e450", "set_e449"]))
    add(scn("url", {"m": "set_e450", "e4": "set_e449"}, [
        M("SET #set-url URL"), M("SET #set-url URL http://example.test/a"), M("SET #set-url url HTTP://Example.Test/B?x=1&y=%20"),
        M("SET #set-url URL " + "u" * 128), M("SET #set-url URL " + "u" * 129), M("SET #set-url URL two words"),
        M("SET #set-url URL it's \"quoted\""), ("e4", "SET #set-url URL refused"), ("e4", "SET #set-url URL"), M("SET #set-url URL end"),
    ], chans=["#set-url"], users=["set_e450", "set_e449"]))
    add(scn("edges", {"e4": "set_e449", "e45": "set_e450", "e49": "set_e499", "e5": "set_e500"}, [
        ("e49", "SET #set-oplog OPLOG ON"), ("e49", "SET #set-oplog NOOP ON"), ("e49", "SET #set-oplog STRICTOP ON"),
        ("e49", "SET #set-oplog AUTOJOIN ON"), ("e49", "SET #set-oplog AUTOTOPIC OFF"), ("e49", "SET #set-oplog USERFLAGS 1"),
        ("e49", "SET #set-oplog DESC edge 499"), ("e49", "SET #set-oplog URL http://e499.example"), ("e49", "SET #set-oplog MODE"),
        ("e4", "SET #set-oplog AUTOTOPIC OFF"), ("e4", "SET #set-oplog USERFLAGS 1"), ("e4", "SET #set-oplog MODE"),
        ("e4", "SET #set-oplog DESC edge 449"), ("e4", "SET #set-oplog URL http://e449.example"), ("e4", "SET #set-oplog OPLOG OFF"),
        ("e45", "SET #set-oplog NOOP OFF"), ("e45", "SET #set-oplog STRICTOP OFF"), ("e45", "SET #set-oplog AUTOJOIN OFF"),
        ("e45", "SET #set-oplog AUTOTOPIC OFF"), ("e45", "SET #set-oplog USERFLAGS 2"), ("e45", "SET #set-oplog DESC edge 450"),
        ("e45", "SET #set-oplog URL http://e450.example"), ("e45", "SET #set-oplog MODE"), ("e45", "SET #set-oplog OPLOG OFF"),
        ("e5", "SET #set-oplog NOOP OFF"), ("e5", "SET #set-oplog STRICTOP OFF"), ("e5", "SET #set-oplog AUTOJOIN OFF"),
        ("e5", "SET #set-oplog OPLOG OFF"), ("e5", "SET #set-oplog USERFLAGS 0"),
    ], chans=["#set-oplog"], users=["set_e449", "set_e450", "set_e499", "set_e500"]))
    add(scn("plain-senders", {"p5": "set_p500", "p4": "set_p450"}, [
        ("p5", "SET #set-plain NOOP ON"), ("p5", "SET #set-plain NOOP OFF"), ("p5", "SET #set-plain OPLOG ON"),
        ("p5", "SET #set-plain URL http://plain.example"), ("p5", "SET #set-plain CAUTION ON"), ("p5", "SET #set-plain OPLOG OFF"),
        ("p4", "SET #set-plain NOOP ON"), ("p4", "SET #set-plain DESC from 450"), ("p4", "SET #set-plain USERFLAGS 1"),
        ("p4", "SET #set-plain STRICTOP ON"), ("p4", "SET #set-plain MODE"), ("p4", "SET #set-plain USERFLAGS NONE"),
    ], chans=["#set-plain"], users=["set_p500", "set_p450"]))

    # admin channel flags ---------------------------------------------------------------------------------------------
    def flags(name, chan, opts, low, ok, extra=()):
        steps = []
        for o in opts:
            steps += [(low, f"SET {chan} {o} ON"), (ok, f"SET {chan} {o} ON"), (ok, f"SET {chan} {o} on"), (ok, f"SET {chan} {o} maybe"),
                      (ok, f"SET {chan} {o}"), (ok, f"SET {chan} {o} OFF"), (ok, f"SET {chan} {o} OFF"), (low, f"SET {chan} {o} OFF")]
        steps += list(extra)
        add(scn(name, {low: f"set_a{low[1:]}", ok: f"set_a{ok[1:]}", "m": "set_e500"}, steps, chans=[chan],
                users=[f"set_a{low[1:]}", f"set_a{ok[1:]}", "set_e500"]))
    flags("adm-501", "#set-adm", ["CAUTION", "NOPURGE", "TEMPMAN", "VACATION"], "a500", "a501", [("m", "SET #set-adm CAUTION ON"), ("m", "SET #set-adm TEMPMAN OFF")])
    flags("adm-750", "#set-adm", ["NOREG", "SPECIAL", "NEVERREG"], "a749", "a750")
    flags("adm-mia", "#set-adm", ["MIA"], "a799", "a800")
    add(scn("adm-mixed-case", {"a": "set_a750"}, [
        ("a", "set #SET-ADM2 caution on"), ("a", "SET #set-adm2 Special On"), ("a", "SET #set-adm2 CAUTION OFF"), ("a", "SET #set-adm2 special off"),
        ("a", "SET #SET-ADM2 NOPURGE ON"), ("a", "SET #set-adm2 NOPURGE OFF"),
    ], chans=["#set-adm2"], users=["set_a750"]))
    add(scn("adm-low", {"a1": "set_a1", "al": "set_alum", "n": "set_noadm", "p": "set_pl3", "m": "set_e500"}, [
        ("a1", "SET #set-adm CAUTION ON"), ("a1", "SET #set-adm NOREG ON"), ("a1", "SET #set-adm LOCKED ON"), ("a1", "SET #set-adm SUSPEND ON reason"),
        ("a1", "SET #set-adm NOFORCE ON"), ("a1", "SET #set-adm MIA ON"), ("a1", "SET #set-adm COMMENT text"),
        ("al", "SET #set-adm CAUTION ON"), ("al", "SET #set-adm LOCKED ON"), ("al", "SET #set-adm SUSPEND ON reason"),
        ("n", "SET #set-adm NOFORCE ON"), ("n", "SET #set-adm LOCKED ON"), ("n", "SET #set-adm COMMENT text"),
        ("p", "SET #set-adm CAUTION ON"), ("p", "SET #set-adm LOCKED ON"), ("p", "SET #set-adm NOFORCE ON"),
        ("m", "SET #set-adm SUSPEND ON reason"), ("m", "SET #set-adm MIA ON"), ("m", "SET #set-adm COMMENT text"),
    ], chans=["#set-adm"], users=["set_a1", "set_alum", "set_noadm", "set_pl3", "set_e500"]))
    add(scn("locked", {"a5": "set_a599", "a6": "set_a600", "a1": "set_a501", "m": "set_e500", "e4": "set_e450"}, [
        ("a5", "SET #set-adm LOCKED ON"), ("a6", "SET #set-adm LOCKED ON"), ("a6", "SET #set-adm LOCKED ON"), ("a6", "SET #set-adm LOCKED maybe"),
        ("a6", "SET #set-adm LOCKED"), ("a6", "SET #set-adm CAUTION ON"), ("a5", "SET #set-adm CAUTION OFF"), ("a1", "SET #set-adm CAUTION OFF"),
        ("m", "SET #set-adm NOOP ON"), ("m", "SET #set-adm DESC locked"), ("e4", "SET #set-adm URL locked"), ("m", "SET #set-adm BOGUS ON"),
        ("m", "SET #set-adm FLOODPRO ON"), ("m", "SET #set-adm LOCKED OFF"), ("a5", "SET #set-adm LOCKED OFF"), ("a6", "SET #set-adm CAUTION OFF"),
        ("a6", "SET #set-adm LOCKED OFF"), ("a6", "SET #set-adm LOCKED OFF"), ("m", "SET #set-adm NOOP OFF"), ("a6", "SET #set-adm LOCKED ON"),
        ("m", "SET #set-adm OPLOG ON"), ("a6", "SET #set-adm LOCKED OFF"), ("m", "SET #set-adm OPLOG OFF"),
    ], chans=["#set-adm"], users=["set_a599", "set_a600", "set_a501", "set_e500", "set_e450"]))
    add(scn("locked-seeded", {"a5": "set_a599", "a6": "set_a600", "m": "set_e500"}, [
        ("m", "SET #set-locked NOOP ON"), ("m", "SET #set-locked LOCKED OFF"), ("a5", "SET #set-locked CAUTION ON"), ("a6", "SET #set-locked CAUTION ON"),
        ("a6", "SET #set-locked CAUTION OFF"), ("m", "SET #set-locked DESC changed"), ("a6", "SET #set-locked LOCKED OFF"),
        ("m", "SET #set-locked DESC changed by the manager"), ("m", "SET #set-locked OPLOG ON"), ("m", "SET #set-locked OPLOG OFF"),
        ("a6", "SET #set-locked LOCKED ON"), ("m", "SET #set-locked OPLOG ON"),
    ], chans=["#set-locked"], users=["set_a599", "set_a600", "set_e500"]))
    add(scn("suspend", {"obs": None, "m": "set_e500", "a5": "set_a599", "a6": "set_a600", "o": "set_o200", "v": "set_v100"}, [
        ("m", "JOIN #set-susp"), ("obs", "!join #set-susp"), ("o", "!join #set-susp"), ("v", "!join #set-susp"),
        ("a5", "SET #set-susp SUSPEND ON abuse"), ("a6", "SET #set-susp SUSPEND"), ("a6", "SET #set-susp SUSPEND ON"),
        ("a6", "SET #set-susp SUSPEND maybe because"), ("a6", "SET #set-susp SUSPEND OFF"), ("a6", "SET #set-susp SUSPEND ON abuse of the channel"),
        ("a6", "SET #set-susp SUSPEND ON again"), ("m", "SET #set-susp NOOP ON"), ("o", "!join #set-susp"),
        ("a6", "SET #set-susp suspend off it's \"fine\" now"), ("a6", "SET #set-susp SUSPEND OFF twice"), ("m", "SET #set-susp OPLOG ON"),
        ("m", "SET #set-susp OPLOG OFF"), ("a6", "SET #set-susp SUSPEND ON " + "r" * 200), ("a6", "SET #set-susp SUSPEND OFF " + "r" * 40),
        ("m", "!snap"), M("PART #set-susp"),
    ], chans=["#set-susp"], users=["set_e500", "set_a599", "set_a600", "set_o200", "set_v100"]))
    add(scn("noforce", {"a1": "set_a1", "a9": "set_a999", "a10": "set_a1000"}, [
        ("a1", "SET #set-force NOFORCE ON"), ("a9", "SET #set-force NOFORCE ON"), ("a10", "SET #set-force NOFORCE maybe"),
        ("a10", "SET #set-force NOFORCE"), ("a10", "SET #set-force NOFORCE ON"), ("a10", "SET #set-force NOFORCE OFF"),
        ("a10", "SET #set-force NOFORCE OFF"), ("a10", "FORCE #set-force"), ("a10", "SET #set-force NOFORCE ON"),
        ("a10", "SET #set-force NOOP ON"), ("a10", "SET #set-force NOOP OFF"), ("a1", "FORCE #set-force"), ("a10", "UNFORCE #set-force"),
        ("a10", "SET #set-force NOFORCE OFF"), ("a10", "SET #set-force NOFORCE ON"), ("a10", "SET #set-force NOFORCE OFF"),
    ], chans=["#set-force"], users=["set_a1", "set_a999", "set_a1000"]))
    # X crashes (segmentation fault: bug CS-69) when NOFORCE ON removes a forced entry, so this one runs on X2 alone and X2's replies are
    # compared with what SETCommand.cc 786-854 sends: the forced users' notices in user-id order, the sender's status first.
    nf = scn("noforce-forced", {"a1": "set_a1", "a7": "set_a750", "a10": "set_a1000"}, [
        ("a1", "FORCE #set-force"), ("a7", "FORCE #set-force"), ("a10", "FORCE #set-force"),
        ("a10", "SET #set-force NOFORCE ON"), ("a1", "SET #set-force OPLOG ON"), ("a7", "SET #set-force OPLOG ON"),
        ("a10", "SET #set-force OPLOG ON"), ("a10", "SET #set-force OPLOG OFF"), ("a1", "UNFORCE #set-force"), ("a10", "UNFORCE #set-force"),
        ("a10", "SET #set-force NOFORCE OFF"),
    ], chans=["#set-force"], users=["set_a1", "set_a750", "set_a1000"])
    nf.x2only = True
    nf.source = {7: ["a1: NOTICE NOFORCE for #set-force is ON", "a1: NOTICE Removed your temporary access of 1 from channel #set-force",
                     "a10: NOTICE NOFORCE for #set-force is ON", "a7: NOTICE NOFORCE for #set-force is ON",
                     "a7: NOTICE Removed your temporary access of 750 from channel #set-force"],
                 8: ["a1: NOTICE Sorry, you have insufficient access to perform that command"],
                 9: ["a7: NOTICE Sorry, you have insufficient access to perform that command"],
                 10: ["a10: NOTICE OPLOG for #set-force is ON"], 11: ["a10: NOTICE OPLOG for #set-force is OFF"],
                 12: ["a1: NOTICE You don't appear to have a forced access in #set-force, perhaps it expired?"],
                 13: ["a10: NOTICE Removed your temporary access of 1000 from channel #set-force"],
                 14: ["a10: NOTICE NOFORCE for #set-force is OFF"]}
    add(nf)
    add(scn("comment", {"a5": "set_a599", "a6": "set_a600", "m": "set_e500"}, [
        ("a5", "SET #set-comment COMMENT a comment"), ("m", "SET #set-comment COMMENT a comment"), ("a6", "SET #set-comment COMMENT"),
        ("a6", "SET #set-comment COMMENT first comment"), ("a6", "SET #set-comment comment  words   spaced  out "),
        ("a6", "SET #set-comment COMMENT it's a \"quoted\" 100% %s %n comment"), ("a6", "SET #set-comment COMMENT " + "c" * 200),
        ("a6", "SET #set-comment COMMENT " + "c" * 201), ("a6", "SET #set-comment COMMENT " + "é" * 100),
        ("a6", "SET #set-comment COMMENT " + "é" * 101), ("a6", "SET #set-comment COMMENT"), ("a6", "SET #set-comment COMMENT ON"),
    ], chans=["#set-comment"], users=["set_a599", "set_a600", "set_e500"]))
    add(scn("chsusp", {"obs": None, "m": "set_e500", "a6": "set_a600"}, [
        ("obs", "!join #set-chsusp"), M("SET #set-chsusp NOOP ON"), M("SET #set-chsusp DESC suspended"), ("a6", "SET #set-chsusp OPLOG ON"),
        ("a6", "FORCE #set-chsusp"), ("a6", "SET #set-chsusp AUTOJOIN ON"), ("a6", "SET #set-chsusp AUTOJOIN ON"),
        ("a6", "SET #set-chsusp AUTOJOIN OFF"), ("a6", "SET #set-chsusp OPLOG ON"), ("a6", "SET #set-chsusp OPLOG OFF"),
        ("a6", "UNFORCE #set-chsusp"), ("a6", "!snap"), ("a6", "PART #set-chsusp"),
    ], chans=["#set-chsusp"], users=["set_e500", "set_a600"]))
    add(scn("misc-options", {"m": "set_e500", "a6": "set_a600"}, [
        ("m", "SET #set-misc " + o) for o in (
            "FLOODPRO ON", "FLOODPRO 5", "FLOODPROGLINE ON", "MSGFLOOD 5", "MESSAGEFLOOD 5", "PRIVMSGFLOOD 5", "NOTICEFLOOD 5",
            "CTCPFLOOD 5", "FLOODPERIOD 20", "FLOODPRD 20", "REPEATFLOOD 5", "REPFLOOD 5", "MASSDEOPPRO 3", "NOTAKE ON", "TAKEREVENGE ON",
            "JOINLIM ON", "JOINMAX 3", "JOINMODE +r", "JOINPERIOD 30", "FLOATLIM 5", "FLOATMARGIN 3", "FLOATPERIOD 20", "FLOATGRACE 1",
            "FLOATMAX 100", "KEYWORDS foo bar", "NOVOICE ON", "WELCOME hello world", "NONOTES ON", "BOGUS ON", "NOOP", "floodpro on",
        )] + [("a6", "SET #set-misc KEYWORDS admin keywords"), ("a6", "SET #set-misc WELCOME admin welcome")],
        chans=["#set-misc"], users=["set_e500", "set_a600"], skipdb=["channels"]))
    return S


# ---------------------------------------------------------------------------------------------------------------
# Expected differences. Each rule: (tag, fn(g, r, kind, step, steps) -> (g, r) or None), `steps` the scenario's step list.

SET_STEP = re.compile(r"^SET\s+(#\S+)\s+(\S+)(?:\s+(.*))?$", re.I)
USER_STEP = re.compile(r"^SET\s+([^#\s]\S*)(?:\s+(.*))?$", re.I)
INVALID_CH = "NOTICE ERROR: Invalid channel setting."


def step_option(text):
    """(channel or None, option upper, rest) of a SET step text."""
    m = SET_STEP.match(text)
    if m:
        return m.group(1), m.group(2).upper(), (m.group(3) or "")
    m = USER_STEP.match(text)
    if m:
        return None, m.group(1).upper(), (m.group(2) or "")
    return None, "", ""


def _unknown_option(options):
    def rule(g, r, kind, step, steps):
        lab, text = aclstage.step_of(step)
        if kind != "replies" or not lab:
            return None
        ch, opt, _ = step_option(text)
        if ch is None or r != [f"{lab}: {INVALID_CH}"] or g == r or opt not in options:
            return None
        return list(r), r
    return rule


rule_v2 = _unknown_option(PHASE9)                       # V2: phase 9's options are answered as an unknown option until phase 9
rule_d6 = _unknown_option({"KEYWORDS"})                  # D6: KEYWORDS is not ported
rule_d17 = _unknown_option({"NOVOICE", "WELCOME"})       # D17: NOVOICE and WELCOME are not ported


def rule_d7(g, r, kind, step, steps):
    """D7: NONOTES is not ported: X sets the flag (F_NONOTES), X2 answers `Invalid option.`"""
    lab, text = aclstage.step_of(step)
    if kind != "replies" or not lab:
        return None
    ch, opt, _ = step_option(text)
    if ch is None and opt == "NONOTES" and r == [f"{lab}: NOTICE Invalid option."] and g != r:
        return list(r), r
    return None


def users_of(steps):
    """label -> user name, from the scenario's LOGIN steps."""
    out = {}
    for st in steps:
        m = re.match(r"^LOGIN (\S+) ", st[1])
        if m:
            out[st[0]] = m.group(1)
    return out


# H1: the image's GNUWorld is built without NEW_IRCU_FEATURES (include/gnuworld_config.h), which compiles SETCommand.cc's AUTOHIDE and
# CERTONLY (136-199) out: X answers `Invalid option.` to both, whatever the value. X2's replies are checked against what the source
# would answer (the texts of responses 195-198 and 225, and the usage line), by the user's fingerprints.
FP_USERS = {"set_certfp", "set_certon"}
H1_OPTIONS = {"AUTOHIDE", "CERTONLY"}


def h1_expected(option, value, user):
    if option == "AUTOHIDE" and value in ("ON", "OFF"):
        return rf"Your AUTOHIDE setting is now {value}\."
    if option == "CERTONLY" and value == "ON":
        return r"Your CERTONLY setting is now ON\." if user in FP_USERS else r"You currently don't have any fingerprints added to your account\. .*"
    if option == "CERTONLY" and value == "OFF":
        return r"Your CERTONLY setting is now OFF\."
    return rf"value of {option} must be ON or OFF"


def rule_h1(g, r, kind, step, steps):
    """H1 (replies): `SET AUTOHIDE` / `SET CERTONLY` (word 1 without `#`) is an invalid option in the image's X; X2's answer is the
    one the source gives (V5's refusal without a fingerprint included)."""
    lab, text = aclstage.step_of(step)
    if kind != "replies" or not lab:
        return None
    ch, opt, rest = step_option(text)
    if ch is not None or opt not in H1_OPTIONS or g != [f"{lab}: NOTICE Invalid option."] or len(r) != 1:
        return None
    value = (rest.split() or [""])[0].upper()
    user = users_of(steps).get(lab, "")
    if re.fullmatch(re.escape(lab) + ": NOTICE " + h1_expected(opt, value, user), r[0]):
        return list(g), list(g)
    return None


USER_ROW = re.compile(r"^(\S+): flags=(0x[0-9a-f]+) (language_id=.*) last_updated_by=(.*) (totp_key=\S+) last_updated=(\S+)$")


def rule_h1_rows(g, r, kind, step, steps):
    """H1 (rows): the user rows of the users who sent AUTOHIDE or CERTONLY: X2 changed the flag bits (0x9000) and the last update, X did not."""
    if kind != "db:users":
        return None
    uo = users_of(steps)
    who = {uo[st[0]] for st in steps if st[0] in uo and step_option(st[1])[0] is None and step_option(st[1])[1] in H1_OPTIONS}
    gm = {m.group(1): m for m in map(USER_ROW.match, g) if m}
    nr = []
    for l in r:
        m = USER_ROW.match(l)
        if m and m.group(1) in who and m.group(1) in gm:
            x = gm[m.group(1)]
            fl = int(m.group(2), 16) & ~0x9000 | int(x.group(2), 16) & 0x9000
            l = f"{m.group(1)}: flags={fl:#06x} {m.group(3)} last_updated_by={x.group(4)} {m.group(5)} last_updated={x.group(6)}"
        nr.append(l)
    return (g, nr) if nr != r else None


def _drop_extra(r, g, pat):
    """r without the lines matching `pat` that g has fewer of (multiset difference)."""
    left = [l for l in g if pat.search(l)]
    out = []
    for l in r:
        if pat.search(l):
            if l in left:
                left.remove(l)
            else:
                continue
        out.append(l)
    return out


def rule_v13g(g, r, kind, step, steps):
    """V13g: an admin's DISABLEAUTH ON that succeeded has its adminlog row on X2 (GNUWorld decides the row after the command, by the
    admin level it left, 0). Only the rows of the users who sent `SET DISABLEAUTH ON` in this scenario."""
    if kind != "db:adminlog":
        return None
    uo = users_of(steps)
    who = {uo[st[0]] for st in steps if st[0] in uo and step_option(st[1])[0] is None and step_option(st[1])[1] == "DISABLEAUTH"
           and (step_option(st[1])[2].split() or [""])[0].upper() == "ON"}
    if not who:
        return None
    nr = _drop_extra(r, g, re.compile(r"^(?:" + "|".join(map(re.escape, sorted(who))) + r"): SET 'DISABLEAUTH ON' by "))
    return (g, nr) if nr != r else None


def rule_v13e(g, r, kind, step, steps):
    """V13e: SET TOTP CONFIRM's token is in X's adminlog row, `***` in X2's."""
    if kind != "db:adminlog":
        return None
    pat = re.compile(r"(SET 'TOTP CONFIRM )\S+'")
    ng = [pat.sub(r"\1***'", l) for l in g]
    return (ng, r) if ng != g else None


PHASE9_BITS = 0x0000_0200 | 0x0000_0800 | 0x0100_0000 | 0x0200_0000 | 0x0400_0000   # FLOATLIM JOINLIM NOTAKE FLOODPRO FLOODPROGLINE
CHAN_ROW = re.compile(r"^(\S+): flags=(0x[0-9a-f]+) (.*)$")


def rule_v2_rows(g, r, kind, step, steps):
    """V2: a phase 9 option X accepted left its flag bit in X's `channels` row, and X's own return value (false for an option it rejects,
    TAKEREVENGE ON, JOINMAX 3) wrote no adminlog row where X2's `mode_invalid` (true) did. Only the channels and options the scenario's
    phase 9 steps named."""
    touched = {(step_option(st[1])[0].lower(), step_option(st[1])[1]) for st in steps
               if step_option(st[1])[0] and step_option(st[1])[1] in PHASE9}
    if not touched:
        return None
    if kind == "db:adminlog":
        pat = re.compile(r": SET '(?:" + "|".join(re.escape(f"{c} {o}") for c, o in sorted(touched)) + r")\b", re.I)
        nr = _drop_extra(r, g, pat)
        return (g, nr) if nr != r else None
    if kind != "db:channels":
        return None
    chans = {c for c, _ in touched}

    def mask(ls):
        out = []
        for l in ls:
            m = CHAN_ROW.match(l)
            out.append(f"{m.group(1)}: flags={int(m.group(2), 16) & ~PHASE9_BITS:#010x} {m.group(3)}" if m and m.group(1).lower() in chans else l)
        return out
    ng, nr = mask(g), mask(r)
    return (ng, nr) if (ng, nr) != (g, r) else None


DESC_STEP = re.compile(r"^SET\s+(#\S+)\s+DESC(?:RIPTION)?(?:\s+(.*))?$", re.I)


def rule_v9(g, r, kind, step, steps):
    """V9: a description of 301-380 characters (at most 380 bytes): X answers it (its commit fails, the column is VARCHAR(300)), X2
    refuses it with `desc_max_len` (300)."""
    lab, text = aclstage.step_of(step)
    if kind != "replies" or not lab:
        return None
    m = DESC_STEP.match(text)
    if not m:
        return None
    n = int(step.split(".", 1)[0]) if step[:1].isdigit() else 0
    full = steps[n - 1][1] if 0 < n <= len(steps) else text
    m = DESC_STEP.match(full)
    desc = (m.group(2) or "") if m else ""
    if not (300 < len(desc) and len(desc.encode()) <= 380):
        return None
    if len(g) == 1 and g[0].startswith(f"{lab}: NOTICE DESCRIPTION for ") and r == [f"{lab}: NOTICE The DESCRIPTION can be a maximum of 300 chars!"]:
        return list(r), r
    return None


def set_relay_verdict(gw, rw):
    """relay_verdict plus V9 and V10: X's `sqlChannel::commit> SQL Error: value too long for type character varying(300)` (a
    description of 301-380 characters) and `(26)` (a mode string over 26 characters) lines."""
    tags = []
    g = list(gw)
    for tag, n in (("V9", 300), ("V10", 26)):
        pat = f"sqlChannel::commit> SQL Error: ERROR:  value too long for type character varying({n})"
        ng = [l for l in g if pat not in l]
        if ng != g:
            tags.append(tag)
            g = ng
    verdict, t = relay_verdict(g, rw)
    if verdict == "same" and tags:
        verdict = "expected"
    elif verdict == "unexpected":
        return verdict, t
    return verdict, tags + t


def rule_v10(g, r, kind, step, steps):
    """V10: X2's `channels.channel_mode` is widened and stores a mode string over 26 characters; X's copy A is still VARCHAR(26): its
    commit fails and the row keeps the old string."""
    if kind != "db:channels":
        return None
    pat = re.compile(r"channel_mode='([^']*)'")
    gm = {l.split(":", 1)[0]: pat.search(l) for l in g}
    nr = []
    for l in r:
        m = pat.search(l)
        x = gm.get(l.split(":", 1)[0])
        if m and x and len(m.group(1)) > 26 and len(x.group(1)) <= 26 and m.group(1) != x.group(1):
            l = l[:m.start(1)] + x.group(1) + l[m.end(1):]
        nr.append(l)
    return (g, nr) if nr != r else None


def rule_v14(g, r, kind, step, steps):
    """V14 (bug CS-75; only `strictop-before`, see `set_normalise`): an operator who was in the channel before X joined it. X's JOIN
    (`xClient::Join` with the older registered TS) wipes its own table's ops (`removeAllModes`) while the network keeps them, so X deops
    nobody; X2 deops the network's. The extra deop line of X2's STRICTOP ON step."""
    lab, text = aclstage.step_of(step)
    if kind != "replies" or not lab or step_option(text)[1] not in ("STRICTOP", "NOOP", "AUTOJOIN", "SUSPEND"):
        return None
    extra = [l for l in r if l not in g]
    if extra and all(re.match(r"^obs\w* \(event\): X MODE #\S+ -o <obs\w*>$", l) for l in extra) and [l for l in r if l not in extra] == g:
        return list(g), list(g)
    return None


DECISION_RULES = [("H1", rule_h1), ("H1", rule_h1_rows), ("V2", rule_v2), ("D6", rule_d6), ("D17", rule_d17), ("D7", rule_d7), ("V13g", rule_v13g), ("V13e", rule_v13e), ("V2", rule_v2_rows), ("V9", rule_v9), ("V10", rule_v10), ("V14", rule_v14)]
_CASE_STEPS = {}


def case_steps(case):
    if not _CASE_STEPS:
        _CASE_STEPS.update({sc.name: sc.steps for sc in set_scenarios()})
    return _CASE_STEPS.get(case, [])


def set_normalise(g, r, kind="replies", step="", case=""):
    # a MODE reply keeps its trailing space (the mode string is compared as sent); everything else is stripped
    lab, text = aclstage.step_of(step)
    strip = (lambda l: l) if (kind == "replies" and step_option(text)[1] == "MODE") else (lambda l: l.rstrip())
    g = [strip(mask_dur(l)) for l in g]
    r = [strip(mask_dur(l)) for l in r]
    if g == r:
        return "same", [], g, r
    tags = []
    for tag, fn in (("R7", rule_r7), ("S6", rule_s6_adminlog), ("P11", diff.rule_p11)):
        res = fn(g, r)
        if res:
            g, r = res
            tags.append(tag)
    steps = case_steps(case) if case else []
    for tag, fn in DECISION_RULES:
        if g == r:
            break
        if tag == "V14" and case != "strictop-before":
            continue
        res = fn(g, r, kind, step, steps)
        if res:
            g, r = res
            tags.append(tag)
    return ("expected" if g == r else "unexpected"), tags, g, r


# ---------------------------------------------------------------------------------------------------------------
# The stage

EVENT = re.compile(r"^:(\S+) (MODE|KICK|JOIN|PART|TOPIC) (#\S+)(?: (.*))?$")


class SetStage(AclStage):
    def events(self, side, sc, marks):
        out = []
        for lab in getattr(sc, "watch", []):
            c = side.clients.get(lab)
            if not c:
                continue
            for _, line in c.since(marks.get(lab, 0)):
                m = EVENT.match(line)
                if not m or m.group(3).lower() not in {x.lower() for x in sc.chans}:
                    continue
                src = m.group(1).split("!", 1)[0]
                out.append(f"{lab} (event): " + side.norm(f"{src} {m.group(2)} {m.group(3)} {m.group(4) or ''}").rstrip())
        return sorted(out)

    def step(self, sc, side, n, label, text, opts):
        if text.startswith("!raw "):
            if opts.get("wait"):
                time.sleep(opts["wait"])
            marks = self.watch_marks(side, sc)
            c = side.client(label, sc.clients.get(label))
            line = text.split(" ", 1)[1]
            for lab in re.findall(r"<<(\w+)>>", line):
                line = line.replace(f"<<{lab}>>", side.clients[lab].nick if lab in side.clients else "nobodyhere")
            c.send(line)
            time.sleep(2.0)
            return f"{n}. {label}: {text}", self.events(side, sc, marks), None
        return super().step(sc, side, n, label, text, opts)

    # -- rows ------------------------------------------------------------------------------------------------------

    def db_read(self, container, side, sc, since):
        now = int(time.time())
        ts = lambda v: "-" if v in ("", None) else ("0" if v == "0" else ("<now>" if abs(int(v) - now) < 3600 else v))
        out = {}
        skip = getattr(sc, "skipdb", set())
        if sc.chans:
            names = ", ".join("'" + c + "'" for c in sc.chans)
            if "channels" not in skip:
                out["channels"] = [
                    f"{r[0]}: flags={int(r[1]):#010x} description={side.norm(r[2])!r} url={side.norm(r[3])!r} comment={side.norm(r[4])!r} "
                    f"channel_mode={r[5]!r} userflags={r[6]} last_updated={ts(r[7])}"
                    for r in psql_rows(container, "SELECT name, flags, COALESCE(description,''), COALESCE(url,''), COALESCE(comment,''), "
                                                  "COALESCE(channel_mode,''), userflags, last_updated FROM channels "
                                                  f"WHERE name IN ({names}) ORDER BY name;")]
            out["levels"] = [
                f"{r[0]}/{r[1]}: access={r[2]} flags={r[3]}"
                for r in psql_rows(container, "SELECT c.name, u.user_name, l.access, l.flags FROM levels l JOIN channels c ON c.id = l.channel_id "
                                              f"JOIN users u ON u.id = l.user_id WHERE c.name IN ({names}) ORDER BY c.name, u.user_name;")]
            out["channellog"] = [
                f"{r[0]}: event {r[1]} {side.norm(r[2])!r} ts={ts(r[3])}"
                for r in psql_rows(container, "SELECT c.name, l.event, l.message, l.ts FROM channellog l JOIN channels c ON c.id = l.channelid "
                                              f"WHERE c.name IN ({names}) AND l.ts >= {since} ORDER BY l.ts, l.event, l.message;")]
        if sc.users:
            names = ", ".join("'" + u.lower() + "'" for u in sc.users)
            out["users"] = [
                f"{r[0]}: flags={int(r[1]):#06x} language_id={r[2]} maxlogins={r[3]} last_updated_by={side.norm(r[4])!r} totp_key={'set' if r[5] else 'empty'} "
                f"last_updated={ts(r[6])}"
                for r in psql_rows(container, "SELECT user_name, flags, language_id, maxlogins, COALESCE(last_updated_by,''), COALESCE(totp_key,''), "
                                              f"last_updated FROM users WHERE lower(user_name) IN ({names}) ORDER BY user_name;")]
            out["adminlog"] = [
                f"{r[0]}: {r[1]} {side.norm(r[2])!r} by {side.norm(r[4])!r} ts={ts(r[3])}"
                for r in psql_rows(container, "SELECT u.user_name, a.cmd, a.args, a.timestamp, a.issue_by FROM adminlog a "
                                              f"JOIN users u ON u.id = a.user_id WHERE lower(u.user_name) IN ({names}) "
                                              f"AND a.timestamp >= {since} ORDER BY a.id;")]
        return out

    # -- comparison ------------------------------------------------------------------------------------------------

    def record(self, sc, step, kind, gw, rw, extra=None):
        if kind == "mesh":
            return super().record(sc, step, kind, gw, rw, extra)
        if kind == "replies-vs-source":
            res = {"case": sc.name, "step": step, "group": sc.group, "kind": kind, "verdict": "same" if gw == rw else "unexpected", "tags": [], "gw": gw, "rw": rw}
            self.results.append(res)
            print(f"{res['verdict'].upper():10s} {sc.name}: {step} (vs source)  (source {len(gw)}, X2 {len(rw)})", flush=True)
            if gw != rw:
                for l in gw:
                    print(f"      source: {l}")
                for l in rw:
                    print(f"      X2    : {l}")
            return
        if kind == "relay":
            verdict, tags = set_relay_verdict(gw, rw)
            res = {"case": sc.name, "step": step, "group": sc.group, "kind": kind, "verdict": verdict, "tags": tags, "gw": gw, "rw": rw}
            self.results.append(res)
            print(f"{verdict.upper():10s} {sc.name}: {step} ({kind}){' [' + ','.join(tags) + ']' if tags else ''}  (X {len(gw)}, X2 {len(rw)})", flush=True)
            if verdict != "same" or self.args.verbose:
                for l in gw:
                    print(f"      X : {l}")
                for l in rw:
                    print(f"      X2: {l}")
            return
        verdict, tags, g, r = set_normalise(gw, rw, kind, step, sc.name)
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
        if getattr(sc, "x2only", False):
            r = self.play(sc, sides[1], obs)
            for name, rr in r["steps"]:
                n = int(name.split(".", 1)[0])
                if n in sc.source:
                    self.record(sc, name, "replies-vs-source", sc.source[n], rr)
            return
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
        for table in ("channels", "levels", "users", "channellog", "adminlog"):
            a, b = g["db"].get(table, []), r["db"].get(table, [])
            if a or b:
                self.record(sc, f"rows of {table} after the scenario", f"db:{table}", a, b)

    def run(self):
        obs = self.runner.new_client(label="o")
        for ch in (diff.RELAY_GW, diff.RELAY_RW, diff.RELAY_PRIV_RW):
            obs.send(f"JOIN {ch}")
        time.sleep(2.0)
        for sc in set_scenarios():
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
        print(f"\n== set stage ==\ncompared: {sum(counts.values())}  same: {counts['same']}  expected difference: "
              f"{counts['expected']}  unexpected difference: {counts['unexpected']}  by tag: {by_tag}\nby kind: {by_kind}")
        return counts["unexpected"]


def reeval(path):
    """Recomputes the verdicts of a saved run's comparisons with the current rules (replies and rows)."""
    import json
    import difflib
    rows = [r for r in json.load(open(path)) if r.get("group") == "set" and (r["kind"] in ("replies", "relay", "mesh", "replies-vs-source") or str(r.get("kind", "")).startswith("db:"))]
    counts, tags = {"same": 0, "expected": 0, "unexpected": 0}, {}
    for r in rows:
        if r["kind"] == "relay":
            v, t = set_relay_verdict(r["gw"], r["rw"])
            g, w = r["gw"], r["rw"]
        elif r["kind"] == "replies-vs-source":
            v, t = ("same", []) if r["gw"] == r["rw"] else ("unexpected", [])
            g, w = r["gw"], r["rw"]
        elif r["kind"] == "mesh":
            v, t = ("same", []) if r["gw"] == r["rw"] else (("expected", ["J10"]) if j10("mesh", r["gw"], r["rw"]) else ("unexpected", []))
            g, w = r["gw"], r["rw"]
        else:
            v, t, g, w = set_normalise(r["gw"], r["rw"], r["kind"], r["step"], r["case"])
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
