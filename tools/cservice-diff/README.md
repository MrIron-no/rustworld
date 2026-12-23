# cservice differential run

Sends the same commands to GNUWorld's `mod.cservice` (X, a P10 pseudo-user) and to RustWorld's (X2, a mesh
pseudo-user) on one irc-up mesh, and compares what each answers. Stage 1 covers phase 1: HELP, SHOWCOMMANDS,
SHOWIGNORE, the unknown command, the empty line, LOGIN on the plain path, CTCPs, and the input flood to the ignore.
Stage 2 (phase 2, `--sync`) changes rows in copy B the way the web does and checks that X2's cache sees each change,
relays web notices as X does, and compares the account flags X and X2 push (below). Each later phase adds its cases
to `diff.py`. The results of each run are in `specs/cservice-diff-phase-<n>.md`.

Python 3, standard library only (the sync stage also runs `docker --context colima-rekey exec ... psql`). Clients are plain IRC connections to 127.0.0.1 ports 34000-34004 (irc-up's port
base 34000 for this run), each with its own nick and ident.

## Setup

1. The run: irc-up with the P10 gateway, GNUWorld's X (nick `X`, server `services.testnet`) on database copy A, and a
   service member `cs.testnet` for RustWorld on copy B (the scripts of `~/.config/ircu3/irc-up-cs/`: `start.sh`).
2. Load the seed into both copies: `~/.config/ircu3/irc-up-cs/reseed.sh tools/cservice-diff/seed.sql` (an absolute
   path; it loads GNUWorld's schema, languages, translations, help and config data and the seed into copy A, then
   restores copy B from a dump of A, so the two are identical). The seed (`seed.sql`) adds `#cs-a` and `#cs-b` with
   levels for `Admin`, `alice`, `bob` and `carol`; `reseed.sh` sets the passwords of alice, bob and carol.
   GNUWorld writes to its copy as it runs, so reseed before each run.
3. Run RustWorld's X2 on copy B: a `rustworld` daemon linked as `cs.testnet` (the network config the run signed
   grants it `pseudo`, the nick `X2` and the umodes `dik`) with one `cservice` module: `nick = "X2"`,
   `umodes = "+dik"`, `relay_channel = "#csdiff-relay"` and `[core.database]` with copy B's URL. Restart it after
   every reseed (the reseed drops its connections).
4. Run the script: `python3 -I tools/cservice-diff/diff.py` (`--help` for the options; `--only <name or group>` to
   run some cases, `--no-flood` to skip the flood case, `-v` to print every reply, `--json FILE` to keep the results).
   The exit status is 1 when a reply differs unexpectedly.

## What it compares

Replies from X and X2 to the same client are normalised (X2 becomes X, `cs.testnet` becomes `services.testnet`,
`#csdiff-relay` becomes `#coder-com`, the client's nick becomes `<me>`) and compared line by line, kind
(NOTICE or PRIVMSG) included. A case ends when neither side has said anything for `--quiet` seconds (and not before
`--min-wait`), so the slower side is waited for; the latency of each side's last reply is printed.

A reply is one of:

- **SAME**;
- **EXPECTED**, with the tag of the deviation in `specs/cservice-deviations.md`: `D19` (no MOTD: `motd*` is left out
  of SHOWCOMMANDS, MOTD is an unknown command), `P4` (the VERSION text), `P5` (a command of a later phase is answered as
  an unknown command: X2 says nothing where X answers), `B2` (GNUWorld ends the flood warning of the relay channel in
  a NUL byte; X2 does not copy it);
- **UNEXPECTED**: a finding. It is printed with both replies and recorded in the phase's results file.

## Limits

- **Warm X2 up first.** In every run of phase 2 the first message to X2 after the daemon started (one from each of
  the five client ports) was answered about 2.0 to 2.4 s late (steady state 0.01 to 0.03 s), and some later replies in
  the first minutes of a run were as late; a late reply lands in the next case and shows as two unexpected differences.
  Send one message per port to X2 and wait before the first run (the phase 2 runs did, with a SHOWIGNORE from each port).

- Every client comes from the same address and each case uses a fresh client, so the flood limits of one case do not
  carry into the next; each case stays under 25 points.
- The flood case ignores one ident (`i<run><f><n>`), not the address, so the other cases go on being answered.
- No client logs in during phase 1, so every client is in English: HELP in another language needs LOGIN (phase 3) and
  a user with another `language_id`. SHOWCOMMANDS per level and the logged-in cases come in phases 3 and 4.
- An empty line cannot be sent: ircu answers `412 No text to send`. A single space is the empty line X sees
  (`Incomplete command`).
- The ignore lasts an hour; the script does not wait for it. To clear it, restart X2 and GNUWorld's X.

## Stage 2: the sync stage and the account flags (phase 2)

Run it after stage 1 (`--sync`), or alone (`--sync-only`):

```
python3 -I tools/cservice-diff/diff.py --sync --rw-log <X2's log file> --json run.json
```

It needs three things beyond stage 1:

1. **An X2 built with `cache-probe.patch`.** The module logs no cache change on its own (only the counts at load, name
   clashes, flag pushes and removed users with sessions), so a running X2's cache cannot be seen from outside. The
   patch adds one `INFO` line per `CacheChange` in `Cservice::on_changes`
   (`module::cservice::sync: CSDIFF-PROBE <Origin> <change>`); apply it to a scratch checkout or to the worktree and do
   not commit it: `git apply tools/cservice-diff/cache-probe.patch`, build, `git apply -R` afterwards. Run that daemon
   with its output in the file given to `--rw-log` (`[core.log] level = "debug"` is not needed: the line is `INFO`).
   Stage 1 uses the unpatched build (the patch changes nothing else).
2. **Database access** to both copies through `docker --context colima-rekey exec ircu3-csdiff-db-{a,b} psql -U cservice`
   (the module's user owns GNUWorld's tables and is a superuser in the run, so the module's own trigger install
   works; with a user that is not the owner the log says `NoPrivilege` and the triggers are installed with
   `docs/mod/cservice-triggers.sql` as the owner).
3. **The mesh's SASL accounts** (`alice`, `bob`, `carol` with `<name>-secret`, irc-up's policy backend) to log
   clients in: X2 has no LOGIN until phase 3, and both services bind a client that arrives with an account. The
   mesh's `/state` (hub1's admin API, `127.0.0.1:35500`, bearer token `--admin-token`, read only) shows the account,
   id and flags of each client. The stage reads `accounts.txt` (`--accounts-file`) for the passwords of X's LOGIN.

What it does, in order (each a PASS or a FAIL line, results also in the `--json` file):

- **Rows** (copy B only; the web writes as psql does): a user insert, update, rename; a level insert, update, delete; a
  ban insert, update, delete; a channel registered (insert with `registered_ts`), with a level and a ban, updated,
  purged (`registered_ts = 0`), registered again, deleted; a fingerprint, an IP restriction, a noreg, a whitelist
  entry and a G-line each inserted and deleted; a user deleted. Each step names the X2 log lines it must produce
  (`Notify <change>` for the reload of the notified row) and fails on any warning or error line.
- **Bulk**: 300 users inserted, updated and deleted each in one transaction (more than 200 keys at once run the
  reconcile instead of the keyed reload; the lines may say `Notify` or `Reconcile`).
- **Web notices**: the same notice inserted into both copies (plain, with `%s %n` and non-ASCII, 220 characters, and one
  dated 9 s ahead); the observer joins both relay channels and the texts X and X2 relay are compared; the row must be
  deleted from copy B.
- **Account flags** (compared as the mesh holds them, see the limits below): alice, bob and carol log in by SASL;
  `users.flags` is set in copy B alone and X2 must push the mapped flags (alice `0x6400` -> `0x61`, bob `0x120`, flags
  GNUWorld does not map, -> `0`, carol `0x6C00` -> `0x63`; then the suspended sets `0x401` -> `0x05` and `0x7C09` ->
  `0x7F`); then the same flags are set in copy A alone and the stage waits `--ac-wait` seconds (190: X's
  `update_interval` poll is 180 s) and checks that the mesh is unchanged; then the SASL sessions quit and plain clients
  `LOGIN` to X, whose `AC` (the user's id and the mapped flags) must leave the mesh with the same account and flags as
  X2's push did. The ids differ by design (X's login stamps the cservice user id, the SASL session keeps the policy
  backend's id) and are reported.
- **User deleted while logged in** (bob, logged in to X by the account step): the user's levels, `users_lastseen` row and
  row are deleted in copy B; X2 must report `UserRemoved` with the session and log that it is no longer bound.
- **Reconnects**: the listener's connection is killed (`pg_terminate_backend`) in the same statement batch as a
  ban insert, so no notification reaches X2: the reconcile that follows the reconnect must find the ban
  (`Reconcile BanAdded`). Then a ban is inserted with the trigger disabled (no notification), and copy B's container
  is restarted (`docker restart`): the listener must reconnect and the reconcile must find that ban.

The stage leaves copy B with the rows it added deleted again, except users it renamed or the ids it used up; reseed
before the next run. A is changed only by the web notices and the account flags.

Why the account flags are read from the mesh and not from the P10 side: the gateway (`network_features = false`, the
run's default) sends nothing to the P10 side when a logged-in user's flags change, so the `AC` of X2's push never
reaches the gateway's socket log; and GNUWorld's `xServer::UpdateAccountFlags` (src/server.cc 3073-3080) writes its
`AC` only when the uplink announces protocol 11 or more, while the gateway announces `J10`: X's poll updates its own
copy of the client and sends nothing. X's `AC` of a login (`xServer::Account`, 2594-2603) is not gated.

Not covered: the 10-minute reconcile (waited for by nobody: the reconnect's reconcile exercises the same code), the
`users_lastseen` daily refresh (needs a session bound for a day), and anything GNUWorld does on its side to its copy
(the stage compares only the two sides' outputs).
