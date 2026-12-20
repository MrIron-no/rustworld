# Testing

Testing against a real ircu3 mesh, and the tests that need PostgreSQL.

## Testing against a real ircu3 mesh

`crates/rustworld/tests/milestone.rs` runs RustWorld as a service member of a real ircu3 network in containers and
talks to it as IRC clients would. It is ignored by a normal `cargo test`.

1. In an ircu3 checkout, start the test network with a service member named `x.testnet`:

   ```sh
   IRCU3_SERVICE=x.testnet IRCU3_NETSPLIT_DELAY_MS=0 just irc-up
   ```

   Since ircu3 888fd51b a netsplit is visible to clients only once it has lasted twice the ping interval (180 s by
   default); a heal before then shows nothing. `IRCU3_NETSPLIT_DELAY_MS=0` (an ircu3 harness from commit 76735593 on)
   makes a test network show it at once, which the netsplit check needs: without it `rwdebug` stays visible through
   the test's 60 s partition and the check fails.

   It runs in the foreground until Ctrl-C, which removes the containers. It writes the service member's
   certificate, key, network config and a `service.json` describing the network to `tests-output/irc-up/`, and
   creates the SASL test accounts `alice`, `bob` and `carol`. The member's default grant (`pseudo`, `server.notice`,
   `channel.mode`, `channel.opmode`, `channel.clearmode`, `wallops`, any nick) is what the test expects, except for
   the optional mod.ccontrol and mod.cloner stages, which need more (below).

2. In this repository:

   ```sh
   just milestone
   ```

   The recipe reads irc-up's output from `IRCU3_IRCUP_DIR` (an absolute path), by default
   `$IRCU3_REPO/tests-output/irc-up`, with `IRCU3_REPO` defaulting to `../ircu3`.

The test fills in `tests/milestone/rustworld.toml` from `service.json` (member name and id, certificate, key, network
config, admin key, hub addresses), with a fresh API port and token, and starts `rustworld run` with three modules:
`debug` (mod.debug, stealth, with core control), `debugp` (mod.debug as the pseudo-user `rwdebug` in
`#rw-milestone`) and `s3test`, plus `ccontrol` and `cloner` when their stages run. All of them permit the account
`alice`. It then checks, printing the client lines for each:

- **Stealth commands**: `debug@x.testnet` answers USERINFO, CHANINFO, SERVERS, SERVERINFO and NETCONFIG to `alice` with
  server NOTICEs, says nothing to `bob`, and `nosuch@x.testnet` gets 401.
- **Pseudo-user presence**: `rwdebug` is visible (WHOIS 311) and answers.
- **Live module management**: `ctl unload debug` makes `debug@x.testnet` 401, `ctl load debug` brings it back;
  `ctl log set` works.
- **Netsplit and heal**: a partition of `hub1` and `x.testnet` from the rest makes `rwdebug` quit with `*.net *.split`
  on the other side; after healing it is back and answers, and the daemon is linked and ready with every module running
  and nothing dropped. The test drives the partition through irc-up's fault control (`faults` in `service.json`).
- **Server-sourced actions**: s3test's server-sourced MODE, OPMODE and CLEARMODE are confirmed and seen by channel
  members. WALLOPS and BROADCAST are confirmed when the grant has the scope and refused when it lacks it (the default
  grant has `wallops` and not `broadcast`; the mod.ccontrol stage's grant below has `broadcast`).

- **mod.ccontrol** (optional, see below): `UWorld` is visible; an IRC operator with an account gets HELP, an oper
  account without IRC operator status is refused and a non-oper account gets nothing; GLINE is visible on the network
  (`STATS g`, `LIST glines`) and REMGLINE removes it; MODE and KICK by the server are seen by a channel member and KICK
  of a `+k` service is refused; ANNOUNCE arrives as a notice from `A` (or from `UWorld` with the fallback reply);
  `LIMITS addisp`, `nogline` and `addnetblock` for the harness's address make the next registration fail with
  `Connection limit exceeded`; LASTCOM lists the commands; the msgchan gets the command log lines. When the network
  routes no registration checks to the member (`NETCONFIG checks` names none with `server=<member>`), the test says so
  and checks instead that the client over the limit gets in and is reported in the msgchan without a G-line. The group
  is `nogline` so that a missing check never G-lines the address every test client connects from.

- **mod.cloner** (optional, see below): `Cloner` is visible and no clone of an earlier run is left on the network;
  with `o` in the grant's user modes, `LOADCLONES 1 -o` makes a clone that `bob` (on another node than `alice`, who
  gives the commands) sees as an operator (WHOIS 313), and `QUIT 1` removes it. `LOADCLONES 20 -irkx` makes 20 clones
  that bob finds with `WHO rw-milestone-clone r` (their real name: with `-rx` their hosts are hidden behind their
  accounts), unidented (`~` before the user name), with the WHO flags `d` (deaf) and `x` (hidden host), which ircu3,
  as IRCu, shows to anyone, and a displayed host of `<account>.<suffix>`; LUSERS counts 20 more users.
  `JOIN #rw-clones` (bob is on it) brings all 20 and bob sees the JOINs; JOIN of an invite-only channel of bob's
  brings none; `SAYALL #rw-clones` reaches bob once from each clone. `CYCLE 5:50` quits 10 of them after 5 seconds;
  `CYCLE OFF` goes out as soon as bob has seen those QUITs, long before a second round would start, and the stage then
  waits for 20 clones, every one on `#rw-clones`, as many of them new as originals gone. Over the next 7 seconds no
  clone may quit. The clones are left on the network for the hot upgrade.

  The checks on the network's state (WHO, channel membership, LUSERS) poll until the expected state or a deadline,
  as what the clones do reaches bob on another node a moment after Cloner's reply.

- **Hot upgrade** (last, before the shutdown): `ctl upgrade` succeeds, the pidfile names a new process and the old
  one has exited, `ctl status` shows the member linked and ready with every module running, `rwdebug` answers (and
  `UWorld` answers its oper's HELP with the mod.ccontrol stage), and a second `ctl upgrade` does the same. `carol`,
  who shares a channel with `rwdebug` (and the msgchan with `UWorld`), sees no QUIT, and `rwdebug` is still there
  (WHOIS 311). With mod.ccontrol a G-line (`*@milestone-upgrade.invalid`) and a limit group (`rwup`) set before the
  upgrades are still listed after (`LIST glines`, `LIST limits`), and are removed at the end. With mod.cloner, bob
  sees no clone quit across the upgrades, the 20 clones are still on the network and on `#rw-clones`, `SAYALL` still
  reaches him from each, and `QUITALL` then quits them all (bob sees the QUITs, WHO finds none, LUSERS counts 20
  fewer). bob is read along with alice and carol through the upgrades, so that he answers the server's PINGs and his
  view of the clones' QUITs is kept. The daemon runs with `--pidfile`, and the final shutdown waits for the pid in it.

**The mod.ccontrol stage.** It runs only when `RUSTWORLD_MILESTONE_PG` is set to a PostgreSQL URL the daemon may use
(for example `postgres://rw:rw@127.0.0.1:55432/rw` from `just db-up`; the module creates its schema `ccontrol` there
and keeps its opers, limit groups and audit log in it, so use a throwaway database). Without it the stage is left out
and the test prints why. The stage also needs the service member's grant to give it the scopes mod.ccontrol asks for,
so start irc-up with:

```sh
IRCU3_SERVICE=x.testnet \
IRCU3_SERVICE_SCOPES=pseudo,server.notice,wallops,channel.mode,channel.opmode,channel.clearmode,channel.kick,channel.topic,channel.invite,gline,jupe,broadcast,query.answer,user.opmode \
IRCU3_SERVICE_UMODES=dikowx \
IRCU3_SERVICE_OPER_CLASS=oper,admin,helper \
IRCU3_SERVICE_CHECKS=dronecheck \
IRCU3_NETSPLIT_DELAY_MS=0 \
just irc-up
```

`IRCU3_SERVICE_NICKS` must allow `UWorld` and `A` (the default `*` does), and the grant's `umodes` must allow `iodkw`, the
user modes `UWorld` asks for, GNUWorld's (`tests/milestone/modules/ccontrol.toml`); `o` lets pseudo-users be shown as operators
(mod.cloner's `LOADCLONES -o`). irc-up sets them from `IRCU3_SERVICE_UMODES`,
which needs an ircu3 harness from commit 924a0cb on; with an older one the grant has no user modes and the test skips
the stage, naming the missing modes. The grant's `max_pseudo_users` must be at
least 3: `rwdebug`, `UWorld` and the temporary `A` (irc-up's default is 4). If the grant lacks scopes the test checks
`[[service]]` in the member's network config and skips the stage with the list of missing ones. `query.answer` is what
lets the connection-limit check refuse a registration, and the network must route registration checks to the member
(a `registration_checks` entry with `server` set to its name in the signed network config).
`IRCU3_SERVICE_CHECKS=dronecheck` routes the `dronecheck` registration check, iauthd-c's check for ccontrol's
connection limits, to the member (not `verify`: RustWorld answers that one `OK` without asking ccontrol). `alice` (the `bootstrap_coder`)
is made an IRC operator with `OPER admin admin-secret`. With `user.opmode` granted (and `oper_classes`, from
`IRCU3_SERVICE_OPER_CLASS`), the stage then switches alice's `auto_op` on and connects a second client logged in as
alice: it must become an IRC operator of the CODER class (`admin` in `tests/milestone/modules/ccontrol.toml`: the
oper notice and `WHOIS 313`), and switching `auto_op` off must deoper it while alice's first client, opered with
`OPER`, keeps its status. Without `user.opmode` those checks are left out with a note. The stage G-lines
`*@milestone.invalid` (it matches no one) for five minutes and removes it, and adds and deletes a limit group named
`test` for the address the clients connect from.

**The mod.cloner stage.** It runs when the service member's grant has room for the clones, and is left out otherwise
with the reason printed (the `#@cloner:begin` to `#@cloner:end` block of `tests/milestone/rustworld.toml` is dropped,
so the daemon runs without mod.cloner). The grant must have:

- the scopes `pseudo` and `account.set` (the clones of `LOADCLONES -r` are logged in to the accounts of
  `fakeaccount`);
- a literal `*` among its `nicks`, as the clones take random nicks (a narrower glob is not enough; irc-up's default
  `IRCU3_SERVICE_NICKS` is `*`);
- the user modes `dikx`: `idk` for `Cloner`, `d` (the `clonemode`), `k` and `x` (`LOADCLONES -k`, `-x`) for the
  clones; with `o` as well, the `LOADCLONES -o` check runs too, else it is left out with a note;
- `max_pseudo_users` of at least 25 for mod.cloner (`Cloner` and `max_clones = 24` in
  `tests/milestone/modules/cloner.toml`) plus the other modules' pseudo-users: `rwdebug`, and `UWorld` and `A` with
  the mod.ccontrol stage, so 26 or 28. A grant of 32 leaves room: `IRCU3_SERVICE_MAX_PSEUDO_USERS=32` (1 to 4096,
  ircu3's default 4 otherwise), which needs an ircu3 harness from commit 888fd51b on (branch `feat/mesh-core-foundation`).

Access comes from the account: `Cloner` permits `alice` (`permit_user`) and not operators (`allow_opers = false`),
so it does not matter whether `alice` has opered by then. A grant that runs the mod.ccontrol and mod.cloner stages
both:

```sh
IRCU3_SERVICE=x.testnet \
IRCU3_SERVICE_SCOPES=pseudo,server.notice,wallops,channel.mode,channel.opmode,channel.clearmode,channel.kick,channel.topic,channel.invite,gline,jupe,broadcast,query.answer,user.opmode,account.set \
IRCU3_SERVICE_UMODES=dikowx \
IRCU3_SERVICE_OPER_CLASS=oper,admin,helper \
IRCU3_SERVICE_CHECKS=dronecheck \
IRCU3_SERVICE_MAX_PSEUDO_USERS=32 \
IRCU3_NETSPLIT_DELAY_MS=0 \
just irc-up
```

Without `IRCU3_SERVICE_MAX_PSEUDO_USERS` (or with an older harness, which ignores it) the grant has ircu3's default of 4, which skips the stage with the shortfall
named.

Clones of an earlier run leave the network with that run's daemon, when its link closes. The stage waits up to 60
seconds for `WHO rw-milestone-clone r` to find none and fails the check `no clones of an earlier run` otherwise, as
every count after it would be off; this run's `Cloner` cannot remove them (`QUITALL` quits only its own clones). Should
it fail, wait for the earlier daemon to be gone, or restart the network.

**The mod.dronescan stage.** It runs when `RUSTWORLD_MILESTONE_PG` is set (the module keeps its schema `dronescan`
there; the test drops that schema before the daemon starts, so use a throwaway database) and the grant has the scopes
`pseudo`, `channel.burst` and `gline`, a literal `*` among its `nicks` (the spy client's nick), the user modes `dik`,
and room for 3 more pseudo-users (`rwscan`, one spy client and one for a spy coming back) besides the other modules':
26 with mod.cloner, 28 with mod.ccontrol as well, so `IRCU3_SERVICE_MAX_PSEUDO_USERS=32` covers it. Otherwise the
`#@dronescan:begin` to `#@dronescan:end` blocks of `tests/milestone/rustworld.toml` are dropped and the reason is
printed. `alice` (account ID 1, the module's `bootstrap_user`) opers with `OPER admin admin-secret`, asks STATUS and
joins the open console channel `#rw-ds-console`; she must be an IRC operator, since the module answers no one else.
With the mod.cloner stage's 20 clones on `#rw-clones`, RESET must report that channel (`vote_cutoff = 10` in
`tests/milestone/modules/dronescan.toml`: the clones' shared real name fails COMMONREAL). The stage then adds spam
rules, a `GATEWAYIP *` exclusion (so a spam G-line is `user@ip` and spares the other test clients on the same address),
a spy client and a monitored channel `#rwds<run>` that `bob` and a client logged in as `carol` are on: the spy must join
within 90 seconds (the minute's retry), its `[S]` line must name it when bob says the report-only rule's text, and the
GLINE rule's text must take the carol client off the network (bob sees its QUIT; the G-line lasts 60 seconds). After
the hot upgrade bob must have seen no QUIT of the spy, the spy must still report, STATUS's uptime must have gone on
by at least the time between the two readings, and the spy client, deleted, must part the channel (bob sees the PART:
the spy parts before it quits, so he no longer shares a channel to see its QUIT) and leave the network (WHOIS 401). A grant for every stage:

```sh
IRCU3_SERVICE=x.testnet \
IRCU3_SERVICE_SCOPES=pseudo,server.notice,wallops,channel.mode,channel.opmode,channel.clearmode,channel.kick,channel.topic,channel.invite,channel.burst,channel.join,gline,jupe,broadcast,query.answer,user.opmode,user.kill,account.set \
IRCU3_SERVICE_UMODES=dikowx \
IRCU3_SERVICE_OPER_CLASS=oper,admin,helper \
IRCU3_SERVICE_CHECKS=dronecheck \
IRCU3_SERVICE_MAX_PSEUDO_USERS=32 \
IRCU3_NETSPLIT_DELAY_MS=0 \
just irc-up
```

Channel members see server-sourced modes from the network's hidden server name (`*.testnet`), not `x.testnet`, as
with IRCu's server name hiding. WALLOPS reaches only operators with `+w`; the test makes `carol` one and prints
whether it arrived, without failing on it. The daemon's log is left in a temporary directory, printed at the end.

Every report line carries its UTC time, to match it with the nodes' logs. With `RUSTWORLD_MILESTONE_HOLD_ON_FAIL` set
to a file path, the first failed check stops the run where it is (the daemon and the clients stay up) until that file
exists, so the network can be inspected in the failing state.

**Repeated runs on one network.** ircu3 builds before 811b6d7f closed the cross links on a test partition and held
a peer's links down after a second close within 15 minutes, which could fail the netsplit heal check of a second run.
The pinned ircu3 keeps links up through a short partition, so runs can follow each other, but ircu3 damps heals: each
cut-off of the same server within 15 minutes of the last doubles the hold before the heal (15, 30, 60, then 90 s), so
on a network partitioned again and again the pseudo-user is back on the far side only about 100 s after the heal. The
check waits 120 s. To keep heals fast, restart the irc-up mesh between runs or space runs more than 15 minutes apart.

## Database tests

Tests that need PostgreSQL read `RUSTWORLD_TEST_PG` and are skipped (with a notice) when it is unset. Start a
throwaway PostgreSQL 17 with Docker and run the tests against it:

```sh
just db-up      # postgres:17 on 127.0.0.1:55432, user rw, password rw, database rw
export RUSTWORLD_TEST_PG=postgres://rw:rw@127.0.0.1:55432/rw
just test
just db-down    # stops (and, as it was started with --rm, removes) the container
```

The container keeps no data between runs. The tests create and drop databases of their own on that server, so point
`RUSTWORLD_TEST_PG` at a throwaway server only.
