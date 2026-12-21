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

## Resolution (builder, 2026-12-19)

Final status of each row. Line numbers checked: processGlineQueue is ccontrol.cc:3421-3458 (the `[n]` at 3437-3441);
`glineChannelUsers` 4831-4950; `isGlinedException` 3807-3820; `opersIPMap` 4956-4990; `BurstGlines` 685-697.

| # | Status | RustWorld | Tests |
|---|---|---|---|
| M1 | fixed: `[<n>] ` before every channel G-line reason, n the users the mask matches, counted when queued (the core paces the batch; RustWorld cannot rewrite an action at send time). | cmd_changline.rs `matching_users` | `schangline_glines_members_skipping_opers_services_and_logged_in_opers`, `dash_u_takes_only_unidented_members`, `pacing_follows_the_settings` |
| M2 | deviation (user) | gline/ | existing |
| M3 | fixed: an IRC operator online is no refusal of its own; only the two-step check of the opered addresses. The HTTP API still refuses a current IRC operator (it cannot send twice). | gline/check.rs, cmd_gline.rs, routes/glines.rs | `a_current_irc_operator_is_no_refusal_of_its_own`, `an_oper_address_needs_forcegline` |
| M4 | fixed: IPv4 hosts rewritten as fixToCIDR64 does (blocks, `/32`, leading-octet globs); `Unwanted cidr format` only for IPv6; GLINE, FORCEGLINE and SGLINE. | gline/mask.rs `fix_ipv4_mask`, gline/check.rs | `blocks_must_be_written_canonically`, `gline_refuses_what_it_may_not_set` |
| M5 | fixed: no 100-day cap on SGLINE, GCHAN, SCHANGLINE; FORCECHANGLINE 24h. | cmd_gline.rs, cmd_changline.rs | `sgline_and_timed_gchan_have_no_length_cap`, `schangline_refusals` |
| M6 | fixed: the oper-address check over every member, the duplicate marker before the exclusions, FORCECHANGLINE's walk stopping at the first oper or service. | cmd_changline.rs `plan` | `channel_glines_spare_services_and_opers_and_respect_the_batch_cap` (security), `an_operators_address_needs_the_command_twice` |
| M7 | fixed: `OPERPART <channel>` PRIVMSG from the pseudo-user to the other +k members. | cmd_channel.rs `desynch` | `clearchan_desynch_through_the_module` |
| M8 | fixed: exact address, kept for the process lifetime, confirmation global for 300 s. | gline/oper_ips.rs, cmd_changline.rs `ChannelGlineExceptions` | `oper_ips_are_kept_for_good`, `oper_ips_name_the_operator_last_seen`, `exceptions_hold_for_five_minutes_per_target_for_every_oper` |
| M9 | fixed: ADDISP's ident limit is CONFIG `-IClones` (20). | cmd_limits/groups.rs, store/settings.rs | `addisp_creates_a_group` |
| M10 | fixed: `-GTime` kept as `gline_time`, no effect on the auto G-line. | cmd_limits/config.rs | `config_sets_settings_in_range` |
| M11 | fixed: only connected clients count at registration. | limits.rs `count` | `only_connected_clients_count`, security `registration_checks_count_connected_clients_only` |
| M11b | deviation (user) | — | — |
| M12 | fixed: the whole clone prefix, every excess, no width refusal, no new-connection window. | limits.rs `on_connect` | `auto_gline_covers_the_whole_clone_prefix`, `connections_of_any_age_are_glined` |
| M13 | deviation (user) | limits.rs | `loopback_addresses_are_never_held_to_the_limits` |
| M14 | fixed: on the `Ready` after a link (and the load) every stored G-line in force that the network does not hold active is sent again, paced; one the network holds is not re-sent, so nothing it has changes. The link's `Resync` keeps the rows. | gline_ops.rs `burst_glines`, lib.rs | `stored_glines_are_sent_again_at_a_link` |
| M15 | fixed: expiry-0 (permanent) G-lines hidden from SCANGLINE and LIST glines. | cmd_gline.rs, cmd_info/list.rs | `scangline_by_mask_and_by_id`, `list_glines_lists_the_stored_glines` |
| M16 | fixed: LIST glines from the table, GNUWorld's format, no cap. | cmd_info/list.rs | `list_glines_lists_the_stored_glines` |
| M17 | fixed: no `-fr` cap. | cmd_gline.rs | `remsgline_fr_removes_every_match` |
| M18 | fixed: GCHAN/REMGCHAN take any `#…` up to 300. Then, by the user's decision, GCHAN refuses `*` and `?` (deviation: `GCHAN: Wildcards are not allowed in channel names`); REMGCHAN still takes them. | cmd_gline.rs `valid_channel` | `gchan_channels_start_with_a_hash`, security `gchan_refuses_wildcards_and_names_without_a_hash` |
| M19 | fixed: 255 on the bare reason, `[n]` and ID suffix unbounded; channel G-lines held to 255 too (user's addition). | gline/send.rs | `built_glines_carry_their_tracking_id_in_the_reason`, `the_tracking_id_is_appended_without_cutting` |
| M20 | fixed: exact ident comparison. | limits.rs | `ident_limit_is_case_sensitive` |
| M21 | deviation (user) | — | — |
| M22 | fixed: the mode string passes through (a NUL/CR/LF, which no IRC line carries, is refused with the usage). | cmd_channel.rs `mode` | `mode_passes_the_mode_string_through` |
| M23 | fixed: `#` added by KICK only (INVITE and TOPIC look up as typed); DEOP's 64-character nick check; a limit of 0 admits the first client of a block. | cmd_channel.rs, limits.rs | `only_kick_adds_the_leading_hash`, `deop_refuses_a_nick_longer_than_64`, `a_limit_of_zero_admits_the_first_client` |
| auto_op | deviation (user) | auto_op.rs | `operators_it_did_not_oper_are_never_deopered` |
| OkAuthUser's auto-op (cc.cc:1630-1634) | deviation (user), as auto_op: the `REMOTE OPER` line is auto_op's and logged once; the single sign-on (`AUTHENTICATED` and the notices, ledger 1) is auth.rs's and logs no `REMOTE OPER`. A client auto_op opers is authenticated at its `OperChange` (2026-12-21). | auto_op.rs, auth.rs | `a_client_auto_op_opers_is_then_authenticated` |
| T1 | fixed (1209600). | gline/check.rs | `gline_time_limits`, `forcegline_limits` |
| T2 | fixed (`CHANGLINE command`). | cmd_changline.rs | `forcechangline_refusals` |
| T3 | fixed (300). | gline/mod.rs `CHANNEL_MAX` | `channel_names_longer_than_gnuworld_takes_are_refused` |
| T4 | fixed (`remove a this gline`). | gline/mask.rs | `remgline_and_remgchan_deactivate` |
| T5 | fixed (two spaces). | cmd_channel.rs | `kick_refusals` |
| T6 | fixed. Earlier: `exceeed`, ADDISP success without the family suffix, `SQL Insertion failed.` for ADDISP, `LIMITS <args>` msgchan line, CONFIG usage and texts. Now: the flags' `<yes\|no>` syntax and `must be yes or no` (input takes `on`/`off` too); `Reloaded %d netblock%s for %s` before each flag and CHCCIDR change (ccontrol.cc:5061); CHCCIDR's `Invalid cidr range. Must be between 8-128` and `%s is now checking clones on /%ds. Limit: %d` (dual prefixes: one cidr up to 32 sets IPv4, above 32 IPv6; two cidrs set both, the reply naming both, and the syntax gives the optional `[IPv6 CloneCidr]`); GLUNIDENTED's reply without the note; the reassigned tail `. 0 users were reassigned from other netblocks` (GNUWorld never counts it, ccontrol.cc:5688) with the netblock as typed; the `':' *or* '.'` refusal after the canonical-form check (it catches the IPv4-mapped forms the port's check lets through); LIST in listIpLExceptions' printf columns; LIST-OLD/INFO without the ident limit, the prefix of the group's one family (both when it has netblocks of both or none: dual prefixes); USERINFO/IPINFO `0/0` when no client has the ident; the IPv6 block shown as GNUWorld prints it (`2001:db8::/64`). Also ADDISP's `Invalid CloneCidr range. Must be 8-128` after the name check (insertIpLisp, ccontrol.cc:5213). Kept: the port's IPv4-of-two and G-line-width refusals of CHCCIDR and ADDISP. | cmd_limits/change.rs, groups.rs, show.rs, mod.rs | `flags_take_yes_or_no_and_reload_the_netblocks`, `chccidr_texts`, `addisp_refuses_an_existing_name_first`, `addnetblock_texts`, `list_has_gnuworlds_columns`, `list_old_and_info_have_gnuworlds_line`, `info_wraps_long_netblock_lists`, `ipinfo_counters_and_the_ipv6_block` (cmd_limits/tests/texts.rs); `addisp_creates_a_group`, `addisp_cidr_picks_the_family`, `netblocks_change_what_ipinfo_and_the_engine_see`, `netblocks_may_be_shared_by_groups` |
| T7 | fixed. | cmd_gline.rs | `sgline_wants_user_at_host_without_rn` |
| T8 | fixed (no `\n`, the name as typed). | cmd_channel.rs | `channel_names_longer_than_gnuworld_takes_are_refused` |

Open mismatches: none.
