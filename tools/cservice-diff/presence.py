"""The phase 5 presence stage of the differential run (`diff.py --presence-only`, README.md "Stage 5").

Phase 5 puts X and X2 into channels, so the two services cannot both run while a scenario is played: both would enforce
the same channel (a NOOP deop sent twice, two auto-ops, two replies to a mode change). The stage therefore plays **one
service at a time**, as the login and read stages do for the users, and goes further: while one half runs the other service
is stopped (GNUWorld's container stopped, X2's daemon killed), so the mesh holds only the service under test.

A half is: stop the other service; (re)start this one on its database copy (GNUWorld through `docker compose` with an
override that mounts the stage's own `cservice.conf` copy, X2 as a `rustworld run` child of the stage); wait for its burst
(`Channel join complete`, X in `#pr-deopx`); run every scenario with plain clients; stop it. After the last half both
services are started again as they were (GNUWorld from the run's own compose file, X2 on its normal module config).

The scenarios (`scenarios()`) are lists of steps; each step is sent by one plain client and what every client of the
scenario received afterwards (channel events: JOIN, PART, KICK, MODE, TOPIC, INVITE, NOTICE and the numerics of NAMES, MODE,
TOPIC and the errors) is compared between the halves. A scenario also compares the relay-channel lines, the `adminlog` and
`channellog` rows its users and channels wrote and the AUTOJOIN flag of its channels. The expected differences (`RULES`)
carry the tag of their row in specs/cservice-deviations.md.

Config the stage needs (README.md): X2's module config in `--rw-dir` (the stage appends to it for the idle half), the
GNUWorld `cservice.conf` copies in `--gw-cfg-dir` (`etc-main`: `update_interval = 5`, so a flag changed in the database
reaches GNUWorld in seconds; `etc-idle`: also `cache_interval = 20`, `part_idle_chan = 45`).
"""
import os
import re
import signal
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))  # python3 -I does not add the script's directory

import diff
import seedgen
from diff import GW, RW, LoginStage, psql, psql_rows, DB_A, DB_B, PORTS, Client

HOME = os.path.expanduser("~")
CS_DIR = f"{HOME}/.config/ircu3/irc-up-cs"
DB = {GW: DB_A, RW: DB_B}
NICK = {GW: GW, RW: RW}
AUTOJOIN = 0x200000

# ---------------------------------------------------------------------------------------------------------------
# Control of the two services


def read_env(path):
    env = {}
    for line in open(path):
        line = line.strip()
        if line and not line.startswith("#") and "=" in line:
            k, v = line.split("=", 1)
            env[k] = v
    return env


class Bots:
    """Starts and stops GNUWorld (a container) and X2 (a daemon of this stage's own)."""

    def __init__(self, args):
        self.args = args
        self.env = dict(os.environ, DOCKER_CONTEXT=diff.DOCKER_CONTEXT)
        self.env.update(read_env(f"{CS_DIR}/artifacts/irc-up/gateway/gnuworld.env"))
        # compose.yml's default image is the stock build: with NEW_IRCU_FEATURES on (the env file says so) use the image built with it
        # (gnuworld-up.sh's choice; GW_IMAGE in the environment wins).
        if "GW_IMAGE" not in self.env and self.env.get("GNUWORLD_NEW_IRCU_FEATURES") == "1":
            self.env["GW_IMAGE"] = "ircu3-gw/gnuworld:master-dc3d0d43-nif1"
        self.rw_dir = os.path.abspath(args.rw_dir)
        self.pid = None
        self.base_cfg = None

    # GNUWorld ---------------------------------------------------------------------------------------------------

    def _compose(self, cfg, *more):
        cmd = ["docker", "compose", "-p", "ircu3-csdiff", "-f", f"{CS_DIR}/compose.yml"]
        env = dict(self.env)
        if cfg:  # an override that mounts the stage's cservice.conf copy ("main" or "idle")
            cmd += ["-f", f"{self.args.gw_cfg_dir}/override.yml"]
            env["GWCFG"] = cfg
        cmd += ["--env-file", f"{CS_DIR}/artifacts/irc-up/gateway/gnuworld.env", *more]
        r = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=180)
        if r.returncode != 0:
            raise RuntimeError(f"docker compose {more}: {r.stderr.strip()}")

    def gw_stop(self):
        subprocess.run(["docker", "--context", diff.DOCKER_CONTEXT, "stop", diff.GW_CONTAINER], capture_output=True, timeout=120)

    def gw_start(self, cfg):
        """A fresh container on the stage's config copy (cfg "main" or "idle"), or on the run's own (cfg None)."""
        self._compose(cfg, "up", "-d", "--no-deps", "--force-recreate", "gnuworld")

    # X2 ---------------------------------------------------------------------------------------------------------

    def _cfg_path(self):
        return f"{self.rw_dir}/modules/cservice.toml"

    def x2_config(self, extra):
        """Writes X2's module config: the file as it was found plus the extra top-level lines (before `[core]`)."""
        if self.base_cfg is None:
            self.base_cfg = open(self._cfg_path()).read()
        text = self.base_cfg
        if extra:
            i = text.find("[core]")
            text = text[:i] + "".join(f"{l}\n" for l in extra) + "\n" + text[i:]
        with open(self._cfg_path(), "w") as fh:
            fh.write(text)

    def x2_stop(self):
        pidf = f"{self.rw_dir}/x2.pid"
        if self.pid is None and os.path.exists(pidf):
            self.pid = int(open(pidf).read().strip() or 0) or None
        if self.pid:
            try:
                os.kill(self.pid, signal.SIGTERM)
                for _ in range(60):
                    time.sleep(0.5)
                    os.kill(self.pid, 0)
            except ProcessLookupError:
                pass
            self.pid = None

    def x2_start(self):
        log = open(f"{self.rw_dir}/run.log", "ab")
        self.log_mark = os.path.getsize(f"{self.rw_dir}/run.log")
        p = subprocess.Popen([self.args.rw_bin, "run", "--config", "rustworld.toml"], cwd=self.rw_dir, stdout=log, stderr=log,
                             stdin=subprocess.DEVNULL, start_new_session=True)
        self.pid = p.pid
        with open(f"{self.rw_dir}/x2.pid", "w") as fh:
            fh.write(str(p.pid))

    def x2_log(self):
        with open(f"{self.rw_dir}/run.log", "rb") as fh:
            fh.seek(self.log_mark)
            return fh.read().decode("utf-8", "replace")

    def burst_done(self, svc):
        if svc == RW:
            return "Channel join complete" in self.x2_log()
        r = subprocess.run(["docker", "--context", diff.DOCKER_CONTEXT, "logs", diff.GW_CONTAINER], capture_output=True, text=True)
        return "Channel join complete" in (r.stdout + r.stderr)


# ---------------------------------------------------------------------------------------------------------------
# What a client saw: the channel events

EVENT_NUMERICS = {"324", "329", "331", "332", "333", "341", "353", "366", "401", "403", "404", "441", "442", "443", "461",
                  "467", "471", "472", "473", "474", "475", "476", "477", "478", "482", "322", "323"}
LINE = re.compile(r"^:(?P<src>[^ ]+) (?P<cmd>[A-Za-z]+|\d{3}) (?P<rest>.*)$")


def event_of(line):
    """The normalised form of a line a client got, or None for what the stage does not compare (registration, PING, ...)."""
    m = LINE.match(line)
    if not m:
        return None
    src, cmd, rest = m.group("src"), m.group("cmd"), m.group("rest")
    if cmd.isdigit():
        if cmd not in EVENT_NUMERICS:
            return None
        src = "<server>"  # the server of the port the client is on
    elif cmd not in ("JOIN", "PART", "KICK", "MODE", "TOPIC", "INVITE", "NOTICE", "PRIVMSG"):
        return None
    if cmd == "NOTICE" and rest.startswith("* "):
        return None  # a server notice to an operator (its server is whichever the client is on)
    src = src.split("!", 1)[0] if cmd.isdigit() is False else src
    if cmd in ("MODE",) and not rest.split(" ", 1)[0].startswith(("#", "&")):
        return None  # a user mode
    return f"{src} {cmd} {rest}"


class Ts:
    """329 / 333 / 322 timestamps: the channel's own `channel_ts` and `registered_ts` and the current time are named."""

    def __init__(self, db):
        self.chan = {}
        for name, cts, rts in psql_rows(db, "SELECT name, channel_ts, COALESCE(registered_ts, 0) FROM channels;"):
            self.chan[name.lower()] = (int(cts), int(rts))

    def name(self, chan, ts):
        ts = int(ts)
        cts, rts = self.chan.get(chan.lower(), (None, None))
        now = time.time()
        if ts == cts:
            return "<channel_ts>"
        if ts == rts:
            return "<registered_ts>"
        if abs(ts - now) < 3600:
            return "<recent>"
        return str(ts)


def mask_ts(text, ts):
    m = re.match(r"^(\S+ 329 \S+ )(\S+) (\d+)$", text)
    if m:
        return f"{m.group(1)}{m.group(2)} {ts.name(m.group(2), m.group(3))}"
    m = re.match(r"^(\S+ 333 \S+ )(\S+) (\S+) (\d+)$", text)
    if m:
        return f"{m.group(1)}{m.group(2)} {m.group(3)} <time>"
    return text


def sort_names(text):
    """353: the members of the channel in the order the server lists them are not compared: sorted."""
    m = re.match(r"^(\S+ 353 \S+ \S+ \S+ :)(.*)$", text)
    if m:
        return m.group(1) + " ".join(sorted(m.group(2).split()))
    return text


# ---------------------------------------------------------------------------------------------------------------
# Expected differences. Each rule gets the two lists of "<label>: <line>" of a step and returns the pair rewritten
# (None when it changes nothing).

MODE_LINE = re.compile(r"^(\S+): (\S+) MODE (\S+) ([+-][A-Za-z+-]+)(?: (.*))?$")


def atoms(lines):
    """Every MODE line of a list split into its single changes `label: src MODE #c -o nick`; other lines kept."""
    out = []
    for l in lines:
        m = MODE_LINE.match(l)
        if not m or not m.group(5) and not re.search(r"[ovbklL]", m.group(4)):
            out.append(l)
            continue
        lab, src, chan, letters, args = m.groups()
        args = (args or "").split()
        sign = "+"
        for ch in letters:
            if ch in "+-":
                sign = ch
                continue
            arg = [args.pop(0)] if ch in "ovbk" or (ch in "lL" and sign == "+") else []
            out.append(f"{lab}: {src} MODE {chan} {sign}{ch}" + (" " + arg[0] if arg else ""))
    return out


def rule_t11(g, r):
    """T11: the order (and so the grouping) of the deop and op changes of a burst or an enforcement: GNUWorld's one
    `OnChannelModeO` with all of a burst's ops against X2's `MemberStatus` per member in session order."""
    if not any(" MODE " in l for l in g + r):
        return None
    ag, ar = atoms(g), atoms(r)
    if ag == g and ar == r:
        return None
    if sorted(ag) == sorted(ar) and (ag != ar or len(g) != len(r) or g != r):
        # the lines themselves are the same changes; only their order or grouping differs
        return (sorted(ag), sorted(ar))
    return None


def rule_t13(g, r):
    """T13: a registered channel X does not join keeps its own TS under X2 (a server `+R` without a TS, until G2); the
    network's channel under GNUWorld gets the registration TS (`channel_ts`) through `Mode(+R, TS)`."""
    pat = re.compile(r"^(\S+: \S+ 329 \S+ \S+ )<(\w+)>$")
    ng, nr, hit = list(g), list(r), False
    for i, (a, b) in enumerate(zip(g, r)):
        ma, mb = pat.match(a), pat.match(b)
        if ma and mb and ma.group(1) == mb.group(1) and ma.group(2) != mb.group(2) and (ma.group(2), mb.group(2)) == ("channel_ts", "recent"):
            ng[i] = nr[i] = ma.group(1) + "<ts: T13>"
            hit = True
    return (ng, nr) if hit and len(g) == len(r) else None


def rule_b2_topic(g, r):
    """B2 (extended): GNUWorld's text to a channel (its topics) ends in a byte X2 does not send (a space as the client shows it)."""
    pat = re.compile(r"^(\S+: (?:\S+ (?:332|322) .*|\S+ TOPIC .*?))[\x00 ]$")
    ng = [pat.sub(r"\1", l) for l in g]
    return (ng, r) if ng != g else None


FLOATLIM_CHANNELS = ("#pr-fl", "#rd-main")


def rule_p9_floatlim(g, r):
    """The floating limit (`updateLimits`, `+l <users + offset>`) is phase 9 (ledger Notes): GNUWorld's FLOATLIM channels
    show `+l <n>` where X2 shows none."""
    out = []
    for l in g:
        m = re.match(r"^(\S+: \S+ 324 \S+ (#\S+) \+)([A-Za-z]*)l([A-Za-z]*) \d+$", l)
        if m and m.group(2).lower() in FLOATLIM_CHANNELS:
            l = f"{m.group(1)}{m.group(3)}{m.group(4)}"
        out.append(l)
    return (out, r) if out != g else None


def rule_f1_topic(g, r):
    """T38 (was finding F1; kept, agreed 2026-12-25): GNUWorld's `BurstChannels` calls `doTheRightThing` with the channel looked up before
    X's own join, a null for a channel that did not exist, so it does nothing and the auto-topic waits for the first client's
    join; X2 sets it at its burst. Every topic line (331-333, TOPIC, LIST's text) is left out of both sides."""
    pat = re.compile(r"^\S+: (?:\S+ (?:331|332|333) |\S+ TOPIC |\S+ 322 \S+ #\S+ \d+ :)")
    ng = [re.sub(r"(322 \S+ #\S+ \d+ :).*$", r"\1", l) if re.match(r"^\S+: \S+ 322 ", l) else l for l in g if not re.match(r"^\S+: (?:\S+ (?:331|332|333) |\S+ TOPIC )", l)]
    nr = [re.sub(r"(322 \S+ #\S+ \d+ :).*$", r"\1", l) if re.match(r"^\S+: \S+ 322 ", l) else l for l in r if not re.match(r"^\S+: (?:\S+ (?:331|332|333) |\S+ TOPIC )", l)]
    return (ng, nr) if (ng != g or nr != r) else None


def rule_t11_notices(g, r):
    """T11 (consequence): X2 handles each member of one MODE alone, so the setter is told once per member where GNUWorld
    tells once for the whole change: identical consecutive NOTICE lines of X2 are one."""
    out, seen = [], set()
    for l in r:
        if re.search(r" NOTICE \S+ :The (NOOP|STRICTOP) flag is set on ", l):
            if l in seen:
                continue
            seen.add(l)
        out.append(l)
    return (g, out) if out != r else None


def rule_ord(g, r):
    """ORD (harness): a service's reply notice and its acts (INVITE, MODE) reach a client over different paths (GNUWorld over
    the gateway, X2 over its mesh link), so the same lines may arrive in another order: compared as multisets per client."""
    if g != r and sorted(g) == sorted(r):
        return (sorted(g), sorted(r))
    return None


def rule_f3_reop_source(g, r):
    """T39 (was finding F3; kept, agreed 2026-12-25): X deopped by an operator. GNUWorld's `xClient::Op(chan, me)` is refused (X has no op), so its reop is
    the reop pass's, up to `connection_check_frequency` later and from the server (`*.testnet`); X2 ops itself at once with
    X as the source. The scenario waits for both; the two sources are compared as one."""
    pat = re.compile(r"^(\S+: )(?:\*\.testnet|X) (MODE #\S+ \+o X)$")
    ng = [pat.sub(r"\1<X or its server> \2", l) for l in g]
    nr = [pat.sub(r"\1<X or its server> \2", l) for l in r]
    return (ng, nr) if (ng != g or nr != r) else None


RULES = [("B2", rule_b2_topic), ("T11", rule_t11_notices), ("P9", rule_p9_floatlim), ("T11", rule_t11), ("T13", rule_t13), ("ORD", rule_ord), ("T39", rule_f3_reop_source), ("T38", rule_f1_topic)]

# The scenarios' own tags, from `Scn.expect`-like callbacks, are added where a difference is understood (see run()).


class Pn:
    """A presence scenario. clients: {label: user, or (user, {options}), or None (a client that does not log in)}; steps: a list
    of (label, kind, argument): kind is login, say (a line to the service), irc (a raw line; `<<label>>` is that client's nick),
    sql (a statement run on the half's database, label `*`), wait (seconds), snap (NAMES, MODE and TOPIC of the channels) or quit."""

    def __init__(self, name, clients, steps, chans=(), users=None, group="presence", only=None, wait_after=0.0):
        self.name, self.clients, self.steps, self.chans = name, clients, steps, list(chans)
        self.group, self.only, self.wait_after = group, only, wait_after
        self.merge = False
        self.segments = False
        self.rules, self.rules_db = [], []  # tagged rules (like RULES) for this scenario's events, and for its database rows
        self.users = users if users is not None else [x for x in ((u[0] if isinstance(u, tuple) else u) for u in clients.values()) if x]


# ---------------------------------------------------------------------------------------------------------------
# The stage


class PSide(diff.Side):
    """The mesh's nick length is 12: nick and ident carry a two-digit code of the label."""

    def __init__(self, *a):
        super().__init__(*a)
        self.codes = {}

    def code(self, label):
        return self.codes.setdefault(label, f"{len(self.codes):02d}")

    def nick_of(self, label):
        return f"lg{self.run}{self.sid:02d}{self.code(label)}{self.suffix}"

    def ident_of(self, label):
        return f"i{self.run}{self.sid:02d}{self.code(label)}"[:10]

    def norm(self, text):
        return re.sub(r"\bi[0-9a-f]{4}\d{4}\b", "<ident>", super().norm(text))


def pw(user):
    return "temPass2020@" if user == "Admin" else seedgen.password_of(user)


class PresenceStage(LoginStage):
    def __init__(self, args, runner):
        super().__init__(args, runner)
        self.bots = Bots(args)
        self.halves = {GW: {}, RW: {}}  # service -> scenario name -> what it did
        self.sid = 0
        self.obs = None

    # -- the services ------------------------------------------------------------------------------------------

    def probe_client(self, label="p"):
        return self.runner.new_client(label=label)

    def warm_x2(self):
        """ircu3 holds the first message per origin to a service for 2 s: one message from each client port."""
        cs = []
        for i, port in enumerate(PORTS):
            c = Client(f"wu{int(time.time()) % 10000:04d}{i}", f"iw{i}", port)
            c.send(f"PRIVMSG {RW} :SHOWIGNORE")
            cs.append(c)
        time.sleep(3.5)
        for c in cs:
            c.quit()

    def ready(self, svc):
        """Waits for the service's burst: its log line, then X in the channel `#pr-deopx` as a plain client sees it."""
        end = time.time() + 90
        while not self.bots.burst_done(svc):
            if time.time() > end:
                raise RuntimeError(f"{svc}: no burst after 90 s")
            time.sleep(1)
        p = self.probe_client("r")
        ok = False
        while time.time() < end:
            m = p.mark()
            p.send("LIST #pr-deopx")  # the service is +i: NAMES does not show it to a plain client outside
            if p.wait(lambda l: re.search(r" 322 \S+ #pr-deopx [1-9]", l), 2.0, m):
                ok = True
                break
            time.sleep(1)
        p.quit()
        if not ok:
            raise RuntimeError(f"{svc} is not in #pr-deopx after the burst")
        if svc == RW:
            self.warm_x2()
        time.sleep(6)  # login_delay is 5 s on both

    def only(self, svc, gw_cfg="main", x2_extra=()):
        """Stops the other service and (re)starts `svc`."""
        other = RW if svc == GW else GW
        if other == GW:
            self.bots.gw_stop()
        else:
            self.bots.x2_stop()
        if svc == GW:
            self.bots.gw_start(gw_cfg)
        else:
            self.bots.x2_config(list(x2_extra))
            self.bots.x2_start()
        time.sleep(3)
        self.ready(svc)

    # -- one step ----------------------------------------------------------------------------------------------

    def settle(self, side, marks, t0, quiet=None):
        a = self.args
        quiet = quiet or a.quiet
        time.sleep(a.min_wait)
        while time.time() < t0 + a.max_wait:
            newest = max([t0 + a.min_wait] + [ts for lab, c in side.clients.items() for ts, _ in c.since(marks.get(lab, 0))])
            if time.time() - newest >= quiet:
                break
            time.sleep(0.05)

    def events(self, side, marks, ts):
        out = []
        for label, c in side.clients.items():
            for _, line in c.since(marks.get(label, 0)):
                e = event_of(line)
                if e is None:
                    continue
                e = sort_names(mask_ts(side.norm(e), ts))
                out.append(f"{label}: {e}")
        return out

    def step(self, sc, side, n, st, ts):
        label, kind = st[0], st[1]
        arg = st[2] if len(st) > 2 else None
        opts = sc.clients.get(label)
        copts = opts[1] if isinstance(opts, tuple) else {}
        user = opts[0] if isinstance(opts, tuple) else opts
        if kind not in ("sql", "wait") and label not in side.clients:
            side.client(label, copts)
        marks = {l: c.mark() for l, c in side.clients.items()}
        t0 = time.time()
        svc = side.svc
        def sub(t):
            t = t.replace("<<svc>>", NICK[svc])
            t = re.sub(r"<<id:(\w+)>>", lambda m: side.ident_of(m.group(1)), t)
            return re.sub(r"<<(\w+)>>", lambda m: (side.clients[m.group(1)].nick if m.group(1) in side.clients else "nobodyhere"), t)
        shown = ""
        if kind == "connect":
            shown = "connects"
        elif kind == "login":
            side.clients[label].send(f"PRIVMSG {diff.TARGET[svc]} :LOGIN {user} {pw(user)}")
            shown = f"LOGIN {user}"
        elif kind == "say":
            text = sub(arg)
            side.clients[label].send(f"PRIVMSG {NICK[svc]} :{text}")
            shown = text
        elif kind == "irc":
            line = sub(arg)
            side.clients[label].send(line)
            shown = f"irc {line}"
        elif kind == "snap":
            for ch in arg.split():
                for cmd in ("NAMES", "MODE", "TOPIC"):
                    side.clients[label].send(f"{cmd} {ch}")
            shown = f"snap {arg}"
        elif kind == "sql":
            psql(DB[svc], arg)
            shown = f"sql {arg[:60]}"
        elif kind == "wait":
            time.sleep(float(arg))
            shown = f"wait {arg}"
        elif kind == "quit":
            side.clients[label].quit()
            time.sleep(1.0)
            shown = "quits"
        else:
            raise ValueError(kind)
        self.settle(side, marks, t0, quiet=(self.args.quiet + 1.6) if kind == "login" else ((self.args.quiet + 0.6) if kind == "sql" else None))
        name = f"{n}. {label}: {shown}"
        return name, self.events(side, marks, ts)

    def play(self, sc, svc):
        self.sid += 1
        side = PSide(svc, self.runner.run_id, self.sid, self.runner)
        ts = Ts(DB[svc])
        since = int(time.time()) - 2
        mark_obs = self.obs.mark()
        steps = []
        try:
            for n, st in enumerate(sc.steps, 1):
                steps.append(self.step(sc, side, n, st, ts))
            time.sleep(self.args.quiet + 0.8)
            relay = self.relay_lines(self.obs, mark_obs, side)
        finally:
            for c in side.clients.values():
                c.quit()
            time.sleep(1.0)
        return {"steps": steps, "relay": [f"{k} {t}" for _, k, t in relay], "relay_raw": relay, "db": self.db_rows(DB[svc], side, sc, since)}

    def db_rows(self, container, side, sc, since):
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
        if sc.chans:
            names = ", ".join("'" + c + "'" for c in sc.chans)
            out["channellog"] = [
                f"{r[0]}: event {r[1]} {side.norm(r[2])!r} ts={ts(r[3])}"
                for r in psql_rows(container, f"SELECT c.name, l.event, l.message, l.ts FROM channellog l "
                                              f"JOIN channels c ON c.id = l.channelid WHERE c.name IN ({names}) AND l.ts >= {since} "
                                              f"ORDER BY l.ts, l.event, l.message;")]
            out["channels"] = [f"{r[0]}: autojoin={'yes' if int(r[1]) & AUTOJOIN else 'no'} flags={int(r[1]):#x} description={r[2]!r}"
                               for r in psql_rows(container, f"SELECT name, flags, COALESCE(description, '') FROM channels WHERE name IN ({names}) ORDER BY name;")]
        return out

    # -- verdicts ----------------------------------------------------------------------------------------------

    def judge(self, kind, g, r, rules):
        """-> (verdict, tags, g, r): equal, equal after the tagged rules, or unexpected."""
        if g == r:
            return "same", [], g, r
        tags = []
        cg, cr = list(g), list(r)
        for tag, fn in rules:
            if cg == cr:
                break
            res = fn(cg, cr)
            if res:
                cg, cr = res
                tags.append(tag)
        if cg == cr:
            # a tag of a finding (F<n>) is an explained difference that no deviation row covers: it stays unexpected
            return ("unexpected" if any(t.startswith("F") for t in tags) else "expected"), tags, g, r
        return "unexpected", tags, g, r

    def rec(self, sc, step, kind, g, r, rules):
        verdict, tags, g, r = self.judge(kind, g, r, rules)
        res = {"case": sc.name, "step": step, "group": "presence", "kind": kind, "verdict": verdict, "tags": tags, "gw": g, "rw": r}
        self.results.append(res)
        mark = {"same": "SAME      ", "expected": "EXPECTED  ", "unexpected": "UNEXPECTED"}[verdict]
        tg = f" [{','.join(tags)}]" if tags else ""
        print(f"{mark} {sc.name}: {step} ({kind}){tg}  (X {len(g)}, X2 {len(r)})", flush=True)
        if verdict == "unexpected" or self.args.verbose:
            for l in g:
                print(f"      X : {l}")
            for l in r:
                print(f"      X2: {l}")

    def compare(self, sc):
        g, r = self.halves[GW].get(sc.name), self.halves[RW].get(sc.name)
        if g is None or r is None:
            return
        rules = list(sc.rules) + RULES
        if sc.merge:
            # the idle half: the services' timers run on their own clocks, so a PART may fall in another step: the whole
            # scenario's lines are compared, in order, with the snapshots' (which come last) left as they are
            ev = lambda h: [l for name, e in h["steps"] if ": snap " not in name for l in e if " PART " in l]
            self.rec(sc, "the idle PARTs of the whole scenario", "events", ev(g), ev(r), rules)
            snaps = lambda h: [l for name, e in h["steps"] if ": snap " in name for l in e]
            self.rec(sc, "the snapshots (first and last)", "events", snaps(g), snaps(r), rules)
        if sc.segments:
            # steps whose effects land in a later step on one service (GNUWorld's reop pass runs seconds later): compared per
            # segment, from after one snapshot through the next, the lines of a client in order
            seg_g, seg_r, first = [], [], None
            for (name, ge), (_, re_) in zip(g["steps"], r["steps"]):
                first = first or name
                seg_g += ge
                seg_r += re_
                if ": snap " in name:
                    key = lambda ls: sorted(ls, key=lambda l: l.split(":", 1)[0])
                    self.rec(sc, f"segment {first} ... {name}", "events", key(seg_g), key(seg_r), rules)
                    seg_g, seg_r, first = [], [], None
            continue_after = True
        else:
            continue_after = False
        for (name, ge), (_, re_) in ([] if sc.segments else zip(g["steps"], r["steps"])):
            if sc.merge or name.endswith(": connects") or (": wait " in name and not ge and not re_):
                continue
            self.rec(sc, name, "events", ge, re_, rules)
        if g["relay"] or r["relay"]:
            gl, rl = g["relay"], r["relay"]
            verdict_rules = [("B2", lambda a, b: ([x.rstrip("\x00 ") for x in a], b) if [x.rstrip("\x00 ") for x in a] != a else None)]
            self.rec(sc, "relay channel lines", "relay", gl, rl, verdict_rules + [("T11", lambda a, b: (sorted(a), sorted(b)) if sorted(a) == sorted(b) else None)])
        for table in ("adminlog", "channellog", "channels"):
            a, b = g["db"].get(table, []), r["db"].get(table, [])
            if a or b:
                self.rec(sc, f"rows of {table} written by the scenario", f"db:{table}", a, b, list(sc.rules_db))

    # -- the run -----------------------------------------------------------------------------------------------

    def run(self):
        import presence_scenarios
        scs = presence_scenarios.scenarios()
        only = self.args.only
        scs = [s for s in scs if not only or any(o in s.name for o in only)]
        halves = [("main", [s for s in scs if s.only is None]), ("idle", [s for s in scs if s.only == "idle"])]
        try:
            for mode, group in halves:
                if not group:
                    continue
                for svc in (GW, RW):
                    print(f"\n== {svc}'s half ({mode}) ==", flush=True)
                    self.only(svc, gw_cfg="main" if mode == "main" else "idle",
                              x2_extra=() if mode == "main" else ('cache_interval = "20s"', 'part_idle_chan = "45s"'))
                    self.obs = self.probe_client("o")
                    # the relay-channel observer joins after the burst scenario (see play_one)
                    for sc in group:
                        print(f"-- {sc.name}", flush=True)
                        self.halves[svc][sc.name] = self.play_one(sc, svc)
                    self.obs.quit()
                for sc in group:
                    self.compare(sc)
        finally:
            self.restore()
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
        print(f"\n== presence stage ==\ncompared: {sum(counts.values())}  same: {counts['same']}  expected difference: "
              f"{counts['expected']}  unexpected difference: {counts['unexpected']}  by tag: {by_tag}\nby kind: {by_kind}")
        return counts["unexpected"]

    def play_one(self, sc, svc):
        res = self.play(sc, svc)
        if sc.name == "burst":
            for ch in (diff.RELAY_GW, diff.RELAY_RW, diff.RELAY_PRIV_RW):
                self.obs.send(f"JOIN {ch}")
            time.sleep(2.0)
        return res

    def restore(self):
        """Both services as the run had them."""
        self.bots.x2_stop()
        self.bots.x2_config(())
        self.bots.gw_start(None)
        self.bots.x2_start()
