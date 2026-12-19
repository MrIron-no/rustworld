# mod.ccontrol parity ledger, part 2: G-lines, limits, auto_op, channel commands, timers

This is an independent audit from 2026-12-19, done read-only from the GNUWorld source; the rules are in
specs/2026-12-19-dronescan-parity.md. GNUWorld paths are relative to `/Users/erik/Code/gnuworld/mod.ccontrol`; `cc` is
`ccontrol.cc`. Port paths are relative to `crates/mod-ccontrol/src`.

Every row not listed below was found to be the same as GNUWorld, or an agreed deviation. That covers:
- command levels and argument counts;
- GLINE's mask forms, time flags, width checks and hard-refusal texts (except T1);
- FORCEGLINE and SGLINE checks;
- the REMGLINE order;
- SCANGLINE by mask and by ID;
- the GCHAN `-per` flag;
- G-line queue pacing (done by the core);
- network G-line sync;
- expiry;
- connection-limit counting, refusal texts and the auto G-line reason and throttles;
- LIMITS subcommand texts, apart from those under T6;
- auto_op as remote oper (agreed);
- the channel commands' orders and texts, apart from those below;
- the maintenance timers.

Verified at the source by the orchestrator: M1 (cc:3433-3446), M2 (no service check in GLINECommand.cc or
SGLINECommand.cc), M7 (CLEARCHANCommand.cc:98-106), M14 (cc:685-697).

## Open mismatches

| # | GNUWorld | Port | Difference | Decision |
|---|---|---|---|---|
| M1 | cc:3433-3446 processGlineQueue | cmd_changline.rs ~523 `user_count: None` | Channel G-line reasons lack the `[n] ` user-count prefix | fix |
| M2 | GLINE/SGLINE: no service check | gline/mod.rs:89, cmd_gline.rs:110,412,438 | New refusal "You can't gline a network service" | user |
| M3 | GLINECommand.cc:208-225 two-step only | check.rs:256 `oper_online` | GLINE refuses outright with "use FORCEGLINE" for a connected oper | user |
| M4 | cc:3058-3064 fixToCIDR64 rewrites IPv4 in place | check.rs:122 refuses non-canonical IPv4; octet globs sent as typed | Canonicalise IPv4 as GNUWorld does; "Unwanted cidr format" only for IPv6 | fix |
| M5 | SGLINE, GCHAN, SCHANGLINE: no time cap; FORCECHANGLINE 24h | `too_long` 100 days on all | Extra cap | user |
| M6 | cc:4849-4871 | cmd_changline.rs:353-390 | Exception check and duplicate marker run over all members before the exclusions | fix |
| M7 | CLEARCHANCommand.cc:98-106 | cmd_channel.rs:614 | `OPERPART <chan>` to the other +k services is missing | fix |
| M8 | cc:4956-4975 exact IP, forever; exceptions global for 300 s | gline/oper_ips.rs glob/CIDR cover, 7 days; exceptions per oper | Oper-IP map semantics | fix to GNUWorld unless user objects |
| M9 | cc:5201 ident limit = maxIClones (20) | groups.rs copies the connection limit | ADDISP's default ident limit | fix (20) |
| M10 | CONFIGCommand.cc:144 `-GTime` = maxGlineLen (seed only) | config.rs maps to cclones_gline_time | `-GTime` must not change the auto G-line length | fix |
| M11 | cc:6210 check client dropped at once | limits.rs:23,74 counts pending checks 30 s | Burst of clones refused where GNUWorld admits | user |
| M11b | GNUWorld silent on success | extra success replies: GLINE, GCHAN, REMGCHAN, SCHANGLINE, MODE, OP, DEOP, MODERATE, UNMODERATE, INVITE, TOPIC, REOP, CLEARCHAN; KICK's notice after confirmation | Extra replies | user |
| M12 | cc:1745-1782 G-line the whole clone-prefix mask, every excess | limits.rs: counted netblock, min_bits refusal, 60 s window | Auto G-line mask and filters | user |
| M13 | invalid addresses only | limits.rs:358 loopback exempt | Loopback never limited | user |
| M14 | cc:685-697 BurstGlines re-sends stored G-lines at link | none; reconcile follows the network | The table is not authoritative | user |
| M15 | cc:4135-4160 hides expiry-0 G-lines | cmd_gline.rs:549-558,582 shows "Expires: never" | SCANGLINE lists permanent GCHANs | fix |
| M16 | LISTCommand.cc:63 listGlines (stored list) | cmd_info/list.rs:68-105 network list, other format, cap 15 | LIST glines | fix |
| M17 | no limit | cmd_gline.rs:99,511 cap 50 | REMSGLINE -fr cap | user |
| M18 | any `#...` up to 300 | valid_channel refuses wildcards and multi-channel names | GCHAN/REMGCHAN names | fix unless user objects |
| M19 | reason ≤255 bare, suffix unbounded; channel G-lines unchecked | cap includes prefix and suffix, truncation | Reason length | user |
| M20 | case-sensitive ident counts | case-insensitive | Ident counting | fix |
| M21 | IsTimeSpec single unit; atoi in GCHAN/SGLINE | parse_duration compound, refuses bad | Duration grammar | user |
| M22 | MODE passes through (service check commented out) | refuses `-o` on +k, validates the mode string | MODE extras | user |
| M23 | prefix `#` only in INVITE/KICK/TOPIC; DEOP nick ≤64; max_clones 0 admits | port prefixes everywhere; no DEOP nick check; 0 refuses | Small behaviour differences | fix |
| — | GNUWorld never removes +o | auto_op deopers on logout, removal, suspension, auto_op off; re-classes | New behaviour | user |
| T1 | GLINECommand.cc:175, FORCEGLINECommand.cc:148 print MFGLINE_TIME 1209600 | prints 8640000 | Text | fix |
| T2 | FORCECHANGLINECommand.cc:96 "CHANGLINE command" | "SCHANGLINE command" | Text | fix |
| T3 | channel name limit 300 | 200 | Text and limit | fix |
| T4 | REMGLINECommand.cc:67 "remove a this gline" | "remove this gline" | Text | fix |
| T5 | KICKCommand.cc:63 double space | single space | Text | fix |
| T6 | LIMITS/CONFIG texts (see the audit: typo "exceeed", ADDISP suffix, yes/no, CHCCIDR, GLUNIDENTED note, reassigned tail, "Reloaded %d netblock%s", "SQL Insertion failed.", ':'/'.' refusal, LIST widths and words, LIST-OLD ident column, 0/0 counters, IPv6 /64 display, CONFIG usage, -GB texts) | port texts | Texts | fix, except where an agreed deviation needs a text (dual prefixes) |
| T7 | SGLINE `$R` without -rn falls to the user@host text | port's own text | Text | fix |
| T8 | "Unable to find channel ...\n" | prefixed name, no `\n` | Text | fix (keep no `\n`) |

## Untested

- SCHANGLINE `[n]`;
- SCANGLINE with a permanent GCHAN;
- LIST glines;
- non-canonical IPv4 accepted and rewritten;
- CLEARCHAN -d OPERPART;
- "Reloaded %d netblock%s";
- the ADDISP ident default;
- `-GTime` effect;
- `max_clones` 0;
- check racing a pending client;
- GLINE on an oper whose IP is unknown;
- USERINFO "Come on...";
- the DEOP nick length;
- IPINFO with a CIDR;
- CONFIG with a bare option;
- an oper's burst join into an oper channel.

Several tests pin the diverging texts (T1, T2, T3), so a green suite does not show parity there.

## Decisions (user, 2026-12-19)

Kept as deviations:
- M2: refuse G-lines that hit +k services.
- M11b: keep the success confirmations.
- M13: loopback stays exempt from limits.
- M21: keep the port's duration grammar (compounds allowed, bad durations refused).
- auto_op: removes the +o it gave when the oper logs out, changes account, is removed or suspended, or has auto_op
  turned off, and re-classes on a level change. A +o the module did not give, such as an operator who used /oper
  themselves, is never removed.
- M19, in part: channel G-line reasons are capped at 255 too (user's addition; GNUWorld does not check them).

Match GNUWorld:
- M3: GLINE on an oper's address uses only the two-step confirmation.
- M5: no 100-day cap; FORCECHANGLINE stays at 24h.
- M8: oper IPs exact, kept for the process lifetime, the confirmation global for 300 s.
- M11: the registration check counts connected clients only.
- M12: auto G-line on the whole clone-prefix mask, for every excess.
- M14: re-send the stored G-lines at link (BurstGlines).
- M17: no -fr cap.
- M19: the 255 cap on the bare reason; the ID suffix is unbounded.
- M22: MODE passes the mode string through.
- Every row marked "fix", and T1–T8.
