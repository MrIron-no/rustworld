#!/usr/bin/env python3
"""Differential run of GNUWorld's mod.cservice (X) against RustWorld's mod.cservice (X2), stage 1 (phase 1).

Python 3 standard library only; run it as `python3 -I tools/cservice-diff/diff.py` (see README.md).

Plain IRC clients connect to the irc-up mesh and send the same command to X (GNUWorld, a P10 pseudo-user on
services.testnet) and to X2 (RustWorld, a mesh pseudo-user on cs.testnet). What each answers is normalised (X2 -> X,
cs.testnet -> services.testnet, the client's own nick -> <me>) and compared line by line. A case ends once neither
side has said anything for --quiet seconds, so the slower side is waited for.

Each compared reply is one of: same; expected (it differs only as `specs/cservice-deviations.md` says it will, the
tag naming the deviation); unexpected (everything else: a finding, not fixed here).
"""
import argparse
import base64
import json
import os
import subprocess
import urllib.request
import re
import socket
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # seedgen.py (python3 -I does not add it)

GW, RW = "X", "X2"  # the two services' nicks
GW_SERVER, RW_SERVER = "services.testnet", "cs.testnet"
RELAY_GW, RELAY_RW = "#coder-com", "#csdiff-relay"  # each side's relay_channel (see README.md)
PORTS = [34000, 34001, 34002, 34003, 34004]  # plain client ports: hub1-3, leaf1-2
OPER = ("admin", "admin-secret")  # irc-up's operator

# ---------------------------------------------------------------------------------------------------------------
# IRC client

LATIN1 = "\u2400L1"  # appended to a line that was not valid UTF-8


class Client:
    """A minimal IRC client: registers, records every line it receives with its arrival time."""

    def __init__(self, nick, ident, port=PORTS[0], oper=False, sasl=None):
        self.nick, self.ident = nick, ident
        self.lines = []  # (arrival time, line)
        self.lock = threading.Lock()
        self.buf = b""
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=10)
        self.sock.settimeout(None)
        self.closed = False
        threading.Thread(target=self._read, daemon=True).start()
        if sasl:  # (account, password): SASL PLAIN against the mesh's policy backend before registering
            self.send("CAP REQ :sasl")
            self.send("AUTHENTICATE PLAIN")
            if not self.wait(lambda l: l.startswith("AUTHENTICATE +"), 5):
                raise RuntimeError(f"{nick}: no AUTHENTICATE + from port {port}")
            self.send("AUTHENTICATE " + base64.b64encode(f"{sasl[0]}\0{sasl[0]}\0{sasl[1]}".encode()).decode())
            if not self.wait(lambda l: " 903 " in l, 5):
                raise RuntimeError(f"{nick}: SASL refused: {[l for _, l in self.since(0) if ' 90' in l]}")
            self.send("CAP END")
        self.send(f"NICK {nick}")
        self.send(f"USER {ident} 0 * :cservice-diff")
        if not self.wait(lambda l: " 001 " in l, 10):
            raise RuntimeError(f"{nick}: no welcome from port {port}")
        if oper:
            self.send(f"OPER {OPER[0]} {OPER[1]}")
            if not self.wait(lambda l: " 381 " in l, 5):
                raise RuntimeError(f"{nick}: OPER refused")

    def _read(self):
        try:
            while True:
                data = self.sock.recv(65536)
                if not data:
                    break
                self.buf += data
                while b"\n" in self.buf:
                    raw, self.buf = self.buf.split(b"\n", 1)
                    raw = raw.rstrip(b"\r")
                    try:
                        line = raw.decode("utf-8")
                    except UnicodeDecodeError:
                        # Not UTF-8 (GNUWorld sends the database's Latin-1 bytes as they are): read as Latin-1 and
                        # mark the line, so the comparison can tell it (deviation P11).
                        line = raw.decode("latin-1") + LATIN1
                    if line.startswith("PING"):
                        self.send("PONG" + line[4:])
                    with self.lock:
                        self.lines.append((time.time(), line))
        except OSError:
            pass
        self.closed = True

    def send(self, line):
        try:
            self.sock.sendall((line + "\r\n").encode())
        except OSError:
            pass

    def mark(self):
        with self.lock:
            return len(self.lines)

    def since(self, mark):
        with self.lock:
            return list(self.lines[mark:])

    def wait(self, pred, timeout=5.0, start=0):
        end = time.time() + timeout
        while time.time() < end:
            if any(pred(l) for _, l in self.since(start)):
                return True
            time.sleep(0.05)
        return False

    def quit(self):
        self.send("QUIT :done")
        time.sleep(0.2)
        try:
            self.sock.close()
        except OSError:
            pass


# ---------------------------------------------------------------------------------------------------------------
# Normalisation and comparison

SRC = re.compile(r"^:(\S+?)!(\S+?)@(\S+) (NOTICE|PRIVMSG) (\S+) :(.*)$")


def normalise(text, me):
    """X2 -> X, cs.testnet -> services.testnet, the client's own nick -> <me>."""
    text = re.sub(r"(?<![\w.])X2(?![\w])", GW, text)
    text = text.replace(RW_SERVER, GW_SERVER)
    text = text.replace(RELAY_RW, RELAY_GW)
    if me:
        text = re.sub(r"(?<![\w])" + re.escape(me) + r"(?![\w])", "<me>", text)
    return text


def replies_from(lines, nick, me):
    """Lines the service `nick` sent to us as (kind, text): notices and messages, source and target normalised.
    Anything not from the service (server notices, numerics) is ignored."""
    out = []
    for _, line in lines:
        m = SRC.match(line)
        if not m or m.group(1).lower() != nick.lower():
            continue
        out.append(normalise(f"{m.group(4)} {m.group(6)}", me))
    return out


def last_time(lines, nick):
    ts = [t for t, l in lines if l.startswith(f":{nick}!")]
    return max(ts) if ts else None


# Expected-difference rules. Each takes (gw lines, rw lines) and returns the pair rewritten so a difference listed in
# specs/cservice-deviations.md disappears, or None when the rule does not apply to this pair.


def rule_d19(gw, rw):
    """D19: MOTD is not ported, so `motd*` is left out of SHOWCOMMANDS' level lines."""
    new = [re.sub(r" motd\*?(?= |$)", "", l) if "Level" in l else l for l in gw]
    return (new, rw) if new != gw else None


def rule_p4(gw, rw):
    """P4: the VERSION text names RustWorld's version where GNUWorld names its build date and time."""
    pat = re.compile(r"\[[^\]]*\] Release 2\.0\.0B1")
    if any(pat.search(l) for l in gw) and any(pat.search(l) for l in rw):
        sub = lambda ls: [pat.sub("[<build>] Release 2.0.0B1", l) for l in ls]
        return sub(gw), sub(rw)
    return None


def rule_later(gw, rw):
    """P5 / D19: a command of a later phase (or MOTD) is answered as an unknown command: X2 says nothing."""
    return ([], []) if gw and not rw else None


def rule_p11(gw, rw):
    """P11: a Latin-1 text reaches clients as UTF-8 from X2. GNUWorld sends the database's Latin-1 bytes, which the
    mesh's server turns into U+FFFD (or the client reads as Latin-1): each such character matches one character."""
    def is_latin1(g, r):
        if g == r:
            return True
        if "\ufffd" not in g and not g.endswith(LATIN1):
            return False
        g = g[: -len(LATIN1)] if g.endswith(LATIN1) else g
        return re.fullmatch("".join("." if c == "\ufffd" else re.escape(c) for c in g), r) is not None
    if len(gw) == len(rw) and any("\ufffd" in g or g.endswith(LATIN1) for g in gw) and all(map(is_latin1, gw, rw)):
        return list(rw), list(rw)
    return None


def rule_b2(gw, rw):
    """B2: GNUWorld ends the flood warning in the relay channel with a NUL byte (a bug of its own, not copied)."""
    new = [l.rstrip("\x00 ") if "FLOOD" in l else l for l in gw]
    return (new, rw) if new != gw else None


RULES = {"D19": rule_d19, "P4": rule_p4, "P5": rule_later, "P11": rule_p11, "B2": rule_b2}


def classify(gw, rw, tags):
    """-> ("same" | "expected" | "unexpected", [tags applied])."""
    if gw == rw:
        return "same", []
    g, r, applied = gw, rw, []
    for tag in list(tags) + ["P11"]:
        res = RULES[tag](g, r)
        if res:
            g, r = res
            applied.append(tag)
    if applied and g == r:
        return "expected", applied
    return "unexpected", applied


# ---------------------------------------------------------------------------------------------------------------
# Cases


class Step:
    """One thing sent to both services. kind: msg (PRIVMSG), ctcp (a CTCP request), raw (sent as a line to the
    client's own connection, to both targets: {t} is the target)."""

    def __init__(self, text, kind="msg", tags=(), group="", wait=0.0):
        self.text, self.kind, self.tags, self.group, self.wait = text, kind, tuple(tags), group, wait

    def line(self, target):
        if self.kind == "ctcp":
            return f"PRIVMSG {target} :\x01{self.text}\x01"
        return f"PRIVMSG {target} :{self.text}"

    def label(self):
        shown = self.text.replace("\x01", "^A")
        return f"{'CTCP ' if self.kind == 'ctcp' else ''}{shown!r}"


def help_topics():
    """Every topic in GNUWorld's help table (English), plus the SET options without SET."""
    topics = (
        "ACCESS ADDCOMMENT ADDUSER BAN BANLIST CHANINFO CLEARMODE DEOP DEVOICE FORCE HELP INFO INVITE ISREG JOIN "
        "KICK LBANLIST LOGIN MODE MODINFO|MODINFO INVITE|MOTD NEWPASS OP OPERJOIN OPERPART PANIC PART PURGE QUOTE "
        "REGISTER REHASH REMIGNORE REMOVEALL REMUSER SAY SEARCH SERVNOTICE SET SHOWCOMMANDS SHOWIGNORE STATS STATUS "
        "SUPPORT SUSPEND SUSPENDME TOPIC UNBAN UNFORCE UNSUSPEND VERIFY VOICE"
    )
    out = []
    for t in topics.replace(" ", "|").split("|"):
        out.append(t)
    sets = (
        "AUTOJOIN AUTOTOPIC CTCPFLOOD DESCRIPTION FLOATLIM FLOODPERIOD FLOODPRO INVISIBLE JOINLIM JOINMAX JOINMODE "
        "JOINPERIOD KEYWORDS LANG MASSDEOPPRO MAXLOGINS MODE MSGFLOOD NOADDUSER NOOP NOPURGE NOTAKE NOTICEFLOOD OPLOG "
        "REPEATFLOOD STRICTOP TAKEREVENGE URL USERFLAGS"
    ).split()
    for s in sets:
        out.append("SET " + s)  # the table's own topic
        out.append(s)  # the option without SET (cservice.cc 2029-2040)
    return out


def build_cases():
    """-> list of (case name, oper?, [Step]). One client per case; each case stays under the flood limits (at most
    25 points of commands inside the 30 second window)."""
    cases = []

    def chunked(name, steps, size, oper=False):
        for i in range(0, len(steps), size):
            cases.append((f"{name}#{i // size + 1}", oper, steps[i : i + size]))

    # HELP: no topic, every topic, case and spacing variants, unknown topics.
    h = [Step("HELP", group="help")]
    h += [Step("HELP " + t, group="help-topic") for t in help_topics()]
    h += [
        Step("help login", group="help-variant"),
        Step("Help SeT AutoJoin", group="help-variant"),
        Step("HELP   login", group="help-variant"),  # extra spaces
        Step("HELP LOGIN EXTRA WORDS", group="help-variant"),
        Step("HELP SET LANG EXTRA", group="help-variant"),
        Step("HELP MODINFO invite", group="help-variant"),
        Step("HELP #cs-a", group="help-unknown"),
        Step("HELP nosuchtopic", group="help-unknown"),
        Step("HELP SET nosuchoption", group="help-unknown"),
        Step("HELP " + "A" * 300, group="help-unknown"),
        Step("HELP été", group="help-unknown"),  # non-ASCII topic
        Step("HELP %s %n", group="help-unknown"),
        Step("HELP *", group="help-unknown"),
        Step("HELP ' OR 1=1 --", group="help-unknown"),
    ]
    chunked("help", h, 5)

    # SHOWCOMMANDS: plain (D19: no motd), with channels, and as an IRC operator.
    sc = [
        Step("SHOWCOMMANDS", tags=["D19"], group="showcommands"),
        Step("showcommands #cs-a", tags=["D19"], group="showcommands"),
        Step("SHOWCOMMANDS #nosuchchan", tags=["D19"], group="showcommands"),
        Step("SHOWCOMMANDS notachannel", tags=["D19"], group="showcommands"),
        Step("SHOWCOMMANDS #cs-a #cs-b", tags=["D19"], group="showcommands"),
    ]
    chunked("showcommands", sc, 5)
    chunked(
        "showcommands-oper",
        [
            Step("SHOWCOMMANDS", tags=["D19"], group="showcommands-oper"),
            Step("SHOWCOMMANDS #cs-a", tags=["D19"], group="showcommands-oper"),
        ],
        5,
        oper=True,
    )

    # SHOWIGNORE (empty list), an unknown command, an empty line, the plain LOGIN path.
    misc = [
        Step("SHOWIGNORE", group="showignore"),
        Step("showignore extra args", group="showignore"),
        Step("FROBNICATE", group="unknown"),
        Step("FROBNICATE with args", group="unknown"),
        Step("", group="empty-line"),
        Step(" ", group="empty-line"),
        Step("\t", group="empty-line"),
    ]
    chunked("misc", misc, 5)
    login = [
        Step("LOGIN", group="login-plain"),
        Step("login alice wrongpass", group="login-plain"),
        Step("NEWPASS foo", group="login-plain"),
        Step("SUSPENDME x", group="login-plain"),
        Step("Login", group="login-plain"),
    ]
    chunked("login-plain", login, 5)

    # MOTD (D19, never ported): X answers, X2 does not.
    chunked("later-phase", [Step("MOTD", tags=["D19", "P5"], group="later-phase")], 5)

    # The phase 4 commands without a login (phase 1 to 3 answered them as unknown commands, P5): the not-logged-in
    # answers, the usage texts and the unregistered-channel answers. The logged-in cases are the read stage's.
    p4 = [
        Step("ACCESS #cs-a", group="phase4-plain"),
        Step("ACCESS #cs-a *", group="phase4-plain"),
        Step("VERIFY alice", group="phase4-plain"),
        Step("VERIFY", group="phase4-plain"),
        Step("INFO #cs-a", group="phase4-plain"),
        Step("INFO alice", group="phase4-plain"),
        Step("CHANINFO #cs-a", group="phase4-plain"),
        Step("CHANINFO", group="phase4-plain"),
        Step("STATUS #cs-a", group="phase4-plain"),
        Step("STATUS", group="phase4-plain"),
        Step("ISREG #cs-a", group="phase4-plain"),
        Step("ISREG #nosuchchannel", group="phase4-plain"),
        Step("ISREG", group="phase4-plain"),
        Step("FORCE #cs-a", group="phase4-plain"),
        Step("UNFORCE #cs-a", group="phase4-plain"),
    ]
    chunked("phase4-plain", p4, 5)

    # CTCP: PING, ECHO, VERSION, TIME and the others, an unknown one, an empty one (5 points each).
    ctcp = [
        Step("PING 12345", "ctcp", group="ctcp"),
        Step("VERSION", "ctcp", tags=["P4"], group="ctcp"),
        Step("TIME", "ctcp", group="ctcp"),
        Step("FROBNICATE", "ctcp", group="ctcp-unknown"),
        Step("ECHO hello world", "ctcp", group="ctcp"),
        Step("GENDER", "ctcp", group="ctcp"),
        Step("PROBLEM?", "ctcp", group="ctcp"),
        Step("PUSHER", "ctcp", group="ctcp"),
        Step("SOUND", "ctcp", group="ctcp"),
        Step("DCC", "ctcp", group="ctcp"),
        Step("FLOOD", "ctcp", group="ctcp"),
        Step("PAGE", "ctcp", group="ctcp"),
        Step("USERINFO", "ctcp", group="ctcp"),
        Step("version", "ctcp", tags=["P4"], group="ctcp-variant"),
        Step("", "ctcp", group="ctcp-unknown"),
        Step("PING", "ctcp", group="ctcp"),
    ]
    chunked("ctcp", ctcp, 4)
    return cases


# ---------------------------------------------------------------------------------------------------------------
# Running


class Runner:
    def __init__(self, args):
        self.args = args
        self.run_id = "%04x" % (int(time.time()) & 0xFFFF)
        self.seq = 0
        self.results = []  # dicts, see record()

    def new_client(self, oper=False, label="c"):
        self.seq += 1
        port = PORTS[self.seq % len(PORTS)]
        nick = f"cd{self.run_id}{self.seq:03d}"[:12]
        ident = f"i{self.run_id}{label}{self.seq:03d}"[:10]
        return Client(nick, ident, port, oper)

    def exchange(self, client, text_for, step_wait=None):
        """Send the step to both services (alternating, so both are loaded alike), wait until both have been quiet,
        return (gw lines, rw lines, gw last-reply delay, rw last-reply delay)."""
        mark = client.mark()
        t0 = time.time()
        for tgt in (GW, RW):
            client.send(text_for(tgt))
        time.sleep(self.args.min_wait)
        deadline = t0 + self.args.max_wait
        while time.time() < deadline:
            lines = client.since(mark)
            newest = max((t for t, _ in lines), default=t0)
            if time.time() - max(newest, t0 + self.args.min_wait) >= self.args.quiet:
                break
            time.sleep(0.05)
        lines = client.since(mark)
        gw = [(t, l) for t, l in lines if l.lower().startswith(f":{GW.lower()}!")]
        rw = [(t, l) for t, l in lines if l.lower().startswith(f":{RW.lower()}!")]
        lat = lambda ls: round(max(t for t, _ in ls) - t0, 2) if ls else None
        return gw, rw, lat(gw), lat(rw)

    def record(self, case, label, group, gw, rw, tags, lat, extra=None):
        verdict, applied = classify(gw, rw, tags)
        res = {"case": case, "step": label, "group": group, "verdict": verdict, "tags": applied,
               "gw": gw, "rw": rw, "latency": lat}
        if extra:
            res.update(extra)
        self.results.append(res)
        mark = {"same": "SAME      ", "expected": "EXPECTED  ", "unexpected": "UNEXPECTED"}[verdict]
        tag = f" [{','.join(applied)}]" if applied else ""
        print(f"{mark} {case}: {label}{tag}  (X {len(gw)} lines, X2 {len(rw)} lines, latency {lat})", flush=True)
        if verdict == "unexpected" or self.args.verbose:
            for l in gw:
                print(f"      X : {l}")
            for l in rw:
                print(f"      X2: {l}")

    def run_cases(self, only):
        for name, oper, steps in build_cases():
            if only and not any(o in name or any(o == s.group for s in steps) for o in only):
                continue
            c = self.new_client(oper, "o" if oper else "c")
            try:
                for s in steps:
                    gwl, rwl, lg, lr = self.exchange(c, s.line)
                    gw = replies_from(gwl, GW, c.nick)
                    rw = replies_from(rwl, RW, c.nick)
                    self.record(name, s.label(), s.group, gw, rw, s.tags, [lg, lr])
            finally:
                c.quit()

    # -- input flood to the ignore, SHOWIGNORE from another client, the expiry note --------------------------------

    def flood_case(self, cmd="HELP", n=None):
        a = self.args
        print(f"\n== input flood: {cmd!r} ==", flush=True)
        f = self.new_client(label="f")  # a client that floods; its ident makes its ignore mask unique
        g = self.new_client(label="g")  # another client, reads SHOWIGNORE
        obs = self.new_client(label="r")  # observer of both relay channels
        for ch in (RELAY_GW, RELAY_RW):
            obs.send(f"JOIN {ch}")
        time.sleep(1.5)
        mark_obs = obs.mark()
        # HELP costs 4 points; the limit is 30 and is tested before a command is counted (cservice.cc 576), so the
        # ninth HELP of one window is the first refused. Send both services the same lines at once.
        n = n or a.flood_lines
        t0 = time.time()
        marks = f.mark()
        for _ in range(n):
            for tgt in (GW, RW):
                f.send(f"PRIVMSG {tgt} :{cmd}")
            time.sleep(0.02)
        time.sleep(a.min_wait)
        end = time.time() + a.max_wait
        while time.time() < end and time.time() - max((t for t, _ in f.since(marks)), default=t0) < a.quiet:
            time.sleep(0.05)
        lines = f.since(marks)
        gw = replies_from([x for x in lines if x[1].lower().startswith(f":{GW.lower()}!")], GW, f.nick)
        rw = replies_from([x for x in lines if x[1].lower().startswith(f":{RW.lower()}!")], RW, f.nick)

        # Compare the shape: the HELP bodies up to the refusal, the refusal, then silence.
        self.record("flood", f"{n} x {cmd} from one client", "flood", gw, rw, [], [None, None])
        refusals = lambda ls: [l for l in ls if "Flood me" in l]
        print(f"      flood refusals: X {len(refusals(gw))}, X2 {len(refusals(rw))}; "
              f"HELP answers before the refusal: X {gw.index(refusals(gw)[0]) if refusals(gw) else '-'}, "
              f"X2 {rw.index(refusals(rw)[0]) if refusals(rw) else '-'} lines")

        # The flooder is now ignored: it gets no answer, as GNUWorld's isIgnored() (cservice.cc 763).
        gwl, rwl, lg, lr = self.exchange(f, lambda t: f"PRIVMSG {t} :SHOWIGNORE")
        self.record("flood", "SHOWIGNORE from the ignored client (silence)", "flood",
                    replies_from(gwl, GW, f.nick), replies_from(rwl, RW, f.nick), [], [lg, lr])
        gwl, rwl, lg, lr = self.exchange(f, lambda t: f"PRIVMSG {t} :\x01VERSION\x01")
        self.record("flood", "CTCP VERSION from the ignored client (silence)", "flood",
                    replies_from(gwl, GW, f.nick), replies_from(rwl, RW, f.nick), [], [lg, lr])

        # Another client (another ident, so not matched by the mask) reads the ignore list. The mask holds the
        # flooder's nick-less ident and host, identical for both services.
        gwl, rwl, lg, lr = self.exchange(g, lambda t: f"PRIVMSG {t} :SHOWIGNORE")
        gw_i, rw_i = replies_from(gwl, GW, g.nick), replies_from(rwl, RW, g.nick)
        mask = lambda ls: [re.sub(r"\d+ minutes?", "<N> minutes", l) for l in ls]
        self.record("flood", "SHOWIGNORE from another client", "flood", gw_i, rw_i, [], [lg, lr])
        if gw_i != rw_i and mask(gw_i) == mask(rw_i):
            print("      (only the minutes left differ)")
        # The expiry: an hour (cservice.cc 619 `currentTime() + 3600`); not waited for. The lists show the minutes left.
        print(f"      expiry: not waited for (1 hour); SHOWIGNORE says X: {gw_i}  X2: {rw_i}")

        # The relay channels (only meaningful when X / X2 are in them).
        # Only lines about this flooder; X's go to #coder-com, X2's to #csdiff-relay (normalised to one name).
        rl = [l for _, l in obs.since(mark_obs) if f.ident in l and "FLOOD" in l]
        gw_r = [normalise(l, f.nick) for l in rl if RELAY_GW in l]
        rw_r = [normalise(l, f.nick) for l in rl if RELAY_RW in l]
        self.record("flood", "relay channel line", "flood-relay", gw_r, rw_r, ["B2"], [None, None])

        # The ignored client's own SHOWIGNORE after reconnecting from the same ident is still silent (mask match).
        f.quit()
        f2 = Client(f"cdr{self.run_id}{self.seq}", f.ident, PORTS[1])
        gwl, rwl, lg, lr = self.exchange(f2, lambda t: f"PRIVMSG {t} :{cmd}")
        self.record("flood", f"{cmd} after reconnecting under the same ident (mask still ignored)", "flood",
                    replies_from(gwl, GW, f2.nick), replies_from(rwl, RW, f2.nick), [], [lg, lr])
        for c in (f2, g, obs):
            c.quit()

    def summary(self):
        counts = {"same": 0, "expected": 0, "unexpected": 0}
        for r in self.results:
            if r["verdict"] in counts:
                counts[r["verdict"]] += 1
        print("\n== summary ==")
        print(f"compared: {sum(counts.values())}  same: {counts['same']}  expected difference: "
              f"{counts['expected']}  unexpected difference: {counts['unexpected']}")
        by_tag = {}
        for r in self.results:
            if r["verdict"] == "expected":
                for t in r["tags"]:
                    by_tag[t] = by_tag.get(t, 0) + 1
        print("expected differences by deviation:", by_tag)
        slow = [r for r in self.results if r.get("latency") and r["latency"][0] is not None and r["latency"][1] is not None]
        if slow:
            gws = [r["latency"][0] for r in slow]
            rws = [r["latency"][1] for r in slow]
            print(f"last-reply latency (s): X max {max(gws)}, X2 max {max(rws)}")
        for r in self.results:
            if r["verdict"] == "unexpected":
                print(f"UNEXPECTED {r['case']}: {r['step']}")
                for l in r["gw"]:
                    print(f"   X : {l}")
                for l in r["rw"]:
                    print(f"   X2: {l}")
        return counts["unexpected"]


# ---------------------------------------------------------------------------------------------------------------
# Stage 2 (phase 2): the sync stage and the account flags

DOCKER_CONTEXT = "colima-rekey"
DB_A, DB_B = "ircu3-csdiff-db-a", "ircu3-csdiff-db-b"  # GNUWorld's copy, RustWorld's copy
GW_CONTAINER = "ircu3-csdiff-gnuworld"
SOCKET_LOG = os.path.expanduser("~/.config/ircu3/irc-up-cs/logs/socket.log")  # the gateway's raw P10 traffic
PROBE = "CSDIFF-PROBE"  # the line cache-probe.patch makes X2 log for every cache change (README.md)
BULK_WARN = r"subscriber inbox full; notification dropped"  # the core's listener inbox (256) overflows in a bulk change
LISTENER_DOWN = r"notification listener disconnected"
ACCOUNTS = {"alice": "alice-secret", "bob": "bob-secret", "carol": "carol-secret"}  # the mesh's SASL accounts


def psql(container, sql, check=True):
    """Runs `sql` in a database container; returns its output. A failed statement raises."""
    r = subprocess.run(["docker", "--context", DOCKER_CONTEXT, "exec", "-i", container, "psql", "-U", "cservice", "-X",
                        "-q", "-A", "-t", "-v", "ON_ERROR_STOP=1", "cservice"],
                       input=sql, capture_output=True, text=True, timeout=120)
    if check and r.returncode != 0:
        raise RuntimeError(f"psql on {container}: {r.stderr.strip()}\n{sql}")
    return r.stdout.strip() if r.returncode == 0 else r.stderr.strip()


class Tail:
    """The new lines of a growing log file (X2's log, the gateway's socket log)."""

    def __init__(self, path):
        self.path = path

    def mark(self):
        return os.path.getsize(self.path)

    def since(self, mark):
        with open(self.path, "rb") as f:
            f.seek(mark)
            return f.read().decode("utf-8", "replace").splitlines()


NOW = "EXTRACT(EPOCH FROM NOW())::int"


class SyncStage:
    """Changes rows in copy B the way the web does (psql) and checks that X2's cache saw each one, through the
    `CSDIFF-PROBE <origin> <change>` lines of an X2 built with cache-probe.patch; then compares the account flags
    X and X2 push for a logged-in client as the gateway sees them."""

    def __init__(self, args, runner):
        self.args, self.runner, self.results = args, runner, []
        self.log = Tail(args.rw_log)
        self.sock = Tail(SOCKET_LOG)

    # -- one change in copy B, and what X2 does about it ---------------------------------------------------------

    def step(self, name, sql, expect, forbid=(), wait=4.0, settle=1.0, db=DB_B, note="", allow=()):
        """Runs `sql` on copy B, then waits up to `wait` s for every regex of `expect` to match a new probe line of
        X2's log (a tuple (regex, count) wants that many matches). Lines matching `forbid`, or WARN/ERROR lines, fail
        the step. The latency is that of the last expected line after psql returned."""
        mark = self.log.mark()
        out = psql(db, sql)
        t0 = time.time()
        want = [(e, 1) if isinstance(e, str) else e for e in expect]
        got, lines, lat = {}, [], None
        while True:
            lines = self.log.since(mark)
            probe = [l for l in lines if PROBE in l]
            got = {e: sum(1 for l in probe if re.search(e, l)) for e, _ in want}
            if all(got[e] >= n for e, n in want):
                lat = round(time.time() - t0, 2)
                break
            if time.time() - t0 > wait:
                break
            time.sleep(0.02)
        time.sleep(settle)  # whatever else X2 does about it
        lines = self.log.since(mark)
        probe = [l.split(PROBE + " ", 1)[1] for l in lines if PROBE in l]
        warned = [l for l in lines if re.search(r" (WARN|ERROR) ", l)]
        bad = [l for l in warned if not any(re.search(a, l) for a in allow)]
        if warned and not bad:
            note = (note + "; " if note else "") + f"{len(warned)} expected WARN/ERROR line(s) of the core: {warned[0].split(' ', 1)[1][:110]}"
        bad += [l for l in probe if any(re.search(f, l) for f in forbid)]
        missing = [e for e, n in want if got.get(e, 0) < n]
        ok = not missing and not bad
        self.record(name, ok, lat, probe, missing, bad, out, note)
        return ok

    def record(self, name, ok, lat, probe, missing, bad, out="", note=""):
        shown = probe if len(probe) <= 6 else probe[:3] + [f"... {len(probe) - 5} more ..."] + probe[-2:]
        res = {"case": "sync", "step": name, "group": "sync", "verdict": "pass" if ok else "fail", "latency": lat,
               "probe_lines": len(probe), "missing": missing, "bad": bad, "note": note}
        self.results.append(res)
        print(f"{'PASS' if ok else 'FAIL'}       sync: {name}  (latency {lat} s, {len(probe)} probe lines)", flush=True)
        if not ok or self.args.verbose:
            for l in shown:
                print(f"      X2: {l}")
            for m in missing:
                print(f"      missing: {m}")
            for b in bad:
                print(f"      unexpected: {b}")
            if note:
                print(f"      {note}")

    def ids(self):
        q = lambda sql: psql(DB_B, sql)
        self.alice = int(q("SELECT id FROM users WHERE lower(user_name)='alice'"))
        self.bob = int(q("SELECT id FROM users WHERE lower(user_name)='bob'"))
        self.chan_a = int(q("SELECT id FROM channels WHERE lower(name)='#cs-a'"))
        self.chan_b = int(q("SELECT id FROM channels WHERE lower(name)='#cs-b'"))

    # -- the cases ---------------------------------------------------------------------------------------------

    def run(self):
        probe_seen = [l for l in self.log.since(0) if PROBE in l and "InitialLoad" in l]
        if not probe_seen:
            sys.exit(f"{self.args.rw_log} has no {PROBE} lines: run an X2 built with tools/cservice-diff/cache-probe.patch")
        self.ids()
        n = self.runner.run_id
        a, b, al = self.chan_a, self.chan_b, self.alice
        t = NOW
        print("\n== sync stage: rows changed in copy B ==", flush=True)

        # users
        self.step("user insert", f"INSERT INTO users (user_name, password, email, language_id, last_updated, last_updated_by) "
                  f"VALUES ('dave{n}', 'x', 'dave@example.test', 1, {t}, 'sync stage');",
                  [r"Notify UserAdded \{ id: \d+ \}"])
        dave = int(psql(DB_B, f"SELECT id FROM users WHERE user_name='dave{n}'"))
        self.step("user update (email)", f"UPDATE users SET email='dave2@example.test', last_updated={t} WHERE id={dave};",
                  [rf"Notify UserChanged \{{ id: {dave}, old_name: \"dave{n}\", flags_before: 0, flags_after: 0 \}}"])
        self.step("user rename", f"UPDATE users SET user_name='Dave{n}', last_updated={t} WHERE id={dave};",
                  [rf"Notify UserChanged \{{ id: {dave}, old_name: \"dave{n}\""])

        # levels
        lv = f"channel_id={a} AND user_id={dave}"
        self.step("level insert", f"INSERT INTO levels (channel_id, user_id, access, flags, added, added_by, last_modif, "
                  f"last_modif_by, last_updated) VALUES ({a}, {dave}, 100, 0, {t}, 'sync', {t}, 'sync', {t});",
                  [rf"Notify LevelAdded \{{ channel_id: {a}, user_id: {dave} \}}"])
        self.step("level update", f"UPDATE levels SET access=250, flags=1, last_updated={t} WHERE {lv};",
                  [rf"Notify LevelChanged \{{ channel_id: {a}, user_id: {dave} \}}"])
        self.step("level delete", f"DELETE FROM levels WHERE {lv};",
                  [rf"Notify LevelRemoved \{{ channel_id: {a}, user_id: {dave} \}}"])

        # bans
        self.step("ban insert", f"INSERT INTO bans (channel_id, banmask, set_by, set_ts, level, expires, reason, last_updated) "
                  f"VALUES ({a}, '*!*@sync{n}.example.test', 'sync', {t}, 75, {t} + 3600, 'sync stage', {t});",
                  [rf"Notify BanAdded \{{ channel_id: {a}, id: \d+ \}}"])
        bid = int(psql(DB_B, f"SELECT id FROM bans WHERE banmask='*!*@sync{n}.example.test'"))
        self.step("ban update", f"UPDATE bans SET reason='sync stage 2', last_updated={t} WHERE id={bid};",
                  [rf"Notify BanChanged \{{ channel_id: {a}, id: {bid} \}}"])
        self.step("ban delete", f"DELETE FROM bans WHERE id={bid};",
                  [rf"Notify BanRemoved \{{ channel_id: {a}, id: {bid}, banmask: \"\*!\*@sync{n}.example.test\" \}}"])

        # channels: register (insert with registered_ts), levels and bans of it, purge (registered_ts = 0), register
        # again, delete
        cn = f"#cs-sync{n}"
        self.step("channel register (insert with registered_ts)",
                  f"INSERT INTO channels (name, flags, channel_ts, registered_ts, last_updated, description) "
                  f"VALUES ('{cn}', 0, {t}, {t}, {t}, 'sync stage');", [r"Notify ChannelRegistered \{ id: \d+ \}"])
        cid = int(psql(DB_B, f"SELECT id FROM channels WHERE name='{cn}'"))
        self.step("level on the new channel",
                  f"INSERT INTO levels (channel_id, user_id, access, flags, added, added_by, last_modif, last_modif_by, "
                  f"last_updated) VALUES ({cid}, {dave}, 500, 0, {t}, 'sync', {t}, 'sync', {t});",
                  [rf"Notify LevelAdded \{{ channel_id: {cid}, user_id: {dave} \}}"])
        self.step("ban on the new channel",
                  f"INSERT INTO bans (channel_id, banmask, set_by, set_ts, level, expires, reason, last_updated) "
                  f"VALUES ({cid}, '*!*@nc{n}.example.test', 'sync', {t}, 75, 0, 'sync stage', {t});",
                  [rf"Notify BanAdded \{{ channel_id: {cid}, id: \d+ \}}"])
        self.step("channel update (description)", f"UPDATE channels SET description='sync stage 2', last_updated={t} WHERE id={cid};",
                  [rf"Notify ChannelChanged \{{ id: {cid}(,| \}})"])  # phase 5 adds the `*_before` fields
        self.step("channel purge (registered_ts = 0)", f"UPDATE channels SET registered_ts=0, last_updated={t} WHERE id={cid};",
                  [rf"Notify ChannelPurged \{{ id: {cid}, name: \"{cn}\", in_chan: (?:true|false) \}}"],
                  note="its level and ban go out of the cache with it: no separate lines are expected")
        self.step("channel register again (registered_ts set); its level and ban come back",
                  f"UPDATE channels SET registered_ts={t}, last_updated={t} WHERE id={cid};",
                  [rf"Notify ChannelRegistered \{{ id: {cid} \}}", rf"Notify LevelAdded \{{ channel_id: {cid}, user_id: {dave} \}}",
                   rf"Notify BanAdded \{{ channel_id: {cid}, id: \d+ \}}"])
        self.step("channel row deleted (its level and ban first, as the foreign keys need)",
                  f"DELETE FROM bans WHERE channel_id={cid}; DELETE FROM levels WHERE channel_id={cid}; "
                  f"DELETE FROM channels WHERE id={cid};",
                  [rf"Notify ChannelPurged \{{ id: {cid}, name: \"{cn}\", in_chan: (?:true|false) \}}"])

        # the other tables
        self.step("fingerprint insert and delete",
                  f"INSERT INTO users_fingerprints (user_id, fingerprint, added_ts, added_by) VALUES ({dave}, 'fp{n}', {t}, 'sync'); "
                  f"SELECT pg_sleep(0.5); DELETE FROM users_fingerprints WHERE fingerprint='fp{n}';",
                  [rf"Notify Fingerprint \{{ fingerprint: \"fp{n}\", user_id: {dave}, change: Added \}}",
                   rf"Notify Fingerprint \{{ fingerprint: \"fp{n}\", user_id: {dave}, change: Removed \}}"], settle=2.0)
        self.step("ip_restrict insert and delete",
                  f"INSERT INTO ip_restrict (user_id, added, added_by, type, value, expiry) VALUES ({dave}, {t}, 1, 1, '192.0.2.0/24', 0); "
                  f"SELECT pg_sleep(0.5); DELETE FROM ip_restrict WHERE user_id={dave};",
                  [rf"Notify IpRestrict \{{ user_id: {dave}, id: \d+, change: Added \}}",
                   rf"Notify IpRestrict \{{ user_id: {dave}, id: \d+, change: Removed \}}"], settle=2.0)
        self.step("noreg insert and delete",
                  f"INSERT INTO noreg (user_name, type, never_reg, for_review, expire_time, created_ts, set_by, reason) "
                  f"VALUES ('nr{n}', 2, 1, 0, 0, {t}, 'sync', 'sync stage'); SELECT pg_sleep(0.5); DELETE FROM noreg WHERE user_name='nr{n}';",
                  [r"Notify NoReg \{ id: \d+, change: Added \}", r"Notify NoReg \{ id: \d+, change: Removed \}"], settle=2.0)
        self.step("whitelist insert and delete",
                  f"INSERT INTO whitelist (ip, addedby, addedon, expiresat) VALUES ('192.0.2.{int(n, 16) % 200 + 1}', 'sync', {t}, 0); "
                  f"SELECT pg_sleep(0.5); DELETE FROM whitelist WHERE addedby='sync';",
                  [r"Notify Whitelist \{ id: \d+, change: Added \}", r"Notify Whitelist \{ id: \d+, change: Removed \}"], settle=2.0)
        self.step("gline insert and delete",
                  f"INSERT INTO glines (host, addedby, addedon, expiresat, lastupdated, reason) VALUES ('*@sync{n}.example.test', 'sync', {t}, {t} + 3600, {t}, 'sync stage'); "
                  f"SELECT pg_sleep(0.5); DELETE FROM glines WHERE addedby='sync';",
                  [r"Notify Gline \{ id: \d+, change: Added \}", r"Notify Gline \{ id: \d+, change: Removed \}"], settle=2.0)
        # dave goes (its fingerprint rows cascade; users_lastseen has none)
        self.step("user delete (not logged in; its users_lastseen row, made by GNUWorld's t_new_user, first)",
                  f"DELETE FROM users_lastseen WHERE user_id={dave}; DELETE FROM users WHERE id={dave};",
                  [rf"Notify UserRemoved \{{ id: {dave}, user_name: \"Dave{n}\", sessions: \[\] \}}"])

    def bulk(self):
        """300 rows in one transaction: insert, update, delete (more than 200 keys at once run the reconcile)."""
        n, t = self.runner.run_id, NOW
        self.step("bulk insert: 300 users in one transaction",
                  f"BEGIN; INSERT INTO users (user_name, password, email, language_id, last_updated, last_updated_by) "
                  f"SELECT 'bulk{n}_' || g, 'x', 'b@example.test', 1, {t}, 'sync stage' FROM generate_series(1, 300) g; COMMIT;",
                  [(r"(Notify|Reconcile) UserAdded \{ id: \d+ \}", 300)], wait=15, settle=2.0, allow=[BULK_WARN])
        self.step("bulk update: 300 users in one transaction",
                  f"BEGIN; UPDATE users SET email='b2@example.test', last_updated={t} WHERE user_name LIKE 'bulk{n}\\_%'; COMMIT;",
                  [(r"(Notify|Reconcile) UserChanged \{ id: \d+, old_name: \"bulk", 300)], wait=15, settle=2.0, allow=[BULK_WARN])
        self.step("bulk delete: 300 users in one transaction",
                  f"BEGIN; DELETE FROM users_lastseen WHERE user_id IN (SELECT id FROM users WHERE user_name LIKE 'bulk{n}\\_%'); "
                  f"DELETE FROM users WHERE user_name LIKE 'bulk{n}\\_%'; COMMIT;",
                  [(r"(Notify|Reconcile) UserRemoved \{ id: \d+, user_name: \"bulk", 300)], wait=15, settle=2.0, allow=[BULK_WARN])

    def reconnect(self):
        """The listener's connection is lost, a change is made at the same moment (no notification reaches X2), and
        the reconcile that follows the reconnect finds it; then copy B's container is restarted."""
        a, t, n = self.chan_a, NOW, self.runner.run_id
        kill = ("SELECT count(*) FROM (SELECT pg_terminate_backend(pid) FROM pg_stat_activity "
                "WHERE pid <> pg_backend_pid() AND query ILIKE 'LISTEN%') k;")
        self.step("change made while the listener is down, found by the reconcile after it reconnects",
                  f"{kill} INSERT INTO bans (channel_id, banmask, set_by, set_ts, level, expires, reason, last_updated) "
                  f"VALUES ({a}, '*!*@down{n}.example.test', 'sync', {t}, 75, 0, 'while down', {t});",
                  [rf"Reconcile BanAdded \{{ channel_id: {a}, id: \d+ \}}"], wait=8, allow=[LISTENER_DOWN],
                  note="the line says Reconcile, not Notify: the notification was lost")
        self.step("cleanup of that ban", f"DELETE FROM bans WHERE banmask='*!*@down{n}.example.test';",
                  [rf"Notify BanRemoved \{{ channel_id: {a}"])
        # a notification trigger switched off: a change nobody notifies, found by the next reconcile
        self.step("a change with the trigger disabled is not seen at once",
                  f"ALTER TABLE bans DISABLE TRIGGER rw_cs_notify; INSERT INTO bans (channel_id, banmask, set_by, set_ts, level, expires, reason, last_updated) "
                  f"VALUES ({a}, '*!*@silent{n}.example.test', 'sync', {t}, 75, 0, 'silent', {t}); ALTER TABLE bans ENABLE TRIGGER rw_cs_notify;",
                  [], wait=0, settle=3.0, note="no probe line expected until a reconcile (the 10-minute timer, or a reconnect)")
        # restart copy B's container: the core's listener reconnects and X2 reconciles
        mark = self.log.mark()
        print("      restarting copy B's container ...", flush=True)
        r = subprocess.run(["docker", "--context", DOCKER_CONTEXT, "restart", DB_B], capture_output=True, text=True, timeout=120)
        t0 = time.time()
        end = time.time() + 90
        found = None
        while time.time() < end:
            lines = self.log.since(mark)
            if any(PROBE in l and "Reconcile BanAdded" in l and f"id: " in l for l in lines):
                found = round(time.time() - t0, 1)
                break
            time.sleep(0.25)
        lines = self.log.since(mark)
        rel = [l.split("rustworld", 1)[-1][:160] for l in lines if "listener" in l or "database" in l or PROBE in l]
        self.record("copy B restarted: the listener reconnects and a reconcile finds the silent ban", found is not None,
                    found, [l.split(PROBE + " ", 1)[1] for l in lines if PROBE in l], [] if found else ["Reconcile BanAdded"], [],
                    note="log: " + " | ".join(rel[:6]))
        psql(DB_B, f"DELETE FROM bans WHERE banmask='*!*@silent{n}.example.test';")
        time.sleep(2)

    # -- web notices ---------------------------------------------------------------------------------------------

    def webnotices(self):
        """The same notice inserted into both copies: X's relay (webrelay_interval 10 s) and X2's (on the insert)
        must show the same text in the relay channel, and each must delete the row. A notice dated 8 s ahead must
        wait for its time on both sides."""
        n = self.runner.run_id
        obs = self.runner.new_client(label="w")
        for ch in (RELAY_GW, RELAY_RW):
            obs.send(f"JOIN {ch}")
        time.sleep(1.5)
        print("\n== web notices (copy A and B, the same row) ==", flush=True)
        texts = [f"sync stage notice {n}: plain", f"sync stage notice {n}: 100% %s %n {{braces}} café ☃ #x",
                 f"sync stage notice {n}: " + "x" * 220]
        for i, text in enumerate(texts):
            mark = obs.mark()
            t0 = time.time()
            q = f"INSERT INTO webnotices (created_ts, contents) VALUES ({NOW}, $q${text}$q$);"
            psql(DB_B, q)
            psql(DB_A, q)
            lat = {}
            end = t0 + 30
            while time.time() < end and len(lat) < 2:
                for t, l in obs.since(mark):
                    if f"notice {n}: " in l and text[:40] in l:
                        side = "gw" if RELAY_GW in l else "rw" if RELAY_RW in l else None
                        if side and side not in lat:
                            lat[side] = (round(t - t0, 2), normalise(l, obs.nick))
                time.sleep(0.05)
            gw, rw = lat.get("gw"), lat.get("rw")
            same = gw is not None and rw is not None and gw[1].rstrip("\x00 ") == rw[1]
            ok = same
            left = {c: int(psql(db, f"SELECT count(*) FROM webnotices WHERE contents LIKE 'sync stage notice {n}%'")) for c, db in (("A", DB_A), ("B", DB_B))}
            res = {"case": "sync", "step": f"web notice {i + 1}", "group": "sync", "verdict": "pass" if ok and not left["B"] else "fail",
                   "latency": [gw[0] if gw else None, rw[0] if rw else None], "gw": gw[1] if gw else None, "rw": rw[1] if rw else None,
                   "rows_left": left}
            self.results.append(res)
            print(f"{'PASS' if res['verdict'] == 'pass' else 'FAIL'}       sync: web notice {i + 1} (X {gw[0] if gw else None} s, X2 {rw[0] if rw else None} s; rows left A {left['A']}, B {left['B']})", flush=True)
            if res["verdict"] != "pass" or self.args.verbose:
                print(f"      X : {gw[1] if gw else None!r}\n      X2: {rw[1] if rw else None!r}")
            psql(DB_A, f"DELETE FROM webnotices WHERE contents LIKE 'sync stage notice {n}%'")
        # a notice dated in the future waits
        mark = obs.mark()
        t0 = time.time()
        q = f"INSERT INTO webnotices (created_ts, contents) VALUES ({NOW} + 9, 'sync stage notice {n}: later');"
        psql(DB_B, q)
        psql(DB_A, q)
        seen = {}
        while time.time() < t0 + 40 and len(seen) < 2:
            for t, l in obs.since(mark):
                if f"notice {n}: later" in l:
                    seen.setdefault("gw" if RELAY_GW in l else "rw", round(t - t0, 2))
            time.sleep(0.05)
        ok = all(k in seen and seen[k] >= 8.0 for k in ("gw", "rw"))
        self.results.append({"case": "sync", "step": "web notice dated 9 s ahead", "group": "sync", "verdict": "pass" if ok else "fail", "seen_after_s": seen})
        print(f"{'PASS' if ok else 'FAIL'}       sync: web notice dated 9 s ahead (seen after {seen} s; due at 9)", flush=True)
        psql(DB_A, f"DELETE FROM webnotices WHERE contents LIKE 'sync stage notice {n}%'")
        psql(DB_B, f"DELETE FROM webnotices WHERE contents LIKE 'sync stage notice {n}%'")
        obs.quit()

    # -- account flags -------------------------------------------------------------------------------------------

    def mesh_accounts(self, nicks):
        """The account (name, id, flags) the mesh holds for each nick, from a hub's admin API `/state` (the replicated
        users; the gateway sends no flag change to the P10 side while `network_features` is off, so the P10 side of
        the run, the socket log, never shows an `AC` for a change)."""
        req = urllib.request.Request(f"http://127.0.0.1:35500/state", headers={"Authorization": f"Bearer {self.token}"})
        with urllib.request.urlopen(req, timeout=10) as r:
            users = json.load(r)["state"]["users"]
        out = {}
        for u in (users.values() if isinstance(users, dict) else users):
            if u["nick"] in nicks and u.get("account"):
                m = u.get("account_meta") or {}
                out[u["nick"]] = (u["account"], m.get("id", 0), m.get("flags", 0))
        return out

    def accounts(self):
        """Account flags, X2 against X, as the mesh holds them (see `mesh_accounts`).

        1. alice, bob and carol log in to the mesh by SASL (the policy backend's accounts); both services bind them.
           `users.flags` is set in copy B alone: X2 pushes the flags (an `account.set`), and the mesh shows them.
        2. The same flags are set in copy A alone, and the stage waits for X's poll (`update_interval`, 180 s; it only
           refreshes X's cache of the users). GNUWorld's `UpdateAccountFlags` writes its `AC` only when the uplink's
           protocol is 11 or more (src/server.cc 3076) and the gateway says J10, so X pushes nothing to the SASL
           sessions: the mesh must still show X2's flags after the wait (nothing is pushed twice or taken back).
        3. Plain clients log in to X (`/msg X@services.testnet login`): X's login path sends an `AC` (the user's id and
           flags, unconditionally, src/server.cc 2594-2603). The account and flags the mesh holds for them must equal
           what X2 pushed to the SASL sessions of the same accounts; the ids differ by design (X's login stamps the
           cservice user id, the SASL session keeps the policy backend's id), which is reported, not failed."""
        print("\n== account flags: SASL sessions (X2 pushes), then logins to X ==", flush=True)
        with open(self.args.admin_token) as fh:
            self.token = fh.read().strip()
        passwords = {}
        with open(self.args.accounts_file) as fh:
            for line in fh:
                w = line.split()
                if len(w) == 2 and not line.startswith("#") and w[0] in ACCOUNTS:
                    passwords[w[0]] = w[1]
        run = self.runner.run_id
        sess, nick = {}, {}
        for i, (acct, pw) in enumerate(ACCOUNTS.items()):
            sess[acct] = Client(f"cs{acct}{run}"[:12], f"sa{i}{run}"[:10], PORTS[i], sasl=(acct, pw))
            nick[acct] = sess[acct].nick
        time.sleep(3)
        for acct, c in sess.items():
            notices = [l.split(" :", 1)[1][:44] for _, l in c.since(0) if "NOTICE" in l and ("X!" in l or "X2!" in l)]
            print(f"      {acct}: SASL session, mesh account {self.mesh_accounts(nick.values()).get(nick[acct])}; "
                  f"services said to it: {notices}", flush=True)
        # users.flags -> the flags GNUWorld's flagMap makes. `plain`: flags X accepts a login with (enable_totp is 0 in
        # the run, so the TOTP flags do not stop it): alice TOTP_ENABLED + CERT_DISABLE_TOTP + WEB_DISABLE_TOTP = 0x61,
        # bob only flags GNUWorld does not map (OPER, NOPURGE) = none, carol those and TOTP_REQ_IPR = 0x63.
        # `suspend`: GLOBAL_SUSPEND with others (X refuses the login of such a user): alice 0x05, carol every mapped
        # flag 0x7f; checked on X2 alone.
        plain = {"alice": (0x6400, 0x61), "bob": (0x120, 0x00), "carol": (0x6C00, 0x63)}
        suspend = {"alice": (0x401, 0x05), "carol": (0x7C09, 0x7F)}

        def push(db, setting, side):
            """Sets users.flags in `db`; returns the mesh's (account, id, flags) of each SASL session once X2 has
            pushed them (up to 20 s) and the seconds it took."""
            before = self.mesh_accounts(nick.values())
            t0 = time.time()
            for acct, (f, _) in setting.items():
                psql(db, f"UPDATE users SET flags={f}, last_updated={NOW} WHERE lower(user_name)='{acct}';")
            want = {nick[a]: (a, before[nick[a]][1], e) for a, (_, e) in setting.items() if e != before[nick[a]][2]}
            at, got = {}, {}
            while time.time() < t0 + 20 and len(at) < len(want):
                got = self.mesh_accounts(nick.values())
                at.update({n: round(time.time() - t0, 1) for n, v in want.items() if got.get(n) == v and n not in at})
                time.sleep(0.2)
            for acct, (f, exp) in setting.items():
                mv = got.get(nick[acct]) or self.mesh_accounts(nick.values()).get(nick[acct])
                ok = mv is not None and mv[2] == exp and (exp == before[nick[acct]][2] or nick[acct] in at)
                self.results.append({"case": "sync", "step": f"{side} pushes account flags: {acct} users.flags={f:#x}", "group": "accounts",
                                     "verdict": "pass" if ok else "fail", "mesh": mv, "expected_flags": exp, "after_s": at.get(nick[acct])})
                print(f"{'PASS' if ok else 'FAIL'}       accounts: {side}, {acct} users.flags={f:#x}: mesh account {mv}, expected flags "
                      f"{exp:#x}, pushed after {at.get(nick[acct])} s", flush=True)
            return {a: self.mesh_accounts(nick.values()).get(nick[a]) for a in setting}

        x2 = push(DB_B, plain, "X2")
        push(DB_B, suspend, "X2 (GLOBAL_SUSPEND)")
        push(DB_B, plain, "X2 (back)")
        # copy A alone, then X's poll
        for acct, (f, _) in plain.items():
            psql(DB_A, f"UPDATE users SET flags={f}, last_updated={NOW} WHERE lower(user_name)='{acct}';")
        print(f"      flags set in copy A; waiting {self.args.ac_wait} s for X's poll (it never pushes flags to a J10 uplink) ...", flush=True)
        time.sleep(self.args.ac_wait)
        after = {a: self.mesh_accounts(nick.values()).get(nick[a]) for a in plain}
        ok = after == x2
        self.results.append({"case": "sync", "step": "X pushes nothing to the SASL sessions at its poll", "group": "accounts",
                             "verdict": "pass" if ok else "fail", "mesh_before": x2, "mesh_after": after})
        print(f"{'PASS' if ok else 'FAIL'}       accounts: after X's poll the mesh still shows X2's flags: {ok}", flush=True)
        # X's login path. The SASL sessions end first (X counts them as logins: maxlogins is 1).
        for c in sess.values():
            c.quit()
        time.sleep(2)
        logins = {}
        for i, acct in enumerate(plain):
            c = Client(f"cp{acct}{run}"[:12], f"lp{i}{run}"[:10], PORTS[i + 1])
            c.send(f"PRIVMSG X@{GW_SERVER} :login {acct} {passwords[acct]}")
            logins[acct] = c
        time.sleep(4)
        mesh = self.mesh_accounts([c.nick for c in logins.values()])
        for acct, (f, exp) in plain.items():
            said = [l.split(" :", 1)[1][:60] for _, l in logins[acct].since(0) if "NOTICE" in l and "X!" in l]
            xv, sv = mesh.get(logins[acct].nick), x2[acct]
            ok = xv is not None and sv is not None and xv[0] == sv[0] and xv[2] == sv[2] == exp
            self.results.append({"case": "sync", "step": f"AC flags, X's login against X2's push: {acct} users.flags={f:#x}", "group": "accounts",
                                 "verdict": "pass" if ok else "fail", "X_login": xv, "X2_sasl": sv, "expected_flags": exp, "x_said": said})
            print(f"{'PASS' if ok else 'FAIL'}       accounts: {acct}: X's login AC left the mesh at (account, id, flags) {xv}; "
                  f"X2's push had left the SASL session at {sv}; expected flags {exp:#x}", flush=True)
            if not ok or self.args.verbose:
                print(f"      X said: {said}")
        self.sessions = {"plain-" + a: c for a, c in logins.items()}
        # leave both copies' flags at 0 again
        for db in (DB_A, DB_B):
            psql(db, f"UPDATE users SET flags=0, last_updated={NOW} WHERE lower(user_name) IN ('alice','bob','carol');")
        time.sleep(1.5)

    def user_delete_bound(self):
        """bob is logged in on the mesh; his row (and what references it) is deleted in copy B: the binding goes."""
        b = self.bob
        t0 = self.log.mark()
        ok = self.step("user delete while logged in (bob): the binding is dropped",
                       f"DELETE FROM levels WHERE user_id={b}; DELETE FROM users_lastseen WHERE user_id={b}; DELETE FROM users WHERE id={b};",
                       [rf"Notify UserRemoved \{{ id: {b}, user_name: \"bob\", sessions: \[SessionId\(\d+\)(, SessionId\(\d+\))*\] \}}"],
                       note="X2 also logs 'user bob removed from the database; 1 session(s) no longer bound to it'")
        lines = [l for l in self.log.since(t0) if "no longer bound" in l]
        print(f"      log: {[l.split('accounts: ')[-1] for l in lines]}")
        for c in getattr(self, "sessions", {}).values():
            c.quit()


# ---------------------------------------------------------------------------------------------------------------
# Stage 3 (phase 3): the login stage

RELAY_PRIV_RW = "#csdiff-priv"  # X2's priv_relay_channel in the run's config (GNUWorld's is #coder-com as well)
TARGET = {GW: f"{GW}@{GW_SERVER}", RW: f"{RW}@{RW_SERVER}"}  # LOGIN, NEWPASS, SUSPENDME need nick@server
NOW_SQL = "EXTRACT(EPOCH FROM NOW())::int"
LOGIN_DELAY_NOTE = "X2's login_delay is 5 s in the run's config (GNUWorld's cservice.conf has 5)"


def mesh_accounts(token, nicks):
    """The (account, id, flags) the mesh holds for each of `nicks`, from hub1's admin API /state (read only)."""
    req = urllib.request.Request("http://127.0.0.1:35500/state", headers={"Authorization": f"Bearer {token}"})
    with urllib.request.urlopen(req, timeout=10) as r:
        users = json.load(r)["state"]["users"]
    out = {}
    for u in (users.values() if isinstance(users, dict) else users):
        if u["nick"] in nicks:
            m = u.get("account_meta") or {}
            out[u["nick"]] = (u["account"], m.get("id", 0), m.get("flags", 0)) if u.get("account") else None
    return out


def psql_rows(container, sql):
    """Rows of every SELECT in `sql`, as lists of fields (unit separator between columns)."""
    r = subprocess.run(["docker", "--context", DOCKER_CONTEXT, "exec", "-i", container, "psql", "-U", "cservice", "-X",
                        "-q", "-A", "-t", "-F", "\x1f", "-v", "ON_ERROR_STOP=1", "cservice"],
                       input=sql, capture_output=True, text=True, timeout=120)
    if r.returncode != 0:
        raise RuntimeError(f"psql on {container}: {r.stderr.strip()}\n{sql}")
    return [l.split("\x1f") for l in r.stdout.split("\n") if l]


class Side:
    """One service's half of a scenario: its own clients (one per label), the service's nick and target."""

    def __init__(self, svc, run, sid, runner):
        self.svc, self.run, self.sid, self.runner = svc, run, sid, runner
        self.suffix = "x" if svc == GW else "y"
        self.clients = {}

    def nick_of(self, label):
        return f"lg{self.run}{self.sid:02d}{label}{self.suffix}"[:15]

    def ident_of(self, label):
        return f"i{self.run}{self.sid:02d}{label}"[:10]

    def client(self, label, opts=None):
        if label not in self.clients:
            opts = opts or {}
            self.runner.seq += 1
            port = PORTS[(self.runner.seq + (1 if self.svc == RW else 0)) % len(PORTS)]
            self.clients[label] = Client(self.nick_of(label), self.ident_of(label), port, oper=opts.get("oper", False),
                                         sasl=opts.get("sasl"))
        return self.clients[label]

    def names(self):
        """nick -> <label> for the normalisation."""
        return {c.nick: f"<{l}>" for l, c in self.clients.items()}

    def norm(self, text):
        text = re.sub(r"(?<![\w.])X2(?![\w])", GW, text)
        text = text.replace(RW_SERVER, GW_SERVER).replace(RELAY_RW, RELAY_GW).replace(RELAY_PRIV_RW, RELAY_GW)
        for nick, lab in sorted(self.names().items(), key=lambda kv: -len(kv[0])):
            text = re.sub(r"(?<![\w])" + re.escape(nick) + r"(?![\w])", lab, text)
        text = re.sub(r"please try again in \d+ seconds", "please try again in <N> seconds", text)  # the login delay
        # nicks of other scenarios (rows a user kept from an earlier scenario) and of the other side's clients
        return re.sub(r"(?<![\w])lg[0-9a-f]{4}\d{2}([a-z0-9]+?)[xy](?![\w])", r"<\1>", text)


class Scn:
    """A scenario: the users it touches, and its steps (label, text[, options]); <<label>> in a text is that
    label's nick on the side sending it. Options: wait (seconds before the step), mesh (read the mesh account of
    every client after it), oper, sasl (client options, on the first step of that label)."""

    def __init__(self, name, users, steps, expect=None, newpw=None, clients=None, group="login", src=None, srcdb=None, x2only=False):
        # src: {step number: the lines GNUWorld's source gives X2's reply}, for a command GNUWorld's build has off
        # (NEWPASS, D11): compared to X2's reply alone. srcdb: {table: regex} X2's rows of that table must match.
        self.src, self.srcdb, self.x2only = src or {}, srcdb or {}, x2only
        self.name, self.users, self.steps, self.expect = name, users, steps, expect or {}
        self.newpw, self.clients, self.group = newpw or {}, clients or {}, group


def login_scenarios():
    import seedgen
    P = seedgen.password_of

    def L(label, user, pw=None, extra="", **o):
        return (label, f"LOGIN {user} {P(user) if pw is None else pw}{extra}", o)

    S = []

    def j10(kind, g, r):
        """GNUWorld sends no account flags over the gateway's J10 link (phase 2, finding 4: UpdateAccountFlags writes its AC
        only for protocol 11+), so after SUSPENDME the mesh keeps the flags X2 pushed and not X's: only the flags differ."""
        if kind != "mesh":
            return None
        strip = lambda ls: [re.sub(r", \d+\)$", ")", l) for l in ls]
        return "J10" if strip(g) == strip(r) else None
    def r23(kind, g, r):
        """R23 (the user's decision of 2026-12-26): after the right password, X2's SUSPENDME refusals say why
        (`Self-suspension failed: <why>.`), X's are all `Self-suspension failed.` (SUSPENDMECommand.cc 57-64)."""
        if kind != "replies":
            return None
        return "R23" if [re.sub(r"Self-suspension failed: [^.]*\.", "Self-suspension failed.", l) for l in r] == g else None
    D11 = {"all": lambda kind, g, r: "D11"}  # GNUWorld's NEWPASS body is off (USE_NEWPASS undefined); X2's is the full one

    def r28(kind, g, r):
        """R28 (the user's decision of 2026-12-23): X2's privileged login line has no stray `)` (cservice.cc 8512)."""
        if kind != "relay":
            return None
        g = [l.rstrip("\x00 ") for l in g]  # GNUWorld's trailing NUL or space (B2)
        return "R28" if [re.sub(r"(at level \d+)\)$", r"\1", l) for l in g] == r else None

    def r26(kind, g, r):
        """R26 (the user's decision of 2026-12-23): X2's alert fires on the failure that takes the count above
        FAILED_LOGINS (the 3rd with 2), X's one failure later (cservice.cc 7275-7276): the same lines with the same
        counts, but from another attempt's client and password, so its mask and check digit differ."""
        if kind != "relay":
            return None
        strip = lambda ls: [re.sub(r"\(last attempt by [^)]*\)\.$", "(last attempt by <client>).", l.rstrip("\x00 ")) for l in ls]
        return "R26" if strip(g) == strip(r) else None

    def r38(kind, g, r):
        """R38 (the user's decision of 2026-12-23): X2 relays a user's `failed IPR check` once per FAILED_LOGINS_RATE,
        X once per attempt (cservice.cc 7333): X's lines with the repeats of a user's IPR line dropped."""
        if kind != "relay":
            return None
        g = [l.rstrip("\x00 ") for l in g]  # GNUWorld's trailing NUL or space (B2)
        seen, kept = set(), []
        for l in g:
            m = re.search(r"\((\S+)\) failed IPR check\.$", l)
            if m and m.group(1).lower() in seen:
                continue
            if m:
                seen.add(m.group(1).lower())
            kept.append(l)
        return "R38" if kept != g and kept == r else None
    A = S.append
    # --- success at each admin level; the greeting for level 0 and the relay lines for admins
    A(Scn("success-level-0", ["lg_u0"], [L("c1", "lg_u0", mesh=True)]))
    A(Scn("success-level-1", ["lg_a1"], [L("c1", "lg_a1", mesh=True)]))
    A(Scn("success-level-899", ["lg_a899"], [L("c1", "lg_a899", mesh=True)]))
    A(Scn("success-level-900 (R28)", ["lg_a900"], [L("c1", "lg_a900", mesh=True)], expect={"all": r28}))
    A(Scn("success-level-950 (R28)", ["lg_a950"], [L("c1", "lg_a950", mesh=True)], expect={"all": r28}))
    A(Scn("success-level-1000-Admin (R28)", ["Admin"], [L("c1", "Admin", "temPass2020@", mesh=True)], expect={"all": r28}))
    A(Scn("success-user-name-case", ["lg_cs"], [L("c1", "LG_CS", P("lg_cs"), mesh=True)]))
    A(Scn("success-password-with-spaces", ["lg_sp"], [L("c1", "lg_sp", mesh=True)]))
    A(Scn("success-password-with-quote", ["lg_q"], [L("c1", "lg_q", mesh=True)]))
    A(Scn("success-language-fr", ["lg_fr"], [L("c1", "lg_fr", mesh=True)]))
    A(Scn("success-flags-fraud", ["lg_fraud"], [L("c1", "lg_fraud", mesh=True)]))
    A(Scn("success-flags-autohide", ["lg_hide"], [L("c1", "lg_hide", mesh=True)]))
    A(Scn("success-flags-noadmin-level-500", ["lg_noadm"], [L("c1", "lg_noadm", mesh=True)]))
    A(Scn("success-flags-alumni-level-500", ["lg_alumni"], [L("c1", "lg_alumni", mesh=True)]))
    # --- usage, unknown user, wrong password, suspended, CERTONLY
    A(Scn("usage", [], [("c1", "LOGIN"), ("c2", "LOGIN lg_u0"), ("c3", "login")]))
    A(Scn("unknown-user", [], [L("c1", "lg_nobody", "x", mesh=True), L("c2", "lg_nobody2", "x")]))
    A(Scn("wrong-password", ["lg_u0"], [L("c1", "lg_u0", "wrong", mesh=True)]))
    A(Scn("suspended-user", ["lg_susp"], [L("c1", "lg_susp", mesh=True)]))
    # R37 (user decision 2026-12-24): X2 answers a wrong password "(Invalid Password)" where X names the suspension
    A(Scn("suspended-user-wrong-password (R37)", ["lg_susp"], [L("c1", "lg_susp", "wrong")],
          expect={"all": lambda kind, g, r: "R37"}))
    A(Scn("certonly", ["lg_cert"], [L("c1", "lg_cert", mesh=True)]))
    # --- the alert after FAILED_LOGINS (2 in both copies): X's 4th failure alerts and X2's 3rd (R26), the next one
    # is rate limited, then the success tells the count and resets it, so the next failures start again
    A(Scn("failed-logins-alert (R26)", ["lg_fail"],
          [L("f1", "lg_fail", "bad1"), L("f2", "lg_fail", "bad2"), L("f3", "lg_fail", "bad3"),
           L("f4", "lg_fail", "bad4 with words"), L("f5", "lg_fail", "bad5"), L("ok", "lg_fail", mesh=True)],
          expect={"all": r26}))
    A(Scn("failed-logins-reset-then-alert-again (R26)", ["lg_fail2"],
          [L("f1", "lg_fail2", "b1"), L("f2", "lg_fail2", "b2"), L("f3", "lg_fail2", "b3"), L("f4", "lg_fail2", "b4"),
           L("ok", "lg_fail2"),
           L("g1", "lg_fail2", "b5"), L("g2", "lg_fail2", "b6"), L("g3", "lg_fail2", "b7"), L("g4", "lg_fail2", "b8")],
          expect={"all": r26}))
    A(Scn("client-over-max-failed-logins", ["lg_cap"],
          [L("c1", "lg_cap", "w1"), L("c1", "lg_cap", "w2"), L("c1", "lg_cap", wait=31), L("c1", "lg_cap", "w3", wait=1)]))
    # --- =nick, and LOGIN while logged in
    # R29 (the user's decision of 2026-12-26): X2 takes no `=nick` at LOGIN (an unknown user), X logs in as the user
    # the nick is logged in as (cservice.cc 1443-1456): the replies, relay lines and mesh accounts of those steps differ.
    R29 = {"all": lambda kind, g, r: "R29"}
    A(Scn("equals-nick (R29)", ["lg_eq"],
          [L("c1", "lg_eq", mesh=True), ("c2", "LOGIN =<<c1>>", dict(mesh=True)), ("c3", "LOGIN =<<nobody>>"),
           ("c4", "LOGIN =<<c3>>")], expect=R29))
    A(Scn("equals-nick-with-password (R29)", ["lg_eq2"],
          [L("c1", "lg_eq2"), ("c2", f"LOGIN =<<c1>> {P('lg_eq2')}", dict(mesh=True)), ("c3", "LOGIN =<<c1>> wrong")],
          expect=R29))
    A(Scn("login-while-logged-in", ["lg_again"],
          [L("c1", "lg_again"), L("c1", "lg_again", mesh=True)]))
    A(Scn("login-while-logged-in-as-another", ["lg_again", "lg_u0"],
          [L("c1", "lg_again"), L("c1", "lg_u0", mesh=True)]))
    # --- maxlogins
    A(Scn("maxlogins-1-second-session", ["lg_ml1"], [L("c1", "lg_ml1", mesh=True), L("c2", "lg_ml1", mesh=True)]))
    A(Scn("maxlogins-2-two-sessions-third-refused", ["lg_ml2"],
          [L("c1", "lg_ml2"), L("c2", "lg_ml2"), L("c3", "lg_ml2", mesh=True)]))
    A(Scn("maxlogins-2-multi-login-warning", ["lg_ml3"], [L("c1", "lg_ml3"), L("c2", "lg_ml3", mesh=True)]))
    # --- TOTP: enable_totp is 0 in GNUWorld's cservice.conf and off (the default) in X2's
    A(Scn("totp-user-password-alone", ["lg_totp"], [L("c1", "lg_totp", mesh=True)]))
    A(Scn("totp-user-with-token", ["lg_totp"], [L("c1", "lg_totp", extra=" <<TOTP:lg_totp>>", mesh=True)]))
    A(Scn("totp-user-no-key", ["lg_totpnokey"], [L("c1", "lg_totpnokey", mesh=True)]))
    A(Scn("totp-admin-ip-denied-no-req-ipr (R31)", ["lg_totpadm"], [L("c1", "lg_totpadm", mesh=True)],
          expect={"all": lambda kind, g, r: "R31"}))
    A(Scn("totp-req-ipr-allowed", ["lg_totpreq"], [L("c1", "lg_totpreq", mesh=True)]))
    A(Scn("totp-req-ipr-denied", ["lg_totpreqd"], [L("c1", "lg_totpreqd", mesh=True)]))
    # --- IPR
    A(Scn("ipr-allow-admin-level-1", ["lg_a1"], [L("c1", "lg_a1", mesh=True)]))
    # R38: X relays both failed IPR checks, X2 the first (the second is within FAILED_LOGINS_RATE)
    A(Scn("ipr-deny-admin (R38)", ["lg_ipdeny"], [L("c1", "lg_ipdeny", mesh=True), L("c2", "lg_ipdeny")],
          expect={"all": r38}))
    A(Scn("ipr-admin-without-rows", ["lg_ipnone"], [L("c1", "lg_ipnone", mesh=True)]))
    # R22 (user decision 2026-12-24): an admin whose rows have all expired is refused (IPR) by X2, let in by X
    A(Scn("ipr-only-expired-rows (R22)", ["lg_ipexp"], [L("c1", "lg_ipexp", mesh=True)],
          expect={"all": lambda kind, g, r: "R22"}))
    A(Scn("ipr-live-expiring-row-matches", ["lg_ipexpok"], [L("c1", "lg_ipexpok", mesh=True)]))
    A(Scn("ipr-level-0-user-with-rows-denied", ["lg_ipuser"], [L("c1", "lg_ipuser", mesh=True)]))
    A(Scn("ipr-level-0-user-with-rows-allowed", ["lg_ipuserok"], [L("c1", "lg_ipuserok", mesh=True)]))
    # R37: X2 answers "(Invalid Password)" with no IPR relay line where X answers "(IPR)" and relays it
    A(Scn("ipr-wrong-password-after-ipr (R37)", ["lg_ipdeny"], [L("c1", "lg_ipdeny", "wrong")],
          expect={"all": lambda kind, g, r: "R37"}))
    # --- NEWPASS
    NP = "NOTICE "
    A(Scn("newpass-not-logged-in", [], [("c1", "NEWPASS something-new")], expect=D11,
          src={1: [NP + "Sorry, You must be logged in to use this command."]}))
    A(Scn("newpass-too-short", ["lg_np1"], [L("c1", "lg_np1"), ("c1", "NEWPASS abc12")], expect=D11,
          src={2: [NP + "Your passphrase cannot be less than 6 characters."]}))
    A(Scn("newpass-too-long", ["lg_np1"], [L("c1", "lg_np1"), ("c1", "NEWPASS " + "p" * 51)], expect=D11,
          src={2: [NP + "Your passphrase cannot exceed 50 characters."]}))
    A(Scn("newpass-equal-to-user-name", ["lg_np2"], [L("c1", "lg_np2"), ("c1", "NEWPASS LG_NP2")], expect=D11,
          src={2: [NP + "Your passphrase cannot be your username or current nick - syntax is: NEWPASS <new passphrase>"]}))
    A(Scn("newpass-equal-to-nick", ["lg_np3"], [L("c1", "lg_np3"), ("c1", "NEWPASS <<c1>>")], expect=D11,
          src={2: [NP + "Your passphrase cannot be your username or current nick - syntax is: NEWPASS <new passphrase>"]}))
    A(Scn("newpass-success-then-login", ["lg_np4"],
          [L("c1", "lg_np4"), ("c1", "NEWPASS fresh pass 99"), ("c1", "!quit"),
           ("c9", "LOGIN lg_np4 fresh pass 99", dict(mesh=True)), ("c9", "!quit"), L("c8", "lg_np4", mesh=True)],
          newpw={"lg_np4": "fresh pass 99"}, expect=D11,
          src={2: [NP + "Password successfully changed."],
               4: [NP + "AUTHENTICATION SUCCESSFUL as lg_np4", NP + "Remember: Nobody from CService will ever ask you for your password, do NOT give out your password to anyone claiming to be CService."],
               6: [NP + "AUTHENTICATION FAILED as lg_np4 (Invalid Password)"]},
          srcdb={"user_sec_history": r"lg_np4: NEWPASS ip='172\.22\.0\.1'", "users": r"password=<new: verified> .* scram=SCRAM-SHA-256\$"}))
    A(Scn("newpass-usage", ["lg_np5"], [L("c1", "lg_np5"), ("c1", "NEWPASS")], expect=D11,
          src={2: [NP + "SYNTAX: NEWPASS <new passphrase>"]}))
    # --- SUSPENDME
    A(Scn("suspendme-not-logged-in", [], [("c1", "SUSPENDME whatever")]))
    A(Scn("suspendme-one-session (R23)", ["lg_sm1"], [L("c1", "lg_sm1"), ("c1", f"SUSPENDME {P('lg_sm1')}")],
          expect={"all": r23}))
    A(Scn("suspendme-two-sessions-wrong-password", ["lg_sm2"],
          [L("c1", "lg_sm2"), L("c2", "lg_sm2"), ("c1", "SUSPENDME wrong")]))
    A(Scn("suspendme-two-sessions", ["lg_sm3"],
          [L("c1", "lg_sm3"), L("c2", "lg_sm3"), ("c1", f"SUSPENDME {P('lg_sm3')}", dict(mesh=True)),
           L("c3", "lg_sm3", mesh=True)], expect={"all": j10}))
    A(Scn("suspendme-usage", ["lg_sm4"], [L("c1", "lg_sm4"), ("c1", "SUSPENDME")]))
    # --- saved notices
    A(Scn("saved-notices", ["lg_nt"], [L("c1", "lg_nt", mesh=True), L("c2", "lg_nt")]))
    A(Scn("saved-notices-admin", ["lg_nta"], [L("c1", "lg_nta", mesh=True)]))
    # --- R5: a session with an account, and an account name the mesh refuses
    # Q9: X2 binds by account id alone (the user's decision of 2026-12-27) and irc-up's policy backend gives alice
    # id 1, which is Admin's users.id, so X2 takes the session for Admin where X (by name) takes it for alice
    # (docs/mod/cservice.md, "Requirement: account ids are cservice user ids").
    def q9_ids(kind, g, r):
        return "Q9" if any("Admin" in l for l in r) or (kind.startswith("db:") and g != r) else None
    A(Scn("sasl-session-login (Q9)", ["alice"],
          [("c1", "LOGIN alice alice-secret", dict(mesh=True))], clients={"c1": {"sasl": ("alice", "alice-secret")}},
          expect={"all": q9_ids}))
    A(Scn("account-name-too-long-for-the-mesh (R5)", ["lg_toolongname1"], [L("c1", "lg_toolongname1", mesh=True)],
          expect={"all": lambda kind, g, r: "R5"}))
    return S


def login_extras():
    """Scenarios for X2 alone, with the config GNUWorld's run cannot take (README.md, "Stage 3"): the login delay
    (X2 started with `login_delay = "45s"`) and TOTP switched on (`enable_totp = true`). Each reply is compared to
    what GNUWorld's source says (`src`)."""
    import seedgen
    P = seedgen.password_of
    NP = "NOTICE "
    REMEMBER = NP + "Remember: Nobody from CService will ever ask you for your password, do NOT give out your password to anyone claiming to be CService."

    def L(label, user, pw=None, extra="", **o):
        return (label, f"LOGIN {user} {P(user) if pw is None else pw}{extra}", o)

    S = []
    A = S.append
    A(Scn("delay: LOGIN inside login_delay (R2)", ["lg_u0"], [L("c1", "lg_u0"), L("c2", "lg_u0", wait=36)], x2only=True, group="delay",
          src={1: [NP + "AUTHENTICATION FAILED as lg_u0 (Unable to login during reconnection, please try again in <N> seconds)"],
               2: [NP + "AUTHENTICATION SUCCESSFUL as lg_u0", REMEMBER]}))
    tk = lambda u: f" <<TOTP:{u}>>"
    ok = lambda u, admin=False: [NP + f"AUTHENTICATION SUCCESSFUL as {u}"] + ([] if admin else [REMEMBER])  # the greeting is for level 0
    A(Scn("totp-on: valid token", ["lg_totp"], [L("c1", "lg_totp", extra=tk("lg_totp"))], x2only=True, group="totp",
          src={1: ok("lg_totp")}))
    A(Scn("totp-on: wrong token", ["lg_totp"], [L("c1", "lg_totp", extra=" 000000")], x2only=True, group="totp",
          src={1: [NP + "AUTHENTICATION FAILED as lg_totp (Invalid Token)"]}))
    A(Scn("totp-on: missing token", ["lg_totp"], [L("c1", "lg_totp")], x2only=True, group="totp",
          src={1: [NP + "AUTHENTICATION FAILED as lg_totp (Missing TOTP token)"]}))
    A(Scn("totp-on: wrong password with a token", ["lg_totp"], [L("c1", "lg_totp", "nope" + tk("lg_totp"))], x2only=True,
          group="totp", src={1: [NP + "AUTHENTICATION FAILED as lg_totp (Invalid Password)"]}))
    A(Scn("totp-on: no key (R11)", ["lg_totpnokey"], [L("c1", "lg_totpnokey", extra=" 123456")], x2only=True, group="totp",
          src={1: [NP + "AUTHENTICATION FAILED as lg_totpnokey due to an error. Please contact a CService representative"]}))
    A(Scn("totp-on: admin without TOTP_REQ_IPR is exempt from IPR (R31)", ["lg_totpadm"],
          [L("c1", "lg_totpadm", extra=tk("lg_totpadm"))], x2only=True, group="totp", src={1: ok("lg_totpadm", True)}))
    A(Scn("totp-on: TOTP_REQ_IPR, IP denied", ["lg_totpreqd"], [L("c1", "lg_totpreqd", extra=tk("lg_totpreqd"))], x2only=True,
          group="totp", src={1: [NP + "AUTHENTICATION FAILED as lg_totpreqd (IPR)"]}))
    A(Scn("totp-on: TOTP_REQ_IPR, IP allowed", ["lg_totpreq"], [L("c1", "lg_totpreq", extra=tk("lg_totpreq"))], x2only=True,
          group="totp", src={1: ok("lg_totpreq", True)}))
    A(Scn("totp-on: user without TOTP, an extra word", ["lg_u0"], [L("c1", "lg_u0", extra=" extra")], x2only=True,
          group="totp", src={1: [NP + "AUTHENTICATION FAILED as lg_u0 (Invalid Password)"]}))
    return S


def seedgen_users():
    import seedgen
    return seedgen.USERS


def totp_now(user):
    import seedgen
    return seedgen.totp(seedgen.totp_key_of(user), time.time())


class LoginStage:
    """Runs each scenario against X and X2 in lockstep: one set of clients per side (a client cannot log in to both
    services: the second AccountSet would be refused), the same lines sent to each side's service, replies and relay
    lines normalised and compared, then the mesh account of each client and the rows both databases hold."""

    def __init__(self, args, runner):
        self.args, self.runner, self.results = args, runner, []
        with open(args.admin_token) as fh:
            self.token = fh.read().strip()
        self.sid = 0

    # -- comparison ------------------------------------------------------------------------------------------------

    def record(self, sc, step, kind, gw, rw, extra=None):
        """kind: replies | relay | routing | mesh | db:<table>. Rules: scenario.expect and the R7 mask."""
        verdict, tags = ("same", []) if gw == rw else ("unexpected", [])
        if verdict == "unexpected" and kind == "replies":
            v, applied = classify(gw, rw, [])  # P11 (Latin-1 texts) and the other reply rules
            if v == "expected":
                verdict, tags = v, applied
        if verdict == "unexpected" and kind == "relay":
            # B2: GNUWorld's logAdminMessage lines end in a NUL byte or a space (as seen by the client); X2's do not
            stripped = [l.rstrip("\x00 ") for l in gw]
            if stripped != gw and stripped == rw:
                verdict, tags = "expected", ["B2"]
            else:
                # and R28: X2's privileged login line has no stray `)` (cservice.cc 8512)
                fixed = [re.sub(r"(has authenticated (?:with TOTP )?at level \d+)\)$", r"\1", l) for l in stripped]
                if fixed != stripped and fixed == rw:
                    verdict, tags = "expected", (["B2"] if stripped != gw else []) + ["R28"]
        if verdict == "unexpected" and not kind.endswith("-vs-source"):
            fn = sc.expect.get("all")
            tag = fn(kind, gw, rw) if fn else None
            if tag:
                verdict, tags = "expected", [tag]
        res = {"case": sc.name, "step": step, "group": sc.group, "kind": kind, "verdict": verdict, "tags": tags,
               "gw": gw, "rw": rw}
        if extra:
            res.update(extra)
        self.results.append(res)
        mark = {"same": "SAME      ", "expected": "EXPECTED  ", "unexpected": "UNEXPECTED"}[verdict]
        tg = f" [{','.join(tags)}]" if tags else ""
        n = len(gw) if isinstance(gw, list) else 1
        m = len(rw) if isinstance(rw, list) else 1
        print(f"{mark} {sc.name}: {step} ({kind}){tg}  (X {n}, X2 {m})", flush=True)
        if verdict != "same" or self.args.verbose:
            for l in (gw if isinstance(gw, list) else [gw]):
                print(f"      X : {l}")
            for l in (rw if isinstance(rw, list) else [rw]):
                print(f"      X2: {l}")

    def target(self, side, text):
        """Where a line goes: LOGIN, NEWPASS and SUSPENDME need nick@server (the read stage overrides this)."""
        return TARGET[side.svc]

    # -- one step on one side --------------------------------------------------------------------------------------

    def replies(self, side, marks):
        out = []
        for label, c in side.clients.items():
            for _, line in c.since(marks.get(label, 0)):
                m = SRC.match(line)
                if m and m.group(1).lower() == side.svc.lower():
                    out.append(f"{label}: " + side.norm(f"{m.group(4)} {m.group(6)}"))
        return sorted(out, key=lambda s: s.split(":", 1)[0])  # by client, each client's own order kept (stable)

    def step(self, sc, side, n, label, text, opts):
        """One line from `label`'s client of `side` to its service; returns (step name, replies, mesh or None)."""
        if opts.get("wait"):
            time.sleep(opts["wait"])
        side.client(label, sc.clients.get(label))
        if text == "!quit":  # the client leaves (its sessions end); the pseudo-step has no replies
            side.clients[label].quit()
            time.sleep(1.5)
            return f"{n}. {label}: quits", [], None
        if text == "!connect":  # the client only connects (an unregistered or IRC operator client)
            return f"{n}. {label}: connects", [], None
        marks = {l: c.mark() for l, c in side.clients.items()}
        t0 = time.time()
        t = text
        for lab in re.findall(r"<<(\w+)>>", t):
            t = t.replace(f"<<{lab}>>", side.clients[lab].nick if lab in side.clients else "nobodyhere")
        t = re.sub(r"<<TOTP:(\w+)>>", lambda m: totp_now(m.group(1)), t)
        side.clients[label].send(f"PRIVMSG {self.target(side, t)} :{t}")
        time.sleep(self.args.min_wait)
        while time.time() < t0 + self.args.max_wait:
            newest = max([t0 + self.args.min_wait] + [ts for lab, c in side.clients.items() for ts, _ in c.since(marks.get(lab, 0))])
            if time.time() - newest >= self.args.quiet:
                break
            time.sleep(0.05)
        shown = re.sub(r"<<TOTP:\w+>>", "<token>", text)
        name = f"{n}. {label}: {shown if len(shown) < 70 else shown[:67] + '...'}"
        mesh = None
        if opts.get("mesh"):
            # With the gateway's network_features on, GNUWorld's AC (a flag push) reaches the mesh a moment after its reply: read until two
            # reads a second apart agree (at most 8 s); X2's pushes are in the mesh before its reply.
            time.sleep(0.4)
            nicks = [c.nick for c in side.clients.values()]
            st = mesh_accounts(self.token, nicks)
            for _ in range(8):
                time.sleep(1.0)
                st2 = mesh_accounts(self.token, nicks)
                if st2 == st:
                    break
                st = st2
            mesh = [f"{lab}: {st.get(c.nick)}" for lab, c in side.clients.items()]
        return name, self.replies(side, marks), mesh

    # -- the database rows -----------------------------------------------------------------------------------------

    def db_state(self, container, side, sc):
        """The rows the scenario's users left, normalised: timestamps near now become <now>, nicks <label>, the
        user's password as <seed> / the new password's form, the SCRAM record as its shape."""
        import seedgen
        if not sc.users:
            return {}
        names = ", ".join("'" + u.lower() + "'" for u in sc.users)
        now = int(time.time())
        ts = lambda v: "-" if v in ("", None) else ("0" if v == "0" else ("<now>" if abs(int(v) - now) < 900 else v))
        out = {}
        rows = psql_rows(container, f"SELECT id, user_name, password, flags, maxlogins, scram_record, totp_key, "
                                    f"COALESCE(last_updated_by,''), last_updated, language_id FROM users WHERE lower(user_name) IN ({names}) ORDER BY id;")
        users = {}
        lines = []
        for r in rows:
            uid, name, pw, flags, ml, scram, key, by, upd, lang = r
            users[uid] = name
            seed_pw = seedgen.gw_password(seedgen.password_of(name), name=name) if name in seedgen.USERS else None
            if pw == seed_pw:
                pwd = "<seed>"
            elif name.lower() in sc.newpw:
                pwd = "<new: verified>" if seedgen.password_ok(pw, sc.newpw[name.lower()]) else f"<new: NOT the new password> {pw}"
            else:
                pwd = f"<changed: {'well-formed' if re.fullmatch(r'.{8}[0-9a-f]{32}', pw) else 'malformed'}>"
            m = re.fullmatch(r"SCRAM-SHA-256\$(\d+):([A-Za-z0-9+/=]+)\$([A-Za-z0-9+/=]+):([A-Za-z0-9+/=]+)", scram)
            sh = "-" if not scram else (f"SCRAM-SHA-256${m.group(1)}:<salt {len(m.group(2))}>${len(m.group(3))}:{len(m.group(4))}" if m else f"<malformed: {scram[:30]}>")
            lines.append(f"{name}: password={pwd} flags={int(flags):#06x} maxlogins={ml} scram={sh} totp_key={'<set>' if key else '-'} "
                         f"last_updated_by={side.norm(by)!r} last_updated={ts(upd)} language={lang}")
        out["users"] = lines
        ids = ", ".join(users) or "0"
        out["users_lastseen"] = [f"{users[r[0]]}: last_seen={ts(r[1])} hostmask={side.norm(r[2])!r} ip={r[3]!r} last_updated={ts(r[4])}"
                                 for r in psql_rows(container, f"SELECT user_id, last_seen, COALESCE(last_hostmask,''), COALESCE(last_ip,''), last_updated FROM users_lastseen WHERE user_id IN ({ids}) ORDER BY user_id;")]
        out["user_sec_history"] = [f"{r[1]}: {r[2]} ip={r[3]!r} hostmask={side.norm(r[4])!r} ident={r[5]!r} ts={ts(r[6])} deleted={r[7]}"
                                   for r in psql_rows(container, f"SELECT user_id, user_name, command, ip, hostmask, ident, timestamp, deleted FROM user_sec_history WHERE user_id IN ({ids}) ORDER BY timestamp, command, hostmask;")]
        out["ip_restrict"] = [f"{users[r[0]]}: {r[1]} type={r[2]} expiry={'permanent' if r[3] in ('0', '') else 'expiring'} last_used={ts(r[4])}"
                              for r in psql_rows(container, f"SELECT user_id, value, type, COALESCE(expiry,0), last_used FROM ip_restrict WHERE user_id IN ({ids}) ORDER BY user_id, value;")]
        out["userlog"] = [f"{users[r[0]]}: event={r[1]} message={side.norm(r[2])!r} ts={ts(r[3])}"
                          for r in psql_rows(container, f"SELECT user_id, event, message, ts FROM userlog WHERE user_id IN ({ids}) ORDER BY ts, event, message;")]
        out["notices"] = [f"{users[r[0]]}: {r[1]!r}" for r in psql_rows(container, f"SELECT user_id, message FROM notices WHERE user_id IN ({ids}) ORDER BY last_updated;")]
        return out

    # -- the relay channels ----------------------------------------------------------------------------------------

    @staticmethod
    def expected_channel(text):
        """Which of X2's two channels GNUWorld's source sends a line to: logPrivAdminMessage for the failed-login
        alerts and the login of a level 900 or higher admin (cservice.cc 7226-7234, 7274-7279, 8505-8514). X2's admin
        line has no stray `)` (R28), so the level decides."""
        if re.search(r"\d+ failed logins for ", text):
            return "priv"
        m = re.search(r"has authenticated .*at level (\d+)\)?$", text)
        return "priv" if m and int(m.group(1)) >= 900 else "relay"

    def relay_lines(self, obs, mark, side):
        """The relay lines of one side after `mark`: (channel kind, kind of message, text); X's own housekeeping
        lines ([I] ..., its timers) are left out."""
        out = []
        pat = re.compile(r"^:(\S+) (NOTICE|PRIVMSG) (#\S+) :(.*)$")
        chans = (RELAY_GW,) if side.svc == GW else (RELAY_RW, RELAY_PRIV_RW)
        for _, line in obs.since(mark):
            m = pat.match(line)
            if not m or m.group(3).lower() not in chans:
                continue
            text = side.norm(m.group(4))
            if text.startswith("[X] [I] "):
                continue
            out.append((("priv" if m.group(3).lower() == RELAY_PRIV_RW else "relay"), m.group(2), text))
        return out

    # -- a scenario ------------------------------------------------------------------------------------------------

    def play(self, sc, side, obs):
        """Runs the scenario's steps on one side only, then reads its relay lines and its database's rows. The two
        sides run one after the other: a client logged in through one service is seen by the other (it binds a
        client the mesh gives an account, and counts it against MAXLOGINS), so lockstep runs would not be a test of
        either service's own count."""
        mark_obs = obs.mark()
        steps, meshes = [], []
        try:
            for n, st in enumerate(sc.steps, 1):
                opts = st[2] if len(st) > 2 else {}
                name, rep, mesh = self.step(sc, side, n, st[0], st[1], opts)
                steps.append((name, rep))
                if mesh is not None:
                    meshes.append((f"{n}. mesh account after {st[0]}'s step", mesh))
            time.sleep(self.args.quiet + 0.8)
            relay = self.relay_lines(obs, mark_obs, side)
        finally:
            for c in side.clients.values():
                c.quit()
            time.sleep(1.0)
        return {"steps": steps, "meshes": meshes, "relay": relay, "side": side}

    def run_scenario(self, sc, obs):
        self.sid += 1
        print(f"\n== {sc.name} ==", flush=True)
        sides = (Side(GW, self.runner.run_id, self.sid, self.runner), Side(RW, self.runner.run_id, self.sid, self.runner))
        if sc.x2only:
            r = self.play(sc, sides[1], obs)
            for n, want in sc.src.items():
                got = [x.split(": ", 1)[1] for x in r["steps"][n - 1][1]]
                self.record(sc, f"{r['steps'][n - 1][0]} against the source", "replies-vs-source", want, got)
            return
        g = self.play(sc, sides[0], obs)
        r = self.play(sc, sides[1], obs)
        for (name, gr), (_, rr) in zip(g["steps"], r["steps"]):
            self.record(sc, name, "replies", gr, rr)
        for (name, gm), (_, rm) in zip(g["meshes"], r["meshes"]):
            self.record(sc, name, "mesh", gm, rm)
        gl = [f"{k} {t}" for _, k, t in g["relay"]]
        rl = [f"{k} {t}" for _, k, t in r["relay"]]
        if gl or rl:
            self.record(sc, "relay channel lines", "relay", gl, rl)
            # routing: which of X2's two channels GNUWorld's source sends each line to
            self.record(sc, "relay line routing (relay or priv channel, as GNUWorld's source)", "routing",
                        [f"{self.expected_channel(t)}: {t}" for _, _, t in r["relay"]],
                        [f"{ch}: {t}" for ch, _, t in r["relay"]])
        for n, want in sc.src.items():  # X2's replies against GNUWorld's source (a command its build has off)
            got = [x.split(": ", 1)[1] for x in r["steps"][n - 1][1]]
            self.record(sc, f"{r['steps'][n - 1][0]} against the source", "replies-vs-source", want, got)
        # the rows are read once both halves are done: a service also binds the clients the other half logged in at
        # connect (SASL), and writes their rows to its own copy
        dg, dr = self.db_state(DB_A, g["side"], sc), self.db_state(DB_B, r["side"], sc)
        r["db"] = dr
        for table, rx in sc.srcdb.items():
            hit = [l for l in r["db"].get(table, []) if re.search(rx, l)]
            self.record(sc, f"X2's rows of {table} hold /{rx}/ (as the source writes them)", "db-vs-source", ["match"],
                        ["match"] if hit else ["no row matches: " + "; ".join(r["db"].get(table, []))])
        for table in ("users", "users_lastseen", "user_sec_history", "ip_restrict", "userlog", "notices"):
            a, b = dg.get(table, []), dr.get(table, [])
            if not a and not b:
                continue
            # R7: GNUWorld's commit writes F_LOGGEDIN (0x02) into users.flags, X2 never does
            if table == "users":
                for i, l in enumerate(a):
                    m = re.search(r" flags=(0x[0-9a-f]+) ", l)
                    if m and int(m.group(1), 16) & 2:
                        a[i] = l.replace(m.group(0), f" flags={int(m.group(1), 16) & ~2:#06x} ")
                        self.r7 = getattr(self, "r7", 0) + 1
                for l in b:
                    m = re.search(r" flags=(0x[0-9a-f]+) ", l)
                    if m and int(m.group(1), 16) & 2:
                        self.record(sc, "X2 wrote F_LOGGEDIN (0x02) into users.flags", "db:users", [], [l])
            self.record(sc, f"rows of {table}", f"db:{table}", a, b)
        if any(seedgen_users().get(u, {}).get("notices") for u in sc.users):  # delivered and deleted
            left = {}
            for db in (DB_A, DB_B):
                left[db] = [f"{u}: {psql(db, f'SELECT count(*) FROM notices n JOIN users x ON x.id = n.user_id WHERE lower(x.user_name) = lower($${u}$$)')} saved notice(s) left"
                            for u in sc.users]
            self.record(sc, "saved notices left in the table after the login", "db:notices-left", left[DB_A], left[DB_B])

    def run(self):
        obs = self.runner.new_client(label="o")
        for ch in (RELAY_GW, RELAY_RW, RELAY_PRIV_RW):
            obs.send(f"JOIN {ch}")
        time.sleep(2.0)
        only = self.args.only
        for sc in (login_extras() if self.args.extras else login_scenarios()):
            if only and not any(o in sc.name for o in only):
                continue
            self.run_scenario(sc, obs)
        obs.quit()
        if not self.args.extras and not only:
            # R7: GNUWorld's commit writes F_LOGGEDIN (0x02) into users.flags; X2 must never write it
            sc = Scn("users.flags F_LOGGEDIN (0x02) after the stage", [], [], expect={"all": lambda k, g, r: "R7" if r == ["0 user(s)"] else None})
            n = lambda db: [psql(db, "SELECT count(*) FROM users WHERE (flags & 2) <> 0") + " user(s)"]
            self.record(sc, "users with 0x02 set in users.flags", "db:flags", n(DB_A), n(DB_B))
        if getattr(self, "r7", 0):
            print(f"\nR7: X's commit wrote 0x02 into users.flags {self.r7} time(s); masked (X2 never wrote it)")
        counts = {"same": 0, "expected": 0, "unexpected": 0}
        by_tag = {}
        for r in self.results:
            counts[r["verdict"]] += 1
            for t in r["tags"]:
                by_tag[t] = by_tag.get(t, 0) + 1
        print(f"\n== login stage ==\ncompared: {sum(counts.values())}  same: {counts['same']}  expected difference: "
              f"{counts['expected']}  unexpected difference: {counts['unexpected']}  by tag: {by_tag}")
        return counts["unexpected"]



def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--only", action="append", help="run only cases whose name or group matches (repeatable)")
    p.add_argument("--no-flood", action="store_true", help="skip the input flood case")
    p.add_argument("--flood-lines", type=int, default=12, help="HELP lines the flooder sends (default 12)")
    p.add_argument("--min-wait", type=float, default=1.2, help="least seconds to wait for replies")
    p.add_argument("--quiet", type=float, default=1.0, help="seconds without a reply before a case ends")
    p.add_argument("--max-wait", type=float, default=20.0, help="most seconds to wait for replies")
    p.add_argument("--sync", action="store_true", help="after the stage 1 cases, run the phase 2 sync stage (README.md)")
    p.add_argument("--sync-only", action="store_true", help="run only the phase 2 sync stage and the account flags")
    p.add_argument("--parts", default="rows,bulk,notices,accounts,delete,reconnect",
                   help="the parts of the sync stage to run, in this order (default all; `delete` needs `accounts`)")
    p.add_argument("--rw-log", help="X2's log file (an X2 built with cache-probe.patch); needed by the sync stage")
    p.add_argument("--ac-wait", type=int, default=190, help="seconds to wait for GNUWorld's update poll (update_interval 180) (default 190)")
    p.add_argument("--admin-token", default=os.path.expanduser("~/.config/ircu3/harness-admin-token"),
                   help="bearer token of the mesh's admin API (hub1 is on 127.0.0.1:35500; read only: /state)")
    p.add_argument("--accounts-file", default=os.path.expanduser("~/.config/ircu3/irc-up-cs/accounts.txt"),
                   help="the run's accounts.txt (the passwords of alice, bob and carol for X's LOGIN; read only)")
    p.add_argument("--login", action="store_true", help="after the other stages, run the phase 3 login stage (README.md)")
    p.add_argument("--login-only", action="store_true", help="run only the phase 3 login stage")
    p.add_argument("--read", action="store_true", help="after the other stages, run the phase 4 read stage (README.md)")
    p.add_argument("--read-only", action="store_true", help="run only the phase 4 read stage")
    p.add_argument("--acl", action="store_true", help="after the other stages, run the phase 6 access-list stage (README.md)")
    p.add_argument("--acl-only", action="store_true", help="run only the phase 6 access-list stage")
    p.add_argument("--set", action="store_true", help="after the other stages, run the phase 7 SET stage (README.md)")
    p.add_argument("--set-only", action="store_true", help="run only the phase 7 SET stage")
    p.add_argument("--presence", action="store_true", help="after the other stages, run the phase 5 presence stage (README.md)")
    p.add_argument("--presence-only", action="store_true", help="run only the phase 5 presence stage")
    p.add_argument("--rw-dir", help="the presence stage: the directory of X2's rustworld.toml (modules/cservice.toml is rewritten for the idle half)")
    p.add_argument("--rw-bin", default="/Users/erik/Code/rustworld/target/debug/rustworld", help="the presence stage: X2's binary (an unpatched build)")
    p.add_argument("--gw-cfg-dir", default=os.path.expanduser("~/.cache/cs5diff-gw"),
                   help="the presence stage: the directory with override.yml and the cservice.conf copies etc-main and etc-idle (README.md)")
    p.add_argument("--extras", action="store_true", help="with the login stage: run the X2-only scenarios (login delay, TOTP on; README.md)")
    p.add_argument("--json", help="write the results to this file")
    p.add_argument("-v", "--verbose", action="store_true", help="print the replies of every case")
    args = p.parse_args()
    r = Runner(args)
    only_stage = args.sync_only or args.login_only or args.read_only or args.presence_only or args.acl_only or args.set_only
    if not only_stage:
        r.run_cases(args.only)
    if not args.no_flood and not args.only and not only_stage:
        r.flood_case("HELP")
        r.flood_case("SHOWIGNORE", 14)  # 3 points a line
        r.flood_case("HELP LOGIN", 12)  # a two-word command (the flood relay line names both words)
    bad = r.summary() if not only_stage else 0
    if args.sync or args.sync_only:
        if not args.rw_log:
            sys.exit("--rw-log is needed by the sync stage")
        ss = SyncStage(args, r)
        parts = args.parts.split(",")
        ss.ids()
        for name, fn in (("rows", ss.run), ("bulk", ss.bulk), ("notices", ss.webnotices), ("accounts", ss.accounts),
                         ("delete", ss.user_delete_bound), ("reconnect", ss.reconnect)):
            if name in parts:
                fn()
        failed = [x for x in ss.results if x["verdict"] == "fail"]
        print(f"\n== sync stage ==\nchecks: {len(ss.results)}  pass: {len(ss.results) - len(failed)}  fail: {len(failed)}")
        for x in failed:
            print(f"FAIL {x['step']}")
        bad += len(failed)
        r.results += ss.results
    if args.login or args.login_only:
        ls = LoginStage(args, r)
        bad += ls.run()
        r.results += ls.results
    if args.read or args.read_only:
        import readstage
        rs = readstage.ReadStage(args, r)
        bad += rs.run()
        r.results += rs.results
    if args.acl or args.acl_only:
        import aclstage
        As = aclstage.AclStage(args, r)
        bad += As.run()
        r.results += As.results
    if args.set or args.set_only:
        import setstage
        ss7 = setstage.SetStage(args, r)
        bad += ss7.run()
        r.results += ss7.results
    if args.presence or args.presence_only:
        if not args.rw_dir:
            sys.exit("--rw-dir is needed by the presence stage")
        import presence
        ps = presence.PresenceStage(args, r)
        bad += ps.run()
        r.results += ps.results
    if args.json:
        with open(args.json, "w") as fh:
            json.dump(r.results, fh, indent=1)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
