# cservice differential run

Sends the same commands to GNUWorld's `mod.cservice` (X, a P10 pseudo-user) and to RustWorld's (X2, a mesh
pseudo-user) on one irc-up mesh, and compares what each answers. Stage 1 covers phase 1: HELP, SHOWCOMMANDS,
SHOWIGNORE, the unknown command, the empty line, LOGIN on the plain path, CTCPs, and the input flood to the ignore.
Each later phase adds its cases to `diff.py`. The results of each run are in `specs/cservice-diff-phase-<n>.md`.

Python 3, standard library only. Clients are plain IRC connections to 127.0.0.1 ports 34000-34004 (irc-up's port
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
  an unknown command: X2 says nothing where X answers);
- **UNEXPECTED**: a finding. It is printed with both replies and recorded in the phase's results file.

## Limits

- Every client comes from the same address and each case uses a fresh client, so the flood limits of one case do not
  carry into the next; each case stays under 25 points.
- The flood case ignores one ident (`i<run><f><n>`), not the address, so the other cases go on being answered.
- No client logs in during phase 1, so every client is in English: HELP in another language needs LOGIN (phase 3) and
  a user with another `language_id`. SHOWCOMMANDS per level and the logged-in cases come in phases 3 and 4.
- An empty line cannot be sent: ircu answers `412 No text to send`. A single space is the empty line X sees
  (`Incomplete command`).
- The ignore lasts an hour; the script does not wait for it. To clear it, restart X2 and GNUWorld's X.
