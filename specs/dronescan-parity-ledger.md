# mod.dronescan parity ledger

The format and rules are in specs/2026-12-19-dronescan-parity.md. This file starts from the independent audit of phases
1–3 (2026-12-19). It uses only the GNUWorld source as evidence, and the serious mismatches were re-read against the
source before being recorded.

Paths:
- `dc` = /Users/erik/Code/gnuworld/mod.dronescan/dronescan.cc; other GNUWorld files are named as they are.
- `R` = crates/mod-dronescan/src.

Status values: same, fixed, deviation, gone, missing, mismatch.

## Open mismatches (block phase 4)

None. The rows found by the audit are resolved below.

## Resolved mismatches (2026-12-19)

Tests are named by path under `R` (`…::tests::…`) or, for the core, under crates/core/tests.

| # | GNUWorld | RustWorld | Test | Status |
|---|---|---|---|---|
| M1 | dc:555-568 OnJoin returns unless `JoinKind::Join`, before opInConsole | core: `NetEvent::Join { kind: JoinKind }` (Live/Create/Burst) from the hints, crates/core/src/derive.rs "Join kinds", docs/modules.md; R lib.rs (drone check and flood count for `Live` only), console.rs `on_join` (op for `Live` only; the pseudo-user's own landing still sets the topic) | core derive_join_kind.rs (all); R detect::tests::burst_and_create_joins_check_nothing, flood::tests::wire::burst_and_create_joins_are_not_counted, console::tests::only_a_live_join_is_opped | fixed (same) |
| M2 | dc:495, 490-493, 1617-1655 | R detect.rs `on_server_linked`, `end_of_burst`: ServerLinked while RUN = change to BURST and back, calibration, lastBurstTime, every channel checked; while BURST only the grace | R detect::tests::a_server_linking_is_a_net_join_and_its_end_of_burst | same (ircu3 merges atomically, so no BURST window between) |
| M3 | dc:1956-1983 | R drone/mod.rs `check_channels` skips only `< channel_cutoff`; joins (dc:1672) and parts (dc:1799) still skip exceptional channels | R drone::tests::detector::checking_every_channel_skips_small_and_optionally_active_ones, commands::tests::drone::checking_every_channel_reports_exceptional_channels | same (periodic skipping of active channels: agreed deviation) |
| M5 | dc:1840, 342 | unchanged; R detect.rs, flood/mod.rs | existing | deviation (user, 2026-12-19), stated in docs/mod/dronescan.md "Differences" |
| M6 | dc:491, 1654, 1660, 1880-1953 | R detect.rs `calibration_lines`, `changed_state`, `reset_and_check`; drone/score.rs `from_users_timed` | R detect::tests::ready_calibrates_and_reports_each_drone_channel, detect::tests::a_server_linking_is_a_net_join_and_its_end_of_burst | same; `Server %s is bursting` (dc:1660) cannot occur: no server is bursting once ircu3 merged it |
| M7 | dc:425-446, client.cc 268-286, msg_P.cc 229-292 | R commands/ctcp.rs, commands/mod.rs `dispatch` (before the oper check, any client) | R commands::ctcp::tests::ctcp_replies_are_gnuworlds, commands::ctcp::tests::other_ctcps_get_nothing, commands::tests::ctcps_are_answered_for_anyone_by_notice | same; VERSION text deviation (user, 2026-12-19) |
| M9 | LISTCommand.cc:42-44, 127; dc:279; HELPCommand.cc:46-50, 416-422 | R commands/list.rs | R commands::tests::info::list_help_is_gnuworlds, commands::tests::info::list_users_the_syntax_and_silence_for_unknown_words, commands::tests::info::help_for_a_command | same (FAKECLIENTS silent: gone) |
| M10 | dc:650-763; COMMONREALTest.cc:61, MAXCHANSTest.cc:56 | R commands/drone.rs (INFO, SET, RESET, STATS), drone/channel_tests.rs, cnum.rs | R commands::tests::drone::set_changes_a_setting_and_checks_every_channel_again, …::set_before_the_calibration_checks_nothing, …::reset_scores_again_and_checks_every_channel, …::info_says_whether_a_user_is_normal, …::before_the_calibration_there_is_nothing_to_check, …::stats_list_active_and_status_show_the_detector, drone::tests::channel_tests::values_are_read_as_gnuworld_reads_them, cnum::tests | same; STATS line 1 counts scored clients in GNUWorld's words (decision); CHANNELRANGE by `atof` (fixed bug, RANGETest.cc:60) |
| M12 | jfChannel.cc:30-50; iClient.h:80 (`MODE_REGISTERED` = account set) | R flood/join.rs (`joiners` are sessions), flood/mod.rs `on_join` (IP and flags read at the replay) | R flood::tests::the_oper_and_logged_in_flags_are_read_when_the_join_is_added, flood::tests::the_replay_skips_the_users_gone_and_ip_less_joins | same (logged in = an account in the state, which is what GNUWorld's +r means) |
| M13 | dc:1266 | R flood/decide.rs `Grace::half_passed` | R flood::tests::parity::half_the_grace_is_in_whole_seconds | same |
| M14 | dc:1531-1538, 1547 | no CR LF | — | fixed (GNUWorld bug) |
| M15 | dc:1221-1226, 357 | R flood/wire.rs `arm_flood_timers`, `on_gline_timer` | R flood::tests::wire::the_gline_queue_timer_runs_from_init, flood::tests::wire::a_join_flood_is_reported_queued_and_glined_at_the_pace | same |
| M16 | dronescan.h:805 (`droneChannels`, exact), 845, 848 (`noCaseCompare`), jfChannel.h:35 (IP text) | R drone/mod.rs (active list by exact name), flood/join.rs `window_key` (ASCII lower case), `numeric_ip` (ircd_ntoa) | R drone::tests::detector::the_active_list_is_in_exact_name_order, flood::tests::parity::windows_are_in_strcasecmp_order, flood::tests::parity::ips_print_as_gnuworlds_get_numeric_ip | same |
| M17 | dc:650-653; REHASHCommand.cc:47-54 | R commands/info.rs | R commands::tests::info::invite_invites_the_sender_to_the_console, commands::tests::info::rehash_reloads_the_caches | same |
| M18 | ACCESSCommand.cc:62 | R commands/users.rs `seen` | R commands::tests::users::access_shows_the_caller_or_another_user | same |
| M19 | MODUSERCommand.cc:80-81, sqlUser.cc:34-64 | R store/users.rs `set_access` | R store::tests::users_are_added_changed_seen_and_removed, commands::tests::users::moduser_access_sets_a_level_below_the_callers | same |
| M20 | CHECKCommand.cc:72-76 | R commands/drone.rs `server_name` | R commands::tests::drone::check_shows_a_channels_members_and_each_test | deviation (user, 2026-12-19): the server's name |
| M21 | STATUSCommand.cc:50; dc:4513-4515; HELPCommand.cc:409-411, 452-457 | R lib.rs `process_started_ms`, commands/info.rs `status_lines`, commands/mod.rs `usage`, commands/help.rs | R commands::tests::info::the_uptime_is_the_processs, …::status_lines_show_uptime_queue_and_state, …::status_runs_after_ready_and_takes_no_arguments, …::help_for_a_command, …::help_lists_every_command | same, but the start is when the module's code first ran in the process (the core exposes no start time) |
| M22 | dc:4464-4510 | R drone/report.rs `duration_string(i64)` | R drone::tests::report::negative_durations_print_as_gnuworlds, drone::tests::report::a_long_line_is_not_cut_and_a_future_channel_has_a_negative_age | same |

## Deviations recorded

These are from parity §1 and the plan's decisions:
- access by account and ID;
- no HELLO, QUOTE, RELOAD, FAKE, ANALYSE or fakeOperLevel;
- MODUSER only below the caller;
- periodic recalibration;
- the lag exclusion dropped;
- comlog replaced by the audit log (LASTCOM texts when the log is unavailable are new);
- the grace counted from Ready, ServerLinked and ServerSplit;
- the database is the core's;
- unlisted commands are listed in HELP.

Minor ones not yet recorded, to confirm:
- the G-line ID counter is not shared with other modules;
- missing config keys default instead of failing (`Require`);
- extra config validation;
- console and reply lines split at 400 instead of truncated at 511 and 512;
- exceptional channels keyed by RFC 1459 casefold;
- the users cache always reloads;
- a G-line on an IP names the IP as the state has it (`*@::2`), where GNUWorld used its printed text (`*@0::2`); an
  IPv6 address `ircd_ntoa` prints wrongly is so G-lined as itself;
- the nick-change checks and the nick flood counter (M5, user decision 2026-12-19).

New this round:
- a channel emptied and joined again within one mesh update counts the rejoin as a live join, where GNUWorld would see
  a create (crates/core/src/derive.rs, "Join kinds");
- STATUS's uptime counts from the module code's first run in the process (M21).

## Fixed GNUWorld bugs

- RANGE parsed with atoi.
- setLastNick wrote the join time.
- jfChannel's uninitialised fields.
- LIST JOINFLOOD printed a pointer.
- CHECK, INFO and RESET before calibration asserted.
- `%` in a channel key was used as a format string.
- Exceptional-channel cache and database could diverge.
- CR LF in console lines.
- RANGE's variable set with `atoi` by SET too (now `atof`).

## Untested (same, no test yet)

- The C++ transcription for the golden tests (`tests/parity/`, plan §3) does not exist yet: today's golden tests were
  worked by hand.

Tested this round: the failure replies of ADDUSER, MODUSER, REMUSER and ADD/REMEXCEPTIONALCHANNEL
(R commands::tests::users::failed_writes_answer_in_gnuworlds_words, with the database closed); last_seen for an
unknown word and a denied command (R commands::tests::users::an_unknown_word_and_a_denied_command_mark_the_user_seen);
HELP with three or more tokens (R commands::tests::info::help_for_a_command); a join flood with IPv6 users
(R flood::tests::parity::an_ipv6_join_flood_is_listed_and_glined_by_ip); burst and create joins excluded (M1).

## Same (summary)

These were audited and found the same, row by row in the 2026-12-19 audit report:
- every command's access check (ACCESS, STATUS and LASTCOM 300; ADDUSER, MODUSER, REMUSER, ADD/REMEXCEPTIONALCHANNEL and REHASH 750; the rest none), its syntax and its reply strings, except the mismatches above;
- scoring and averaging;
- the six tests and their order and weights;
- the vote;
- the report line;
- join checks and active-list expiry;
- join-flood counting, the G-line decision and its listings;
- the cross-channel tracker;
- the G-line queue, its 120 s list, reason and ID;
- the console prefixes and topic;
- opInConsole;
- config defaults;
- the network acts' sources.
