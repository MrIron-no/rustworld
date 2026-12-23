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
import json
import re
import socket
import sys
import threading
import time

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

    def __init__(self, nick, ident, port=PORTS[0], oper=False):
        self.nick, self.ident = nick, ident
        self.lines = []  # (arrival time, line)
        self.lock = threading.Lock()
        self.buf = b""
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=10)
        self.sock.settimeout(None)
        self.closed = False
        threading.Thread(target=self._read, daemon=True).start()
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


RULES = {"D19": rule_d19, "P4": rule_p4, "P5": rule_later, "P11": rule_p11}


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

    # Commands of later phases (P5) and MOTD (D19): X answers, X2 does not.
    later = [
        Step("MOTD", tags=["D19", "P5"], group="later-phase"),
        Step("ACCESS #cs-a", tags=["P5"], group="later-phase"),
        Step("VERIFY alice", tags=["P5"], group="later-phase"),
        Step("INFO #cs-a", tags=["P5"], group="later-phase"),
        Step("STATUS #cs-a", tags=["P5"], group="later-phase"),
    ]
    chunked("later-phase", later, 5)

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
        self.record("flood", "relay channel line", "flood-relay", gw_r, rw_r, [], [None, None])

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


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--only", action="append", help="run only cases whose name or group matches (repeatable)")
    p.add_argument("--no-flood", action="store_true", help="skip the input flood case")
    p.add_argument("--flood-lines", type=int, default=12, help="HELP lines the flooder sends (default 12)")
    p.add_argument("--min-wait", type=float, default=1.2, help="least seconds to wait for replies")
    p.add_argument("--quiet", type=float, default=1.0, help="seconds without a reply before a case ends")
    p.add_argument("--max-wait", type=float, default=20.0, help="most seconds to wait for replies")
    p.add_argument("--json", help="write the results to this file")
    p.add_argument("-v", "--verbose", action="store_true", help="print the replies of every case")
    args = p.parse_args()
    r = Runner(args)
    r.run_cases(args.only)
    if not args.no_flood and not args.only:
        r.flood_case("HELP")
        r.flood_case("SHOWIGNORE", 14)  # 3 points a line
        r.flood_case("HELP LOGIN", 12)  # a two-word command (the flood relay line names both words)
    bad = r.summary()
    if args.json:
        with open(args.json, "w") as fh:
            json.dump(r.results, fh, indent=1)
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
