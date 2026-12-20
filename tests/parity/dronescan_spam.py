#!/usr/bin/env python3
"""A transcription of GNUWorld's spam scoring (mod.dronescan/dronescan.cc, /Users/erik/Code/gnuworld ad5b36fc) for
the golden test of RustWorld's port (crates/mod-dronescan/src/spam/tests/golden.rs).

Transcribed, line by line, from:
- processSpamText      dronescan.cc 2975-3032
- scoreEvent           dronescan.cc 2826-2860
- processRepeatEvent   dronescan.cc 2869-2921
- buildScoringKey      dronescan.cc 3040-3050
- evaluateSpamRules    dronescan.cc 3078-3183 (fireRuleActions reduced to recording the fire)

Patterns are Python's `re.search` (the scenario's patterns are plain words), the numeric of an actor is its session
number, and an actor's IP its address text. Run it to print the expected fires, one per line:
`<t> <rule> <nick> <channel or -> "<trigger text>"`.
"""

import re
from collections import deque

CHAN_PRIV, PRIVMSG, CHAN_NOT, PART, QUIT, CTCP_CHAN = 1, 2, 4, 8, 16, 128
# A step's source: a channel PRIVMSG, a PRIVMSG to the bot, a channel NOTICE, a part reason, a quit reason (one step
# per monitored channel, as handleClientExit calls processSpamText, dc:521-531), a channel CTCP (its text already the
# first \1 run, msg_P.cc 245-265).
BITS = dict(chan=CHAN_PRIV, priv=PRIVMSG, notice=CHAN_NOT, part=PART, quit=QUIT, ctcp=CTCP_CHAN)

# The scenario's graph: events (id order), rules (id order), links (rule, event, points_override or -1), the
# monitored channels and the rules' channel lists.
EVENTS = {
    1: dict(type="TEXT", param="buy", target=CHAN_PRIV | PRIVMSG, points=4, expiry=30, max_occ=3, enabled=True),
    2: dict(type="TEXT", param="cheap", target=CHAN_PRIV, points=3, expiry=20, max_occ=-1, enabled=True),
    3: dict(type="TEXT_REPEAT", target=CHAN_PRIV, points=5, expiry=15, min_count=3, crossuser=True,
            case_sensitive=False, excl=None, max_occ=-1, enabled=True),
    4: dict(type="TEXT_REPEAT", target=CHAN_PRIV | PRIVMSG, points=6, expiry=10, min_count=2, crossuser=False,
            case_sensitive=True, excl="^ok$", max_occ=2, enabled=True),
    5: dict(type="TEXT", param=r"spam\.example", target=CHAN_NOT | PART | QUIT | CTCP_CHAN, points=6, expiry=60,
            max_occ=-1, enabled=True),
}
RULES = {
    1: dict(name="pills", threshold=10, allchans=True, per="CLIENT", glob=False, enabled=True),
    2: dict(name="flood", threshold=10, allchans=True, per="IP", glob=False, enabled=True),
    3: dict(name="global", threshold=12, allchans=False, per="CLIENT", glob=True, enabled=True),
    4: dict(name="leave", threshold=12, allchans=True, per="IP", glob=False, enabled=True),
}
LINKS = [(1, 1, -1), (1, 2, -1), (2, 3, -1), (2, 4, -1), (3, 1, 2), (3, 2, -1), (3, 4, -1), (4, 5, -1)]
MONITORED = {"#spam", "#two"}
RULE_CHANNELS = {2: ["#TWO"], 3: ["#spam"]}

# The scenario: (t, session, nick, ip, channel or None, text, source).
STEPS = [
    (0, 1, "a", "10.0.0.1", "#spam", "buy now", "chan"),
    (1, 1, "a", "10.0.0.1", "#spam", "cheap buy", "chan"),
    (2, 2, "b", "10.0.0.1", "#spam", "hello all", "chan"),
    (3, 3, "c", "10.0.0.2", "#spam", "HELLO ALL", "chan"),
    (4, 4, "d", "10.0.0.3", "#spam", "hello all", "chan"),
    (5, 1, "a", "10.0.0.1", "#two", "buy", "chan"),
    (6, 1, "a", "10.0.0.1", "#two", "buy buy", "chan"),
    (7, 2, "b", "10.0.0.1", None, "same", "priv"),
    (9, 2, "b", "10.0.0.1", None, "same", "priv"),
    (10, 5, "e", "10.0.0.5", "#spam", "ok", "chan"),
    (11, 5, "e", "10.0.0.5", "#spam", "ok", "chan"),
    (12, 1, "a", "10.0.0.1", "#spam", "buy", "chan"),
    (20, 1, "a", "10.0.0.1", "#spam", "buy", "chan"),
    (31, 1, "a", "10.0.0.1", "#spam", "cheap", "chan"),
    (32, 6, "f", "10.0.0.6", "#other", "buy", "chan"),
    (33, 6, "f", "10.0.0.6", "#other", "buy", "chan"),
    (34, 6, "f", "10.0.0.6", "#spam", "cheap", "chan"),
    (40, 3, "c", "10.0.0.2", "#two", "x y", "chan"),
    (45, 3, "c", "10.0.0.2", "#two", "x y", "chan"),
    (56, 3, "c", "10.0.0.2", "#two", "x y", "chan"),
    (57, 4, "d", "10.0.0.3", "#spam", "hello all", "chan"),
    (60, 7, "g", "10.0.0.9", "#spam", "free coins", "chan"),
    (61, 8, "h", "10.0.0.9", "#spam", "FREE COINS", "chan"),
    (62, 9, "i", "10.0.0.9", "#spam", "free coins", "chan"),
    (63, 8, "h", "10.0.0.9", "#spam", "free coins", "chan"),
    (70, 10, "j", "10.0.0.10", "#spam", "see spam.example", "part"),
    (71, 10, "j", "10.0.0.10", "#spam", "spam.example!", "notice"),
    (72, 11, "k", "10.0.0.11", "#spam", "ACTION visits spam.example", "ctcp"),
    (73, 11, "k", "10.0.0.11", "#spam", "bye from spam.example", "quit"),
    (73, 11, "k", "10.0.0.11", "#two", "bye from spam.example", "quit"),
    (74, 12, "l", "10.0.0.12", None, "spam.example", "priv"),
]

event_rules = {e: sorted(r for (r, ev, _) in LINKS if ev == e) for e in EVENTS}
rule_events = {r: sorted(((ev, po) for (rr, ev, po) in LINKS if rr == r)) for r in RULES}
scores = {}   # key -> event id -> [deque of ts, last_text, last_ts]
repeats = {}  # key -> deque of (ts, actor)
fires = []


def key_of(rule_id, actor, channel):
    rule = RULES[rule_id]
    unit = actor["ip"] if rule["per"] == "IP" else str(actor["numeric"])
    key = str(rule_id) + "."
    if not rule["glob"]:
        key += ("privmsg" if channel is None else channel.lower()) + "."
    return key + unit


def score_event(ev_id, actor, channel, now, text):
    ev = EVENTS[ev_id]
    for rule_id in event_rules[ev_id]:
        if not RULES[rule_id]["enabled"]:
            continue
        s = scores.setdefault(key_of(rule_id, actor, channel), {}).setdefault(ev_id, [deque(), "", 0])
        while s[0] and now - s[0][0] >= ev["expiry"]:
            s[0].popleft()
        if ev["max_occ"] < 0 or len(s[0]) < ev["max_occ"]:
            s[0].append(now)
        s[1], s[2] = text, now


def process_repeat(ev_id, actor, text, channel, now, to_eval):
    ev = EVENTS[ev_id]
    if ev["excl"] is not None and re.search(ev["excl"], text, 0 if ev["case_sensitive"] else re.I):
        return
    cmp = text if ev["case_sensitive"] else text.lower()
    scope = "privmsg" if channel is None else channel.lower()
    key = (ev_id, scope, None if ev["crossuser"] else actor["numeric"], cmp)
    e = repeats.setdefault(key, deque())
    while e and now - e[0][0] >= ev["expiry"]:
        e.popleft()
    e.append((now, actor))
    if len(e) < ev["min_count"]:
        return
    if ev["crossuser"]:
        parts = {}
        for (_, a) in e:
            parts[a["numeric"]] = a
        for n in sorted(parts):
            score_event(ev_id, parts[n], channel, now, text)
            to_eval[n] = parts[n]
    else:
        score_event(ev_id, actor, channel, now, text)


def evaluate(actor, channel, now):
    if channel is not None and channel.lower() not in MONITORED:
        return
    for rule_id in sorted(RULES):
        rule = RULES[rule_id]
        if not rule["enabled"]:
            continue
        if channel is not None:
            listed = any(c.lower() == channel.lower() for c in RULE_CHANNELS.get(rule_id, []))
            if rule["allchans"] and listed:
                continue
            if not rule["allchans"] and not listed:
                continue
        key = key_of(rule_id, actor, channel)
        total, trigger, trigger_ts = 0, "", 0
        for (ev_id, po) in rule_events[rule_id]:
            s = scores.get(key, {}).get(ev_id)
            if s is None:
                continue
            count = 0
            for t in reversed(s[0]):
                if now - t >= EVENTS[ev_id]["expiry"]:
                    break
                count += 1
            if count == 0:
                continue
            total += count * (po if po >= 0 else EVENTS[ev_id]["points"])
            if s[2] >= trigger_ts:
                trigger_ts, trigger = s[2], s[1]
        if total >= rule["threshold"]:
            fires.append((now, rule["name"], actor["nick"], channel or "-", trigger))
            for (ev_id, _) in rule_events[rule_id]:
                scores.get(key, {}).pop(ev_id, None)


def process_text(now, session, nick, ip, channel, text, source):
    actor = dict(numeric=session, nick=nick, ip=ip)
    target = BITS[source]
    to_eval = {session: actor}
    for ev_id in sorted(EVENTS):
        ev = EVENTS[ev_id]
        if not ev["enabled"] or not (ev["target"] & target):
            continue
        if ev["type"] == "TEXT_REPEAT":
            process_repeat(ev_id, actor, text, channel, now, to_eval)
            continue
        if re.search(ev["param"], text):
            score_event(ev_id, actor, channel, now, text)
    for n in sorted(to_eval):
        evaluate(to_eval[n], channel, now)


for step in STEPS:
    process_text(*step)
for (t, rule, nick, chan, text) in fires:
    print(f'{t} {rule} {nick} {chan} "{text}"')
