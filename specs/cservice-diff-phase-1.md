# mod.cservice differential run, phase 1

The first stage of the differential harness (`tools/cservice-diff/`), run on 2026-12-23 against the irc-up run
`irc-up-cs` (port base 34000, mesh image `ircu3:5f40bb69-test`): GNUWorld's X (master, image
`ircu3-gw/gnuworld:master-dc3d0d43-render2`, nick `X`, server `services.testnet`, database copy A) and RustWorld's X2
(branch `feat/cservice-diff-1`, from `feat/cservice-phase-1` at 7306f11, linked as `cs.testnet`, server id 1001, one
`cservice` module, database copy B). Both copies were loaded by `reseed.sh` with `tools/cservice-diff/seed.sql`
(GNUWorld's schema and data, the seed, and the accounts alice, bob and carol) just before the run.

## Link

RustWorld linked on the first start, with the slot's files unchanged: `ircu3 mesh backend started member=cs.testnet
id=1001`, `mesh linked`, the grant scopes, then `cservice database ready ... variables=13 languages=25
translations=4334 help=998 db_offset=1`. The config (in a scratch directory, not the repo) names the member and
the three hub peers from the slot's `service.toml`, `network_config` = the slot's `network.toml`, and one module
`cservice` with `nick = "X2"`, `umodes = "+dik"` (the slot's grant allows only `dik`: the module's default `+idk`
would not be granted), `relay_channel = "#csdiff-relay"` and `[core.database]` on copy B. `help=998` against 1003 rows
in copy A: five `SET MASSDEOPPRO` rows are duplicated in English and four more languages (the table has no unique
key); HELP for that topic is the same on both sides (see below).

## Result

Run of all 184 comparisons (the script's `--json` output is not kept; the command is below):

| Result | Count |
|---|---|
| same | 165 |
| expected difference | 16 |
| unexpected difference | 3 |

Latency was never a factor: the last reply of each side arrived within 0.02 s of the command, X2 as fast as X
(every case waits at least 1.2 s and then until both sides have been quiet for 1 s).

### By case group

| Group | Steps | Same | Expected | Unexpected |
|---|---|---|---|---|
| HELP with no topic | 1 | 1 | 0 | 0 |
| HELP, each topic of the English help table and each SET option with and without `SET` (`MOTD`, `OPERJOIN`, `OPERPART`, `QUOTE`, `SEARCH` and `SET KEYWORDS` included: P12) | 111 | 109 | 2 (P11) | 0 |
| HELP variants (case, extra spaces, extra words, `MODINFO invite`) | 6 | 6 | 0 | 0 |
| HELP unknown topics (`#cs-a`, `nosuchtopic`, `SET nosuchoption`, 300 characters, non-ASCII, `%s %n`, `*`, an SQL fragment) | 8 | 8 | 0 | 0 |
| SHOWCOMMANDS, plain (`#cs-a`, an unknown channel, a non-channel, two channels) | 5 | 0 | 5 (D19) | 0 |
| SHOWCOMMANDS as an IRC operator (`OPER admin admin-secret`) | 2 | 0 | 2 (D19) | 0 |
| SHOWIGNORE (empty list, with extra arguments) | 2 | 2 | 0 | 0 |
| Unknown command (with and without arguments) | 2 | 2 | 0 | 0 |
| Empty line (the empty string, a single space, a tab) | 3 | 3 | 0 | 0 |
| LOGIN, NEWPASS and SUSPENDME on the plain path (the `/msg X@server` refusal), any case | 5 | 5 | 0 | 0 |
| CTCP PING, ECHO, GENDER, PROBLEM?, PUSHER, SOUND, DCC, FLOOD, PAGE, USERINFO, TIME, an unknown one, an empty one | 14 | 14 | 0 | 0 |
| CTCP VERSION (and in lower case) | 2 | 0 | 2 (P4) | 0 |
| Commands of later phases and MOTD (`MOTD`, `ACCESS`, `VERIFY`, `INFO`, `STATUS`) | 5 | 0 | 5 (P5, D19) | 0 |
| Input flood (three variants), see below | 15 | 15 | 0 | 0 |
| Flood relay line | 3 | 0 | 0 | 3 |

(The empty string is refused by ircu with `412 No text to send`, so neither service saw it; the single space is
what X sees as the empty line and answers `Incomplete command`, on both sides.)

### Expected differences

Each is listed in `specs/cservice-deviations.md`; the rewrite the script applies before it calls a pair equal is in
`diff.py` (`RULES`).

- **D19** (7 SHOWCOMMANDS steps): X's level-0 line is `access chaninfo info help* lbanlist login motd* newpass
  showcommands showignore verify suspendme`; X2's has no `motd*`. The operator's second line (`Level Oper: `, empty)
  is the same.
- **P5 / D19** (5 steps): X answers, X2 says nothing (an unknown command): `MOTD` (the web-interface text),
  `ACCESS #cs-a` (`SYNTAX: ACCESS [channel] ...`), `VERIFY alice` (`I don't see alice anywhere`), `INFO #cs-a` and
  `STATUS #cs-a` (`Sorry, You must be logged in to use this command.`).
- **P4** (2 steps): VERSION is `... Channel Services II [Dec 18 2026 06:23:56] Release 2.0.0B1` on X and `[RustWorld
  0.1.0]` on X2.
- **P11** (2 steps, `HELP LANG` and `HELP SET LANG`): the language list holds `Fran\xe7ais`, stored as Latin-1 in the
  database copy. X sends the byte as it is, which the mesh's server shows as U+FFFD; X2 sends UTF-8. The same would
  show in any other Latin-1 text.

### Input flood

Three flooders in turn, each with its own ident (the mask `*!<ident>@172.22.0.1` is thus its own), each sending the
same line to X and to X2 as fast as it could: 12 x `HELP` (4 points each), 14 x `SHOWIGNORE` (3 points) and 12 x
`HELP LOGIN`. In each case:

- X and X2 answered every line before the limit with the same text and the same number of lines (24 lines of
  HELP before the refusal; 44 of SHOWIGNORE; 16 of HELP LOGIN) and refused once with `Flood me will you? I'm not
  going to listen to you anymore.`; the refusal comes at the same line on both sides.
- Afterwards the flooder got no answer to SHOWIGNORE or to CTCP VERSION from either, and none after reconnecting
  under the same ident (the mask is ignored, not the connection).
- SHOWIGNORE from a second client (another ident) listed the same masks on both sides, `*!<ident>@172.22.0.1 for 59
  minutes`, X2's list in the same order as X's.
- Expiry: not waited for (an hour; `cservice.cc` 619 `currentTime() + 3600`, X2's `expire_interval` 3600). Both
  lists count down the same way: a later SHOWIGNORE in the run showed `52 minutes` for an ignore set about 7
  minutes before, on both sides. The ignores stay in both X's until they expire; each flooder had its own ident, so no
  other case was affected.
- Not covered: the IP flood (150 points from one address within the window) and the output flood (20480 bytes): a
  fresh client resets the per-address counter on its first message (`hasFlooded`, `cservice.cc` 576-583), and no
  HELP text is large enough to reach 20480 bytes within the input limit.

### Unexpected differences

Resolved: U1 is a GNUWorld bug (a stray NUL on the wire); RustWorld does not copy it, recorded as B2 in
`specs/cservice-deviations.md` (fixed, awaiting the user). No unexplained difference remains.

**U1. The flood warning in the relay channel ends in a NUL byte on GNUWorld's side (3 steps, one per flood
variant).** The observer client joined `#coder-com` (GNUWorld's `relay_channel`) and `#csdiff-relay` (X2's).

```
X : :services.testnet NOTICE #coder-com :[X] MSG-FLOOD from <nick>!i2dd1f037@172.22.0.1 (HELP)<NUL>
X2: :services.testnet NOTICE #coder-com :[X] MSG-FLOOD from <nick>!i2dd1f037@172.22.0.1 (HELP)
```

(`<NUL>` reaches the client as a trailing space; `(SHOWIGNORE)` and `(HELP LOGIN)` show the same.) The words, the
client's name and the flood type are identical; only the trailing byte differs. GNUWorld's console shows the line it
sent as `[OUT]: Az O #coder-com :[X] MSG-FLOOD from ...@172.22.0.1 (HELP)\x00`, so the NUL is in GNUWorld's own P10
output (it is not added by the mesh; X2's line has none). The text is built at
`cservice.cc` 636 (`logAdminMessage("MSG-FLOOD from %s (%s)", ...)`) and 3181-3182 (`string("[") + nickName + "] "
+ buf`), sent by `xServer::serverNotice` (`src/server.cc` 3128, `sendText` 2281); I did not find where the NUL
enters, and did not change anything. It looks like a GNUWorld quirk with no effect beyond a stray character in the
relay line; not fixed in X2 (a NUL cannot be sent through the mesh). Whether to count it as a deviation is the
user's call.

Not an unexpected difference but worth knowing: `X2`'s relay line is `[X2] MSG-FLOOD ...` on the wire (the script
normalises `X2` to `X`), since the module names itself by its nick, as GNUWorld's `logAdminMessage` does
(`"[" + nickName + "] "`).

## Not covered in phase 1

- **A non-English user.** There is no way to set a language without a login: every unlogged client is in English
  (phase 1 has no accounts), and SET LANG needs LOGIN (phase 3). HELP in another language comes with the phase 3
  stage.
- A client logged in at some level; SHOWCOMMANDS per level (phase 4). The seed has the accounts and levels ready.
- The IP flood and the output flood (above).
- The flood ignore's expiry (an hour).

## Reproducing

```
~/.config/ircu3/irc-up-cs/reseed.sh <repo>/tools/cservice-diff/seed.sql
# RustWorld, linked as cs.testnet on copy B (see tools/cservice-diff/README.md), then:
python3 -I tools/cservice-diff/diff.py --json run.json
```

The run takes about 7 minutes (each case waits for both sides). The exit status is 1 while a difference is
unexpected (here U1).
