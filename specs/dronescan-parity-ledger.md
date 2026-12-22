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

## Phase 4: the spam engine (2026-12-20)

Built by the phase 4 builder and audited (2026-12-20); the audit's findings are fixed below (S41 was a mismatch). `S` =
`R`/spam, tests under `S`/tests (`engine::…`, `repeat::…`, `graph::…`, `report::…`, `golden::…`, `wire::…`,
`store::…`). The golden scenario's expected fires come from `tests/parity/dronescan_spam.py`, a line-by-line
transcription of dc:2826-3183.

| # | GNUWorld (file:line) | Behaviour | RustWorld (file) | Test | Status |
|---|---|---|---|---|---|
| S1 | dc:227, 2351-2380 | The spam tables are loaded at start and by REHASH (REHASHCommand.cc 52); a reload forgets the repeat tracking (dc:2369) and keeps the scores | R store/spam.rs `SpamTables::load`, `S`/mod.rs `Spam::load`, R lib.rs `init`, R commands/info.rs `rehash_command` | graph::a_reload_forgets_the_repeats_and_keeps_the_scores, store::rehash_rebuilds_the_spam_graph | same |
| S2 | dc:2552-2774 | Load orders: every table by id; rule events by rule then event; rule actions by rule then binding id; rule channels by rule then name; NULLs as -1 / 0 / empty | R store/spam.rs | store::the_spam_tables_load_in_gnuworlds_order | same (NULL kept as `None`, read as GNUWorld's sentinel where used) |
| S3 | dc:2409-2483 | The graph is rebuilt whole; links to a missing rule, event or action are skipped; links ignore `enabled` | `S`/graph.rs `Graph::build` | graph::the_graph_links_what_exists | same |
| S4 | dc:2485-2508 | TEXT patterns compile without flags (`(?i)` in the pattern for no case); only TEXT compiles `param` | `S`/pattern.rs (ASCII bytes mode: `\d \w \s \b` ASCII, `.` one byte, `(?i)` ASCII, matched on the UTF-8 bytes), `S`/graph.rs | graph::patterns_compile_as_gnuworld_compiles_them, observe::pattern_classes_are_ascii | deviation (agreed, decision 1): `fancy-regex`; its classes and `.` now match PCRE2 without UTF/UCP; what remains is syntax PCRE2 has and `fancy-regex` lacks (recursion `(?R)`, `\K`, backtracking verbs `(*…)`, callouts), which does not compile and is warned of (S6) |
| S5 | dc:2510-2536 | TEXT_REPEAT's exclusion pattern compiles caseless unless `case_sensitive` | `S`/graph.rs | graph::patterns_compile_as_gnuworld_compiles_them | same |
| S6 | dc:2501-2506, 2529-2534 | A pattern that does not compile is only logged to elog; the event matches nothing | `S`/graph.rs `BadPattern`, `S`/wire.rs `log_bad_patterns` (WARN in the module log at init and REHASH) | graph::a_pattern_that_does_not_compile_is_reported, store::rehash_rebuilds_the_spam_graph | deviation (agreed, decision 1): PCRE2-only syntax is a WARN at load and REHASH |
| S7 | dc:3021-3024 | A PCRE2 error is no match | `S`/pattern.rs `BACKTRACK_LIMIT` (100 000 steps) | graph::a_runaway_pattern_is_no_match | deviation (agreed, decision 1: backtrack limit) |
| S8 | dc:2807-2815 | The actor is a snapshot: numeric, numeric IP, nick, ident, real host | `S`/score.rs `Actor` (session for the numeric, `numeric_ip` for the IP) | repeat::a_crossuser_repeat_scores_every_participant | same |
| S9 | dc:2928-2953; libgnuworld/match.cc 32-57, 96-114 | Exclusions: CHAN (only with a channel), NICK, IP, OPER (only for an operator), by `match()`: empty matches nothing, `@` masks never match, two addresses compare as blocks, else a glob without case (RFC 1459 table) | `S`/mod.rs `Spam::excluded`, `S`/pattern.rs `gnu_match` | engine::exclusions_skip_the_text, graph::gnu_match_is_gnuworlds | same |
| S10 | dc:2959-2967 | GATEWAYIP names an address (glob or block) whose G-lines are `user@ip`; it does not skip detection | `S`/mod.rs `Spam::gateway`, `S`/wire.rs `spam_execute` | engine::exclusions_skip_the_text, wire::a_gateway_address_is_glined_by_ident | same |
| S11 | dc:2975-3032 | processSpamText: exclusion first; each enabled event watching the source, in id order; TEXT scores on a match, TEXT_REPEAT tracks; other types skipped; then each actor to evaluate | `S`/mod.rs `Spam::process_text` | engine::a_matching_text_scores_and_the_rule_fires_at_its_threshold, engine::disabled_events_and_other_sources_are_not_checked | same |
| S12 | dc:2826-2860 | scoreEvent: per enabled linked rule, the bucket's expired occurrences (`now - t >= point_expiry`) dropped, one added unless `max_occurrence` is reached, the text and time recorded | `S`/mod.rs `Spam::score`, `S`/score.rs `Score::evict` | engine::an_occurrence_counts_for_less_than_point_expiry_seconds, engine::max_occurrence_caps_the_occurrences_counted, engine::a_point_expiry_of_zero_never_fires, golden::the_golden_scenario_fires_as_gnuworld | same |
| S13 | dc:3040-3050 | Scoring key `<rule>.<channel lower or privmsg>.<numeric or IP>`, no channel part when global | `S`/score.rs `scoring_key` | engine::scoring_keys_are_gnuworlds, engine::points_per_ip_adds_up_the_sessions_of_an_address, engine::each_channel_scores_apart | same |
| S14 | dc:2869-2921 | TEXT_REPEAT: the exclusion pattern keeps text out; key by event, scope and (unless cross-user) the numeric, text folded by `string_lower` unless case-sensitive; sliding window; scores from `repeat_min_count`, the entry kept | `S`/mod.rs `Spam::repeat`, `S`/repeats.rs, `S`/score.rs `repeat_key` | repeat::* (6 tests), golden::the_golden_scenario_fires_as_gnuworld | same |
| S15 | dc:2902-2911 | Cross-user: every participant in the window scores once and is evaluated, as last seen | `S`/mod.rs `Spam::repeat`, `S`/repeats.rs `RepeatEntry::participants` (kept as occurrences come and go) | repeat::a_crossuser_repeat_scores_every_participant, observe::a_repeat_entry_keeps_its_newest_occurrences, golden::the_golden_scenario_fires_as_gnuworld | deviation (agreed, user 2026-12-20): participants in session order, GNUWorld's in numeric-string order (RustWorld has no numerics) |
| S16 | dc:360, 1228-1242 | Every 60 s from attach, repeat entries with `now > expires_at` are dropped | `S`/timers.rs `on_spam_sweep`, `arm_spam_sweep` (from `init`), `S`/repeats.rs `Repeats::sweep` | repeat::the_sweep_drops_expired_entries, wire::the_sweep_drops_expired_repeats_every_minute | same |
| S17 | dc:2826-2860, 3177-3182 (no free) | Scores are never freed | `S`/mod.rs `Spam::prune_scores`, run by the 60 s sweep | engine::pruning_spent_scores_changes_no_fire | deviation (agreed, user 2026-12-20): spent scores (no occurrence in window, or event gone) are dropped; unobservable unless a later reload lengthens `point_expiry` |
| S18 | dc:3083-3087 | A text in a channel that is not monitored scores but is not evaluated | `S`/mod.rs `Spam::evaluate` | engine::an_unmonitored_channel_scores_but_fires_nothing | same |
| S19 | dc:3089-3120 | Enabled rules in id order; channel scope: `allchans` excludes the rule's channels, otherwise only they count (lower-case compare); a private message is in scope for every rule | `S`/mod.rs `Spam::in_scope` | engine::allchans_excludes_and_its_absence_includes_the_rules_channels, engine::a_private_message_is_evaluated_against_every_rule, engine::rules_fire_in_id_order_with_their_channel | same |
| S20 | dc:3122-3163 | Total = Σ occurrences in window × (override ≥ 0 else points), over linked events whether enabled or not; the trigger text is the latest scored, a tie to the later event | `S`/mod.rs `Spam::evaluate` | engine::a_points_override_replaces_the_events_points, engine::a_disabled_events_score_still_counts, engine::the_trigger_text_is_the_latest_scored | same |
| S21 | dc:3166 | Fires at `total >= threshold`; a threshold of 0 or less fires on every text in scope (nothing scored is 0) | `S`/mod.rs `Spam::evaluate`, `Spam::non_positive_thresholds`; `S`/wire.rs `log_load_warnings` | engine::a_threshold_of_zero_fires_on_any_text, observe::a_non_positive_threshold_is_warned_of | same (user 2026-12-20: aligned with GNUWorld; the firing kept, and each such rule named in a WARN at load and REHASH) |
| S22 | dc:3178-3185 | A fire removes the rule's linked events from its bucket | `S`/mod.rs `Spam::evaluate` | engine::a_fire_resets_the_rules_score | same |
| S23 | dc:3168-3176 | A fire in a monitored channel commits `last_triggered_ts` and `_rule` | R store/spam.rs `Store::last_triggered`, `S`/wire.rs `spam_fire` | store::a_fire_records_the_rule_in_its_channel, store::last_triggered_keeps_the_latest_fire | deviation (agreed, user 2026-12-20): written apart from the module's task (a slow database must not stall it), an older write never overwrites a newer one; GNUWorld commits synchronously |
| S24 | dc:3310-3352 | Actions resolved in binding order, enabled only: type from the binding, reason override else action's else `Spam detected` (empty counts as none), duration override else action's else 3600, delay override else action's, at least 0, plus `rand()` in [min, max] (swapped) when both set | `S`/report.rs `resolve` | report::actions_resolve_with_overrides_and_defaults, report::the_jitter_draws_between_rand_min_and_rand_max | same |
| S25 | dc:3196-3207, 3213-3221 | Report text: control bytes, DEL and 0x80-0x9F blanked, cut at 200 bytes plus `...`; the log copy uncut | `S`/report.rs `sanitize_for_report`, `sanitize_for_log` | report::trigger_text_is_sanitised_and_cut | deviation (agreed, user 2026-12-20): text is UTF-8 here, so characters (U+0000-001F, U+007F, U+0080-009F) are blanked, not bytes (GNUWorld blanks UTF-8 continuation bytes), and the cut backs up to a character boundary |
| S26 | dc:3260-3283 | `[S] <rule>: <nick>!<user>@<host> <ip> in <channels> by <detector> -> <actions>[ - "<text>"]`, `(no channel)`, `report only`, `GLINE <n>s`, `(now)` / `(in Ns)` | `S`/report.rs `report_line` | report::the_report_line_is_gnuworlds (SPAM.md's examples) | same |
| S27 | dc:2994-2998, 3056-3072 | For a private text the line shows the monitored channels the sender is in, `, ` separated | `S`/wire.rs `monitored_channels_of` | wire::private_texts_are_checked_as_gnuworld_checks_them | deviation (agreed, user 2026-12-20): in casefolded-name order, GNUWorld's in its client channel-list order |
| S28 | dc:3354-3369 | The detector is the spy that saw it, else the channel's active spy, else the bot | `S`/wire.rs `spam_fire` (`witness`) | `Y`/tests/wire.rs only_the_primary_spy_counts_and_is_named, the_pseudo_user_and_the_primary_both_count | same (closed in phase 6, Y27) |
| S29 | dc:3371-3412 | Reported unless silent with no enabled action; sent as a plain `Message` to the console by the bot (no level prefix, no console level); `report_source = SPYCLIENT` sends as the spy only if it is in the console | `S`/wire.rs `spam_fire`: the bot's line a WARN record through the console channel's log sink (L1), the spy's a PRIVMSG from the spy, logged under `log` | wire::a_silent_rule_hides_only_report_only_fires, wire::a_channel_message_fires_reports_and_glines, `Y`/tests/wire.rs report_source_spyclient_speaks_as_the_spy_in_the_console | same (the spy part closed in phase 6, Y28; the bot's line's format L1's) |
| S30 | dc:3381-3393 (log4cplus `ds.event`) | The full line to dronescan-event.log | `S`/wire.rs (module log, sub-target `event`) | observe::the_event_log_has_the_whole_line | same (the module log stands for log4cplus) |
| S31 | dc:3414-3446 | Delay ≤ 0 runs at once; otherwise a one-shot timer holds the resolved action and the actor | `S`/wire.rs `spam_fire`, `S`/timers.rs `spam_schedule`, `on_spam_timer`, `Pending` | wire::a_delayed_action_runs_on_its_timer, observe::lost_timers_are_recovered | same (a refused or lost timer: S47) |
| S32 | dc:3466-3472, glineData.h | GLINE: `*@ip`, or `user@ip` for a GATEWAYIP address, queued with duration, reason, `prefix_auto`, without de-duplication | `S`/wire.rs `spam_execute`, R flood/gline.rs `push_always` | wire::a_channel_message_fires_reports_and_glines, wire::a_gateway_address_is_glined_by_ident | same (an actor without a parseable address: S53) |
| S33 | dc:1541-1592 | The queue sends `[AUTO ][N] reason - ID: E…`, N the users the mask covers, skipping an IP G-lined in 120 s | R flood/wire.rs (phase 3) | wire::a_channel_message_fires_reports_and_glines, wire::a_gateway_address_is_glined_by_ident | same (phase 3 rows) |
| S34 | dc:3483-3505; client.cc 534-545 | KILL by numeric, from the server, with the reason; skipped when the client has gone; `xClient::Kill` refuses a `+k` client | `S`/wire.rs `spam_kill` | wire::kill_actions_kill_the_session_unless_it_is_gone_or_a_service | same (the log says skipped for `+k`, where GNUWorld's says Killed) |
| S35 | dc:3474-3505 (log4cplus `ds.spam.action`) | Each action's outcome to spam-action.log, GNUWorld's texts | `S`/wire.rs (module log, sub-target `action`) | observe::the_action_log_has_each_action | same |
| S36 | dc:786-790, 810-814; msg_P.cc 82-116, msg_O.cc 25-60 | Channel PRIVMSG (`CHAN_PRIV`) and NOTICE (`CHAN_NOT`) seen by the bot, while RUN | `S`/wire.rs `spam_message`, R lib.rs (before command dispatch) | wire::a_channel_message_fires_reports_and_glines, wire::channel_ctcps_and_notices_are_their_own_sources, wire::nothing_is_checked_before_ready | same |
| S37 | msg_P.cc 229-279; dc:465-470 | A channel PRIVMSG starting with `\1` is CTCP_CHAN, its text the first non-empty `\1` run; msg_O.cc has no CTCP: a NOTICE is checked whole | `S`/wire.rs `ctcp_text` | wire::channel_ctcps_and_notices_are_their_own_sources | same |
| S38 | dc:592-594 | PRIVMSG to the bot from a non-operator (`PRIVMSG`) | `S`/wire.rs `spam_message` | wire::private_texts_are_checked_as_gnuworld_checks_them | same (operator = an oper grant in the state, as phases 1-3) |
| S39 | dc:425-427, 835-839 | CTCP (`CTCP_PRIV`, its text) and NOTICE (`NOTICE`) to the bot, from anyone | `S`/wire.rs `spam_message` | wire::private_texts_are_checked_as_gnuworld_checks_them | same |
| S40 | dc:577-587 | A part reason that is not empty (`PART`), in RUN | `S`/wire.rs `spam_part`, R lib.rs | wire::part_reasons_are_checked | same |
| S41 | dc:508-531, 546-552; msg_Q.cc, msg_S.cc 95 | The reason of a real QUIT, not empty (`QUIT`), for each monitored channel the user is on at that moment (still attached when the event posts), with its operator status then; a split server's users and a kill post no `EVT_QUIT` | core `NetEvent::UserQuit::hinted` (crates/core/src/derive.rs, docs/modules.md); `S`/wire.rs `spam_quit` (hinted only), `History`; R lib.rs (Kick and OperChange subscribed so the previous delivery is the state just before the quit) | wire::quit_reasons_are_checked_in_each_monitored_channel_the_user_was_in, wire::a_netsplit_is_no_quit, wire::a_channel_left_before_the_quit_is_not_checked, wire::a_quit_reads_the_operator_status_just_before_it; core tests/derive.rs quit_reason_from_hint_else_default, non_oper_kill_hint_gives_user_quit | same (was a mismatch in the audit: a netsplit was scored as QUIT `Quit`, and channels left before the quit were scored; both fixed). Not seen: a part or kick in the same update as the quit, which the core folds into the quit |
| S42 | dc:452-458, 478-485, 773-778, 797-803, 822-828, 847-852; dc:3536-3546 | The `OnFake*` handlers for spies, and only the primary spy counts (fails open with no primary) | `S`/wire.rs `spam_message` (`seen_by`) | `Y`/tests/wire.rs only_the_primary_spy_counts_and_is_named, a_message_to_a_spy_is_checked_and_never_a_command | same (closed in phase 6, Y24-Y26) |
| S43 | dc:516-531; server.cc 2763-2777; Network.cc 333-362 | Spies' own quits are not checked: `xServer::DetachClient` calls `Network->removeClient`, which clears the client's channels, before `postQuit`, so dc:521-531 finds no channel for a spy (the `isSpyClient` test at dc:524 is moot) | `S`/wire.rs `spam_quit`, `Y`/mod.rs `was_spy` | `Y`/tests/wire.rs a_spys_quit_is_not_checked | same (closed in phase 6, Y29) |
| S44 | dc:407-414 | At burst the bot joins every enabled `joinasservice` monitored channel (`JoinChannel`: burst join, op, no modes) | `S`/wire.rs `join_service_channels` (when the pseudo-user lands in the console), R grant.rs (`channel.burst`) | wire::the_pseudo_user_joins_its_monitored_channels | same; a refused burst join falls back to a plain join |
| S45 | — | Metrics: matches by event type, rule fires, actions by type and outcome; nothing by channel or nick | R metrics.rs | observe::the_metrics_count_matches_fires_and_actions | new (plan) |
| S46 | dc:2869-2921 (no bound) | The repeat tracking grows without bound | `S`/repeats.rs `MAX_OCCURRENCES` (10 000 per text), `MAX_ENTRIES` (50 000 texts), the oldest dropped; `S`/timers.rs `spam_cap_bit` (WARN at most once a minute) | observe::a_repeat_entry_keeps_its_newest_occurrences, observe::the_repeat_table_drops_the_oldest_text_at_its_cap, observe::a_bitten_cap_is_warned_of_once_a_minute | deviation (agreed, user 2026-12-20): the caps |
| S47 | dc:3424-3445 | A one-shot timer per delayed action; GNUWorld's cannot fail | `S`/timers.rs: a refused timer is retried at the next event (or the action run once due); the sweep re-armed at the next event if it has no timer; an armed action whose timer has not fired an hour after it was due is dropped with a WARN | observe::lost_timers_are_recovered | deviation (agreed, user 2026-12-20): dropping a long-lost timer's action |
| S48 | msg_S.cc 95; dc:546-548 | A netsplit (`removeServer`) posts no `EVT_QUIT`; a kill goes to `OnKill`, which passes no reason | core `UserQuit::hinted` false for a hintless removal; `S`/wire.rs `spam_quit`; R lib.rs (`UserKilled` not checked) | wire::a_netsplit_is_no_quit, wire::quit_reasons_are_checked_in_each_monitored_channel_the_user_was_in | same |
| S49 | dc:524, 3083 | A monitored channel counts whether enabled or not (only the map is consulted) | `S`/graph.rs `Graph::monitored`, `S`/mod.rs `Spam::evaluate` | wire::a_disabled_monitored_channel_is_still_checked | same |
| S50 | dc:3168-3176 | `last_triggered_*` is written only for a text with a channel | `S`/mod.rs `Fire::monitored_id` | engine::a_private_message_is_evaluated_against_every_rule, store::a_fire_records_the_rule_in_its_channel | same |
| S51 | dc:593-597 | The spam check runs before command dispatch, so a command to the bot from a non-operator is scored as PRIVMSG | R lib.rs (`spam_message` before `commands::dispatch`) | wire::command_text_is_checked_as_a_privmsg | same |
| S52 | dc:3322 | An action's type is the binding's (`spam_rule_actions.action_type`), not the action's | `S`/report.rs `resolve` | report::actions_resolve_with_overrides_and_defaults | same |
| S53 | dc:3466-3472 | A GLINE on `*@<numeric IP>` whatever the address | `S`/wire.rs `spam_execute` (an address the state lacks or cannot parse: no G-line, logged) | wire::an_actor_without_an_address_is_not_glined | deviation (agreed, user 2026-12-20): the queue needs an address |
| S54 | sqlSpamEvent.cc 25, 52; doc/dronescan.sql | `repeat_min_count` is 2 unless set | migrations/0001_init.sql (DEFAULT 2, NOT NULL) | store::the_spam_tables_load_in_gnuworlds_order | same |
| S55 | dc:3408 (`Message`) | The `[S]` line goes out whole (cut by the line limit) | `S`/wire.rs `spam_fire`; R console.rs `log` splits at 400 bytes with the log sink's prefix counted (each part a record the sink posts whole); the spy's line `split_lines`, 400 bytes | wire::a_long_report_line_is_split, console::tests::a_long_line_is_split_into_records_the_sink_posts_whole | deviation (agreed, user 2026-12-20), with the phase 1-3 console rule (400-byte splits) |

Status tally (S1-S55): same 39 (S1-S3, S5, S8-S14, S16, S18-S22, S24, S26, S29-S41,
S44, S48-S52, S54), deviation (agreed, decision 1) 3 (S4, S6, S7), deviation (proposed) 9 (S15, S17, S23, S25, S27,
S46, S47, S53, S55), missing 3 (S28, S42, S43: phase 6), new 1 (S45), mismatch 0.

After phase 6: S28, S42 and S43 same; missing 0.

After the user's decisions (2026-12-20): S21 same, now decided (aligned with GNUWorld, the WARN kept).

After the user's second round (2026-12-20): deviation (agreed) 9 (S15, S17, S23, S25, S27, S46, S47, S53, S55);
deviation (proposed) 0.

### Proposed deviations (phase 4, for the user)

1. S15, S27: orders RustWorld cannot reproduce (no P10 numerics; the state keeps channels as a set): cross-user
   participants in session order, a private text's channels in casefolded-name order.
2. S17: spent scores dropped by the 60 s sweep; GNUWorld's score map grows without bound.
3. S23: `last_triggered_*` written off the module's task, latest wins.
4. S25: sanitising by character on UTF-8 text.
5. S46: caps on the repeat tracking, 10 000 occurrences per text and 50 000 texts, the oldest dropped, a WARN at most
   once a minute.
6. S47: an action whose timer never fired is dropped an hour after it was due (refused timers are retried).
7. S53: no G-line for an actor without a parseable address.
8. S55: long `[S]` lines split at 400 bytes as the other console lines.

Decided by the user 2026-12-20 (second round): all eight agreed.

Asked of the user by the coordinator: whether rules of threshold 0 or less should be disabled (S21). Decided by the user
2026-12-20: aligned with GNUWorld, the firing kept with the WARN at load and REHASH (S21, P25: same).

## Phase 5: the SPAM commands (2026-12-20)

Built by the phase 5 builder; the independent audit of section 2 of the parity plan has not run yet. `SC` =
/Users/erik/Code/gnuworld/mod.dronescan/SPAMCommand.cc, `HC` = HELPCommand.cc, `C` = `R`/commands/spam (one file per
object: event.rs, rule.rs with rule_links.rs, action.rs, exclusion.rs, chan.rs; help.rs; mod.rs the dispatch and
helpers), `ST` = `R`/store (spam_write.rs, spam_links.rs). Tests are under `R`/commands/tests (`spam::…`,
`spam_event::…`, `spam_rule::…`, `spam_action::…`, `spam_exclusion::…`, `spam_chan::…`, `info::…`) and
`C`/tests.rs (`commands::spam::tests::…`). Each test cites the GNUWorld lines it pins.

| # | GNUWorld (file:line) | Behaviour | RustWorld (file) | Test | Status |
|---|---|---|---|---|---|
| P1 | dc:289; SC:2351-2394 | SPAM alone answers `SYNTAX: SPAM <EVENT\|…> <verb> ...`; objects EVENT/E, RULE/R, ACTION/A, EXCLUSION/EX, SPYCLIENT/S, CHAN/C in any case; an unknown object gets the object usage line; each object without a verb its usage | `C`/mod.rs `spam_command`, each object's `handle` | spam::spam_answers_its_usage_and_its_objects_usages, spam::objects_and_verbs_take_their_abbreviations | same |
| P2 | SC:2354; libgnuworld/StringTokenizer.cc 71-170 | Words split at spaces; a `"` at a word's start opens a run keeping spaces, `\"` in it is `"`, other backslashes kept, the closing `"` dropped and the word goes on; empty words (and `""`) dropped | `C`/mod.rs `tokenize` | commands::spam::tests::the_tokenizer_is_gnuworlds_with_quotes, spam::quoted_words_keep_their_spaces_and_quotes, spam_rule::rule_addaction_and_remaction (`""` is no word) | same |
| P3 | levels.h 50-51; SC:111-118; dc:636-647 | SPAM checks no level itself; each verb checks 300 (LIST, SHOW) or 750 (the rest) and answers "Access denied."; the check comes before the words are counted; an unknown verb or object is answered at any level | R commands/mod.rs (SPAM at `level::ANY`), `C`/mod.rs `denied`, `READ`, `WRITE` | spam::reads_need_300_and_writes_750, commands::tests::commands_are_found_in_any_case_and_have_gnuworlds_levels | same |
| P4 | SC:62-71 and each handler's verb tests | Verb abbreviations: A, D, L everywhere they do not collide; ACTION and EXCLUSION take S for SET; EVENT, RULE and CHAN have no S; CHAN has no D; RULE's AE, RE, AA, RA, AC, RC | each object's `handle` | spam::objects_and_verbs_take_their_abbreviations | same |
| P5 | SC:142-170 | EVENT, RULE and ACTION found by name in any ASCII case, the first by id | `C`/mod.rs `find_event`, `find_rule`, `find_action` | spam_event::event_list_and_show_are_gnuworlds (SHOW PILL), spam_rule::rule_addevent_and_remevent (R E) | same |
| P6 | SC:309-344, 347-392 | Targets: comma-separated names in any case (`chan` = 5, `ctcp` = 192, `all` = 255), empty names skipped, an unknown name or no bit refused; printed `all` or the names in GNUWorld's order, `(none)` | `C`/mod.rs `parse_target`, `target_string`, `invalid_target` | commands::spam::tests::targets_parse_as_gnuworlds, …::targets_print_as_gnuworlds, spam_event::event_set_refuses_as_gnuworld | same |
| P7 | SC:406-446 | EVENT LIST: header, two lines per event (`%-22s`, `%-14s`, `%-5ds`, `unlimited`, `none`), TEXT_REPEAT's two extra lines, `(none)`, footer; "No spam events defined." | `C`/event.rs `list` | spam_event::event_list_and_show_are_gnuworlds (expected lines printed by C-style `%` formatting) | same |
| P8 | SC:448-487 | EVENT SHOW: the lines, TEXT_REPEAT's CaseSens and repeat lines, `Requires: event 0 (none)`; usage; "Event '%s' not found." | `C`/event.rs `show` | spam_event::event_list_and_show_are_gnuworlds | same |
| P9 | SC:489-576 | EVENT ADD's refusals in order: usage under 9 words, type, target, `[max_occ]` only when not starting with `-` (so `-1` is an unknown option), `-rule`, `-repeat_count`, unknown option, TEXT_REPEAT without a count, a count on another type, an unknown rule | `C`/event.rs `add` | spam_event::event_add_refuses_as_gnuworld | same |
| P10 | SC:578-621; sqlSpamEvent.cc 22-26, 92-122 | EVENT ADD stores name, upper-cased type, target, param, atoi points and expiry, the max_occ and count, GNUWorld's defaults; links each `-rule` (warning on failure); replies with id and target and "Linked to rule(s): …"; a taken name in any case: "Failed to add spam event (duplicate name?)." | `C`/event.rs `add`, `ST`/spam_write.rs `insert_event`, spam_links.rs `link_event` | spam_event::event_add_stores_links_and_answers | same |
| P11 | SC:599-600 (compileEventRegex, no reply); SC:673-679, 720-726 ("Warning: … compile failed." and kept) | A pattern that does not compile: GNUWorld keeps it (it matches nothing) | `C`/mod.rs `pattern_error`: refused with `Regex compile failed: <error>` / `Exclusion regex compile failed: <error>`, nothing changed | spam_event::event_add_refuses_as_gnuworld, spam_event::event_set_refuses_as_gnuworld | deviation (agreed, decision 1; the texts are new) |
| P12 | SC:623-649 | EVENT DEL by name; usage; not found; "Spam event '%s' deleted." | `C`/event.rs `del`, `ST`/spam_write.rs `delete_event` | spam_event::event_del_removes_it_and_its_links | same |
| P13 | SC:638-647 | EVENT DEL leaves its `spam_rule_events` entries and the `requires_event_id` pointing at it in GNUWorld's memory (RULE LIST shows `[n]?` until REHASH; the database cascades) | `ST`/spam_write.rs `delete_event` drops them from the cache too | spam_event::event_del_removes_it_and_its_links | fixed (agreed, user 2026-12-20): kept fixed: memory and database part |
| P14 | SC:651-745 | EVENT SET: usage under 5 words, not found, the field in lower case, every field (name, description, param, target, case_sensitive (TEXT_REPEAT only, GNUWorld's text otherwise), points, point_expiry, max_occurrence, requires_event_id by name or `none`/empty, enabled, repeat_crossuser, repeat_min_count, repeat_exclusion_regex), yes = `1`/`yes`/`true` exactly, numbers by atoi, the value empty without a sixth word; "Event %d: %s set to '%s'."; "Failed to update event %d (duplicate name?)." | `C`/event.rs `set`, `ST`/spam_write.rs `update_event` | spam_event::event_set_changes_every_field, spam_event::event_set_refuses_as_gnuworld | same |
| P15 | sqlSpamEvent.cc 71, 105; sqlSpamAction.cc 57-61, 82-85; sqlSpamRuleAction.cc 51-54 | Database writes: a negative max_occurrence, duration, rand_min, rand_max or override is written as NULL (GNUWorld's "none"); an empty reason, reason override or exclusion pattern as NULL | `C`/event.rs, action.rs, rule_links.rs (`None`) | spam_event::event_set_changes_every_field, spam_action::action_set_changes_every_field, spam_rule::rule_addaction_and_remaction | same |
| P15a | SC:702, 1535-1541; sqlSpamEvent.cc 71; sqlSpamAction.cc 57-61 | Memory: GNUWorld's object keeps the negative number (and the empty string) it was set to until REHASH, while the database holds NULL; every reader treats both as none | the cache holds `None`, as the database does | spam_event::event_set_changes_every_field, spam_action::action_set_changes_every_field (the cache equals a fresh load) | fixed (agreed, user 2026-12-20): kept fixed: memory and database agree |
| P16 | SC:689-697; dc:2510-2536 | SET case_sensitive does not recompile the TEXT_REPEAT exclusion pattern: it keeps its old case until REHASH or a SET of the pattern | `C`/mod.rs `relink` rebuilds the graph, so the pattern takes the new case at once | spam_event::event_set_changes_every_field | deviation (agreed, user 2026-12-20) |
| P17 | doc/dronescan.sql (no CHECKs); SC:1455-1463, 1533-1536; HC:221 | GNUWorld stores any integer for point_expiry, repeat_min_count and delay, and 0 for max_occurrence, duration and the duration override; 0001's CHECKs refused them (GNUWorld's own `SPAM ACTION ADD kill_now KILL 0 "Spam" 0`) | migrations/0002_spam_values.sql drops or relaxes those CHECKs | spam_action::action_add_and_list_are_gnuworlds, spam_event::event_set_changes_every_field, spam_rule::rule_addaction_and_remaction | same (after 0002) |
| P18 | SC:765-848 | RULE LIST: the rule line (`%-25s`, `%-5d`, `%-3s`, `%-4s`, `%-8s`), Events (`(pts_ovr:n)`), Actions (`[sra:n]name(TYPE dur:… delay:…)`, `def`), Excl-/Incl-Chans; "No spam rules defined." | `C`/rule.rs `list` | spam_rule::rule_list_and_show_are_gnuworlds | same |
| P19 | SC:850-930 | RULE SHOW: the lines, Chan exclusions/inclusions, Events (points override), Actions (`default`), `(none)` lines | `C`/rule.rs `show` | spam_rule::rule_list_and_show_are_gnuworlds | same |
| P20 | SC:1296-1338, 1046-1078 (`push_back`) | A new link or channel goes after the rule's others in memory (load order after REHASH) | `ST`/spam_links.rs `put_after_rule` | spam_rule::rule_list_and_show_are_gnuworlds (`#watch #b`) | same |
| P21 | SC:932-1009; sqlSpamRule.cc 22-25 | RULE ADD: usage, `-action` (repeatable, unknown option, missing name, unknown action), atoi threshold, defaults (allchans, CLIENT, BOT); links each action, "Warning: failed to link action '%s' (already linked)."; "Spam rule '%s' added with ID %d." and "Linked to action(s): …"; a taken name: "Failed to add spam rule (duplicate name?)." | `C`/rule.rs `add`, rule_links.rs `link_action` | spam_rule::rule_add_links_its_actions | same |
| P22 | SC:1011-1044 | RULE DEL by name; usage; not found; "Spam rule '%s' deleted." | `C`/rule.rs `del`, `ST`/spam_write.rs `delete_rule` | spam_rule::rule_del_removes_it_and_its_links | same |
| P23 | SC:1027-1040 | RULE DEL leaves the rule's channel list and the `wait_on_rule_id` pointing at it in GNUWorld's memory | `ST`/spam_write.rs `delete_rule` drops them from the cache too | spam_rule::rule_del_removes_it_and_its_links | fixed (agreed, user 2026-12-20): kept fixed |
| P24 | SC:1218-1294 | RULE SET: every field (name, description, threshold, wait_on_rule_id by name or `none`/empty, enabled, points_per upper-cased, score_globally, allchans, silent, report_source BOT/SPYCLIENT any case with GNUWorld's refusal); replies and failure texts | `C`/rule.rs `set`, `ST`/spam_write.rs `update_rule` | spam_rule::rule_set_changes_every_field, spam_rule::rule_set_refuses_as_gnuworld | same |
| P25 | SC:1240; dc:3165 | SET threshold takes any integer; 0 or below fires on every text in scope | `C`/rule.rs `set` | spam_rule::rule_set_changes_every_field (0, -5) | same (user 2026-12-20: aligned with GNUWorld, not refused) |
| P26 | SC:1255-1256 | SET points_per stores any word (anything but IP scores per client) | the schema's CHECK refuses all but CLIENT and IP: "Failed to update rule %d." | spam_rule::rule_set_refuses_as_gnuworld | deviation (agreed, user 2026-12-20): kept |
| P27 | SC:1259-1266 | SET allchans empties the rule's channel list, even to the same value; GNUWorld deletes before the commit and ignores the delete's result | `ST`/spam_write.rs `update_rule` (`clear_channels`, one transaction) | spam_rule::rule_set_changes_every_field | same (atomic here) |
| P28 | SC:1046-1078, 243-258 | ADDEVENT: usage, rule, event, atoi override (negative is none), "Event '%s' linked to rule '%s' (points override: %d)."; a link already there: "Failed to link event %d to rule %d." | `C`/rule_links.rs `add_event` | spam_rule::rule_addevent_and_remevent | same |
| P29 | SC:1080-1125 | REMEVENT answers "unlinked" whether linked or not | `C`/rule_links.rs `rem_event` | spam_rule::rule_addevent_and_remevent | same |
| P30 | SC:1127-1171, 266-305 | ADDACTION: overrides by position (atoi duration, reason, atoi delay), "already linked", "(sra id: %d)"; the binding copies the action's type and keeps it when the action's changes | `C`/rule_links.rs `add_action`, `link_action`; `ST`/spam_links.rs `link_action` | spam_rule::rule_addaction_and_remaction | same |
| P31 | SC:1173-1216 | REMACTION: "unlinked", "is not linked", "Failed to remove rule-action binding." | `C`/rule_links.rs `rem_action` | spam_rule::rule_addaction_and_remaction | same |
| P32 | SC:1296-1388 | ADDCHAN and REMCHAN: the channel in lower case, "already listed", "(duplicate?)", "was not found in rule '%s's list." | `C`/rule_links.rs `add_chan`, `rem_chan` | spam_rule::rule_addchan_and_remchan | same |
| P33 | SC:1408-1433 | ACTION LIST: `%-20s`, `%-8s`, `N/A`, `%-5d`, Reason `(none)` | `C`/action.rs `list` | spam_action::action_add_and_list_are_gnuworlds | same |
| P34 | SC:1435-1478; sqlSpamAction.cc 22-25 | ACTION ADD: usage, type, optional atoi duration (default 3600), reason, atoi delay, prefix_auto (default yes); "(duplicate name?)" | `C`/action.rs `add` | spam_action::action_add_and_list_are_gnuworlds | same |
| P35 | SC:1480-1505 | ACTION DEL | `C`/action.rs `del` | spam_action::action_del_removes_it_and_its_bindings | same |
| P36 | SC:1494-1501 | ACTION DEL leaves its bindings in GNUWorld's memory (RULE LIST shows `?`) | `ST`/spam_write.rs `delete_action` drops them | spam_action::action_del_removes_it_and_its_bindings | fixed (agreed, user 2026-12-20): kept fixed |
| P37 | SC:1507-1566 | ACTION SET: every field (name, action_type, duration, reason, delay, rand_min, rand_max, enabled, prefix_auto), its refusals and replies | `C`/action.rs `set` | spam_action::action_set_changes_every_field | same |
| P38 | SC:1583-1666 | EXCLUSION LIST (`%-4s %-9s %s`), ADD (type any case, "(duplicate?)"), DEL by atoi id | `C`/exclusion.rs | spam_exclusion::exclusion_add_list_and_del | same |
| P39 | SC:1668-1717 | EXCLUSION SET exclusion_type and value; "Failed to update exclusion %d." | `C`/exclusion.rs `set` | spam_exclusion::exclusion_set_changes_both_fields | same |
| P40 | SC:1965-1996, 1980-1986, 223-238 | CHAN LIST in lower-case name order, the header, `Ago` or `never`; SpyClnts the count of the channel's dedicated spies or `any`; Live the primary's stored nick (`-`), `+<nick>` for a second | `C`/chan.rs `list`, `Y`/mod.rs `live_status` | spam_chan::chan_list_and_show_are_gnuworlds, spam_spy::chan_addspy_and_remspy | same (spy columns closed in phase 6, Y31) |
| P41 | SC:1998-2029, 202-218 | CHAN SHOW; "Channel '%s' is not monitored." with the word as typed; SpyClients the dedicated nicks (a stale id skipped) or `any`; Live as LIST | `C`/chan.rs `show` | spam_chan::chan_list_and_show_are_gnuworlds, spam_spy::chan_addspy_and_remspy | same (closed in phase 6, Y31) |
| P42 | SC:2031-2074 | CHAN ADD: lower case, "already monitored", forcejoin and joinasservice only `1`/`yes`; joinasservice: the bot joins (`JoinChannel`: burst join, op); else a spy join within 0-300 s, or "Warning: no available spy client for %s." | `C`/chan.rs `add`, `start_watching`; `Y`/channels.rs `start_watching` | spam_chan::chan_add_watches_the_channel, `Y`/tests/channels.rs watching_starts_with_a_join_within_five_minutes | same (closed in phase 6, Y34) |
| P43 | SC:2076-2109 | CHAN DEL: parts the primary spy and cancels its joins, then deletes; the bot stays in a joinasservice channel | `C`/chan.rs `del`, `stop_watching` | spam_chan::chan_del_stops_watching, spam_spy::chan_del_and_set_disabled_part_the_spy | same (closed in phase 6, Y34) |
| P44 | SC:2160-2235 | CHAN SET: forcejoin, joinasservice, enabled, secondspyintervalmin (`default`, `-1` or empty clear; negative refused; atoi); enabled again: watched as ADD; disabled: the spy parts and its joins are cancelled | `C`/chan.rs `set` | spam_chan::chan_set_changes_every_field, spam_spy::chan_del_and_set_disabled_part_the_spy | same (closed in phase 6, Y34) |
| P45 | SC:2111-2158 | CHAN ENABLE/E and DISABLE, at 750 ("Access denied." below) | `C`/chan_spy.rs `enable` | spam_spy::chan_enable_and_disable_act_at_once, spam::reads_need_300_and_writes_750 | same (closed in phase 6, Y32, Y35) |
| P46 | SC:2237-2337 | CHAN ADDSPY/AS and REMSPY/RS, at 750 | `C`/chan_spy.rs `add_spy`, `rem_spy` | spam_spy::chan_addspy_and_remspy, spam::reads_need_300_and_writes_750 | same (closed in phase 6, Y33, Y35) |
| P47 | SC:1725-1951 | SPAM SPYCLIENT (S) and its verbs; LIST and SHOW at 300, the rest at 750 | `C`/spyclient.rs | spam_spy::spyclient_verbs_are_gnuworlds, spam::reads_need_300_and_writes_750 | same (closed in phase 6, Y30, Y35) |
| P48 | SC:669-745 and every SET/commit | GNUWorld changes its object first and keeps the change in memory when the database refuses it | `ST`: database first, the cache only once accepted | spam_event::event_set_refuses_as_gnuworld (name unchanged after the refusal), spam_rule::rule_set_refuses_as_gnuworld | fixed (agreed, user 2026-12-20): kept fixed |
| P49 | dc:2409-2536 (`relinkSpamGraph`, compiles) | A change reaches the engine at once (GNUWorld's engine reads the changed objects); scores and repeat tracking are kept (only REHASH forgets the repeats, dc:2369) | `C`/mod.rs `relink`, `S`/mod.rs `Spam::relink` | spam::the_engine_sees_each_change_at_once, spam::a_write_keeps_the_repeats_and_rehash_forgets_them | same |
| P50 | dc:636-641 (logCommandMessage); migration 012 (comlog) | Each command logged | R commands/mod.rs `record` (audit log and module log) | spam::spam_commands_are_audited | deviation (agreed: comlog replaced by the audit log) |
| P51 | sqlSpam*.cc `modified_by = NULL` (setModifiedBy(0)) | Who changed a row | the account in `modified_by`, `modified_at = now()` | — | deviation (agreed, plan decision 6: modified_by names the account) |
| P52 | HC:69-70, 75-361, 366-397, 452-461 | HELP lists SPAM with its description; HELP SPAM is the overview; HELP SPAM <section> (any case, whatever follows) the section, SPYCLIENT's too; an unknown section refused with the word as typed; the list ends "…  For SPAM: HELP SPAM [section]" | R commands/help.rs, `C`/help.rs | info::help_spam_and_its_sections_are_gnuworlds, info::help_lists_every_command | same |
| P53 | dc:2197-2206 | Reply lines cut at 511 bytes | R commands/mod.rs `send_lines` (split at 400) | — | deviation (agreed, user 2026-12-20) |
| P54 | doc/dronescan.sql: `spam_events.name`, `spam_rules.name`, `spam_actions.name` varchar(100); `spam_exclusions.value`, `monitored_channels.name`, `spam_rule_channels.channel_name` varchar(200); `spyclients` nickname 30, username 20, hostname 100, ip 45, realname 50, account 20, modes 20 (param, description, repeat_exclusion_regex, reason and the reason override are `text`); SC every "Failed to …" on a refused insert or commit | A value longer than its column is refused by GNUWorld's database: the command answers its "Failed to …" for that object and nothing changes | R store/limits.rs (checked by every SPAM insert and update before the database, counted in characters as PostgreSQL's varchar), migrations/0004_gnuworld_lengths.sql (the same as CHECKs, NOT VALID so older rows still load) | spam_limits::event_names_are_limited_to_100, rule_names_are_limited_to_100, action_names_are_limited_to_100, exclusion_values_are_limited_to_200, channel_names_are_limited_to_200, spy_client_fields_are_limited_as_gnuworlds (each ADD and SET at the limit and one over); store::tests::migration_0004_limits_the_columns_as_gnuworlds | same (user decision 2026-12-20: aligned with GNUWorld) |
| P55 | SC:522, 1066, 1456, 1645 and every `atoi`; glibc atoi = (int)strtol | Numbers read as C's `atoi`: leading whitespace skipped, an optional sign and the leading digits (0 without any), saturated to LONG_MAX/LONG_MIN out of range, then cut to the low 32 bits of an `int` | R cnum.rs `atoi`, `atoi_i32` | cnum::tests::atoi_reads_like_c, cnum::tests::atoi_i32_reads_like_c (`4294967297` → 1, `99999999999999999999` → -1, `-99999999999999999999` and `-9223372036854775808` → 0) | same |
| P56 | SC:400, 747-748; 757-760, 1390-1394; 1402, 1568; 1577, 1719; 1958-1960, 2342-2345; 2388-2391 | The usage lines without a verb and the unknown-verb lines of EVENT, RULE, ACTION, EXCLUSION and CHAN (each lists that object's verbs and abbreviations, the verb as typed), and the unknown-object line | each object's `handle`, `C`/mod.rs `spam_command` | spam::spam_answers_its_usage_and_its_objects_usages, spam::objects_and_verbs_take_their_abbreviations, spam::reads_need_300_and_writes_750, spam_rule::rule_list_and_show_are_gnuworlds, spam_action::action_add_and_list_are_gnuworlds, spam_exclusion::exclusion_add_list_and_del, spam_chan::chan_spy_verbs_wait_for_phase_6 | same |
| P57 | SC:669-670, 1236-1237, 1525-1526 | SET name with no value writes an empty name; no word can name the row again (the tokenizer drops `""`), so SHOW, SET and DEL cannot reach it until the database is edited | `C`/mod.rs `empty_name`, called by event.rs, rule.rs, action.rs `set`: refused with "Name cannot be empty.", nothing changes | spam_event::set_name_without_a_value_is_refused | deviation (agreed, user 2026-12-20) |
| P58 | SC:2041-2048, 2168-2174 | CHAN ADD and SET take any word as the channel; a quoted name with a space or comma would reach the protocol layer on a joinasservice join | `C`/chan.rs `channel_name`: a name not starting with `#` or holding a space, comma or control character is refused with "Invalid channel name." | spam_chan::chan_add_and_set_refuse_names_that_are_no_channel | deviation (agreed, user 2026-12-20) |
| P59 | every `%-Ns` (e.g. SC:419-422, 1985-1986) | C pads by bytes | Rust's `{:<N}` pads by characters: a non-ASCII name lines up differently | — | deviation (agreed, user 2026-12-20) |
| P60 | SC:1603-1634, 1668-1717 | EXCLUSION values are not validated (any word, for any type) | `C`/exclusion.rs | spam_exclusion::exclusion_set_changes_both_fields (an empty value) | same |
| P61 | SC:1296-1388, 1603-1717 (no relinkSpamGraph) | ADDCHAN, REMCHAN and the EXCLUSION writes change the maps the engine reads, so GNUWorld needs no relink | `C`/mod.rs `relink` after them | spam::the_engine_sees_each_change_at_once (EXCLUSION ADD and DEL) | same (same result) |
| P62 | every "Failed to …" reply; sql*.cc `elog` | Any database error gets the command's "Failed to …" text (with "(duplicate name?)" or "(duplicate?)" where GNUWorld has it); the cause goes to the error log | `C`/mod.rs `log_failure` (WARN in the module log) | spam_event::event_set_refuses_as_gnuworld, spam_rule::rule_set_refuses_as_gnuworld, spam_exclusion::exclusion_set_changes_both_fields | same |
| P63 | SC:2088-2107; dc monitoredChannelSpyClientsMap | CHAN DEL leaves the channel's spy list (`monitoredChannelSpyClientsMap`) in GNUWorld's memory while the database cascades; EXCLUSION DEL removes it from GNUWorld's list as here | `ST`/spam_links.rs `delete_monitored`, `delete_exclusion` drop the row from the cache (the spy list is not cached before phase 6) | spam_chan::chan_del_stops_watching, spam_exclusion::exclusion_add_list_and_del | fixed (agreed, user 2026-12-20): kept fixed, like P13, P23, P36 |

Status tally (P1-P63 and P15a, 64 rows): same 46 (P1-P10, P12, P14, P15, P17-P22, P24, P25, P27-P35, P37-P44, P49,
P52, P55-P57, P60-P62; P40-P44 with their spy parts missing until phase 6), fixed (proposed) 6 (P13, P15a, P23, P36,
P48, P63), deviation (agreed) 3 (P11, P50, P51), deviation (recorded, to confirm) 1 (P53), deviation (proposed) 5
(P16, P26, P54, P58, P59), missing 3 (P45, P46, P47: phase 6), mismatch 0.

After phase 6: P40-P47 same, with their spy parts; missing 0.

After the user's decisions (2026-12-20): same 45 (P57 out), fixed (agreed) 6 (P13, P15a, P23, P36, P48, P63),
deviation (agreed) 5 (P11, P50, P51, P26, P57), deviation (proposed) 4 (P16, P54, P58, P59).

After the user's second round (2026-12-20): same 46 (P54 in: aligned with GNUWorld), deviation (agreed) 9 (P11, P50,
P51, P26, P57, P16, P53, P58, P59), deviation (proposed) 0.

### Proposed deviations (phase 5, for the user)

1. P16: SET case_sensitive recompiles the TEXT_REPEAT exclusion pattern at once; GNUWorld's keeps the old case until
   REHASH.
2. P26: points_per other than CLIENT or IP is refused by the schema's CHECK (GNUWorld stores any word, and anything
   but IP scores per client). Decided by the user 2026-12-20: kept.
3. P54: names and values are not limited to GNUWorld's 100 and 200 characters.
4. Refusing a rule threshold of 0 or below (P25): decided by the user 2026-12-20, aligned with GNUWorld (not refused;
   such a rule fires on every text in scope, with the WARN at load and REHASH).
5. Fixed GNUWorld bugs: memory and database no longer part on a refused write (P48), on a negative value (P15a), nor
   after EVENT, RULE, ACTION and CHAN DEL (P13, P23, P36, P63). Decided by the user 2026-12-20: kept fixed.
6. Phase 6 note: CHAN ENABLE and DISABLE are built in phase 6 (P45).
7. P58: CHAN ADD and SET refuse a name that is no channel's ("Invalid channel name.").
8. P59: padding by characters, not bytes; proposed to accept.
9. P57: SET name with no value. Decided by the user 2026-12-20: refused ("Name cannot be empty."), nothing changes.

Decided by the user 2026-12-20 (second round): P16, P58 and P59 agreed, P53 (400-byte splits) agreed; P54 aligned with
GNUWorld: names and values limited as GNUWorld's tables limit them, refused with GNUWorld's failed-write reply.

## Phase 6: spy clients (2026-12-20)

Built by the phase 6 builder and audited (2026-12-20); the audit's findings are fixed below (B1-B3: Y39, Y29, Y45;
M1: Y9; M2: Y3; the kill backoff and console lines: Y43, Y44; corrected citations and statuses: S43, Y2, Y12, Y15,
Y16, Y23, Y29; new rows Y40-Y42). `Y` = `R`/spy
(mod.rs the bookkeeping, select.rs, channels.rs, life.rs, wire.rs), `C` and `ST` as in phase 5 (`C`/spyclient.rs,
`C`/chan_spy.rs, `ST`/spies.rs). Tests: `Y`/tests (`select::…`, `channels::…`, `life::…` pure; `wire::…` through
`handle` on a database; `events::…` the module's wiring) and `R`/commands/tests/spam_spy.rs (`spam_spy::…`). In the
`wire`, `events` and `spam_spy` tests the network has no service grant, so an introduce is refused by the core; the
spies' sessions are landed in the test host's pool, so their acts are recorded. The pure tests check what is asked,
`apply::…` what it becomes on the host channel.

| # | GNUWorld (file:line) | Behaviour | RustWorld (file) | Test | Status |
|---|---|---|---|---|---|
| Y1 | dc:2703-2725, 2776-2797, 2351-2387; doc/dronescan.sql 39-57, 424-428 | The spy table by id and the dedicated lists by channel, then spy, loaded at start and by REHASH; every GNUWorld column has its place in 0001 (`spy_clients`, `monitored_channel_spy_clients`), so no migration 0003 | `ST`/spies.rs, `R`/store/spam.rs `SpamTables::load` | spam_spy::spyclient_verbs_are_gnuworlds, spam_spy::chan_addspy_and_remspy (the cache equals a fresh load) | same |
| Y2 | dc:3573-3608 | A taken nick takes `nick<1-99>`; once 200 suffixes were drawn GNUWorld gives up ("Could not find a free nick … after 200 attempts."), even when the 200th was free; "Nick collision for %s - using %s instead." unless another enabled spy off the network has a free nick | `Y`/life.rs `introduce` (taken: in the state or asked for by another spy) | life::a_taken_nick_takes_a_suffix | same |
| Y3 | dc:3610-3644 | The client: nick, ident, host, IP (one that does not parse: `AAAAAA`, 0.0.0.0, dc:3615-3622), real name, modes; logged in to its account (UserLogin with the account ID) | `Y`/life.rs `introduce` → `UserSpec` (0.0.0.0, which ircu3 takes for the unknown address, p10 `ip_text`; the account needs `account.set`; `tls: false`) | life::a_spy_is_introduced_as_stored, apply::effects_become_host_requests | same, but deviation (agreed, user 2026-12-20): the spy is introduced logged in to its account name with no account ID (ID 0: `UserSpec` carries the name only, the adapter sends `account_id: 0` and ircu3 applies it as given) |
| Y4 | dc:3646-3662 | Introduced: joins the console with `spyClientsJoinConsole`, `spyClientsChannel` if set (only if the channel exists, `server.cc` 2817-2821), and its personal quit is armed | `Y`/life.rs `landed` | life::a_landed_spy_joins_its_channels_and_arms_its_quit | same (on landing: the introduce is asynchronous) |
| Y5 | dc:400-420, 3670-3681 | At burst every enabled spy is introduced, then each enabled channel that is not joinasservice gets a join within 0-10 s, or "[SpyClient] No available spy client for %s at burst (%s)." | `Y`/life.rs `ready`, `settle`; `Y`/channels.rs `burst`; R lib.rs (`Ready` after a link) | life::ready_introduces_the_spies_then_schedules_the_channels, channels::the_burst_schedules_each_channel | deviation (agreed, user 2026-12-20): the channels are scheduled once every spy asked for has landed or been refused (GNUWorld's introduce is synchronous) |
| Y6 | dc:3696-3753 | Leaving a channel: a primary promotes the second spy; else a cooldown of `randRejoin` and, for a lost primary with replacement, a join in that range; a second spy needs no replacement | `Y`/channels.rs `untrack` | channels::leaving_a_channel_promotes_or_cools_down_and_replaces | same |
| Y7 | dc:3756-3770 | Part (only where it is), no replacement | `Y`/channels.rs `part` | channels::a_spy_parts_only_where_it_is | same |
| Y8 | dc:3773-3809 | Detach (disable, delete, REHASH): parts every channel without replacement, quits "Spy client disabled", personal quit cancelled, not introduced again | `Y`/life.rs `detach` | life::a_detached_spy_parts_and_quits_for_good | same; a spy on its way is quit when it lands |
| Y9 | dc:3829-3907 | Candidates: stale ids skipped, disabled, not live, cooldown (pruned when spent), +i/+k/full +l/+r without account/ban unless forcejoin (dc:3875-3884, nothing else); the first idle, else the least loaded unless idle is required; never excludeId | `Y`/select.rs `select_from` (`join_allowed`, its `+Z` refusal and a membership left aside) | select::an_idle_spy_comes_first_then_the_least_loaded, select::disabled_and_cooling_spies_are_passed_over, select::the_channels_join_rules_hold_unless_forcejoin (`+Z` not refused) | same; bans are matched by the server's matcher (the hidden host too), per the plan |
| Y10 | dc:3909-3976 | The dedicated list first, from a random place; then the general pool without any channel's dedicated spies; the diagnostic from the pool's tally | `Y`/select.rs `select` | select::dedicated_spies_come_first_and_stay_out_of_the_pool, select::the_dedicated_list_starts_at_a_random_place | same |
| Y11 | dc:3996-4036 | doSpyClientJoin: nothing for a stopped, gone or disabled channel or one with a live primary; "[SpyClient] No available spy client for %s (%s)."; the spy joins and is the primary | `Y`/channels.rs `do_join` | channels::a_join_makes_the_best_spy_the_primary | same |
| Y12 | dc:4033-4035, 4235-4240; server.cc 2817-2821 | A join of a channel that does not exist sends nothing, yet the spy is recorded as its primary (or second, dc:4235-4240), so the retry never comes | `Y`/channels.rs `join` (nothing recorded, in `do_join` and `check_second_joins`) | channels::a_channel_that_does_not_exist_is_not_joined_nor_recorded, channels::a_second_spy_is_not_recorded_in_a_channel_that_does_not_exist | fixed (agreed, user 2026-12-20): kept fixed: the retry sweep joins it once it exists |
| Y13 | dc:4041-4077 | Joins after a random delay, cancelled by channel; none for a stopped channel | `Y`/channels.rs `schedule_join`, `cancel_joins`; `Y`/mod.rs `tick`, `next_due`; `Y`/wire.rs `arm` (one module timer for the earliest) | channels::scheduled_joins_run_when_due_and_can_be_cancelled, wire::the_timer_runs_the_due_joins | same |
| Y14 | dc:4080-4093 | The eight quit reasons, the duplicate kept | `Y`/mod.rs `QUIT_REASONS` | life::a_personal_quit_comes_back | same |
| Y15 | dc:4096-4141 | Personal quit at a random time in [spyClientQuitMinSec, spyClientQuitMaxSec]: quit with a random reason, retired (channels replaced), introduced again on the next tick | `Y`/life.rs `schedule_quit`, `personal_quit`, `gone` | life::a_personal_quit_comes_back | deviation (agreed, user 2026-12-20): introduced again once the network reports it gone (its nick is free only then) |
| Y16 | dc:508-518, 4160-4190 | Killed, G-lined, collided, split, any quit not its own: retired (each channel promotes or schedules a replacement) and introduced again on the next tick | `Y`/life.rs `gone` (`PoolEvent::Gone`, any reason), `return_delay`, `pool_resync` | life::a_spy_gone_otherwise_is_replaced_and_comes_back_after_a_backoff, life::a_pool_resync_reconciles_the_spies, wire::a_killed_spy_is_replaced | deviation (agreed, user 2026-12-20): kept: introduced again after the backoff of Y44; after a split the introduce waits for `Ready` |
| Y17 | dc:4198-4241 | Every minute: an enabled channel (not joinasservice, not stopped) with a primary and no second gets an idle spy other than the primary, once per interval (channel minutes ≥ 0, else the default; ≤ 0 never); first try at once; the second stays until it leaves | `Y`/channels.rs `check_second_joins` | channels::a_second_spy_joins_once_per_interval, channels::a_second_spy_must_be_idle | same (the default in seconds from `second_spy_join_interval`) |
| Y18 | dc:4253-4278 | Every minute: an enabled channel without a live primary is retried, at most every 300 s | `Y`/channels.rs `check_missing_joins` | channels::a_channel_without_a_primary_is_retried_every_five_minutes | same |
| Y19 | dc:362-366, 1157-1169 | The two sweeps every 60 s from attach | `Y`/wire.rs `arm_spy_sweep`, `on_spy_sweep` | — | deviation (agreed, user 2026-12-20): skipped while the link is down (not RUNNING), where no spy is live and no line can be sent |
| Y20 | dc:1118-1121, 1145-1148, 4287-4306 | Shutdown and unload: every spy quits with a random reason, no part | `Y`/life.rs `shutdown` (`NetEvent::Shutdown`, which the core sends on unload, reload and process shutdown alike) | life::shutdown_quits_every_spy | same (user 2026-12-20: random reasons at unload too). Only spies the module could not quit itself (its inbox full when the `Shutdown` came, or its task aborted after the shutdown grace) are quit by the core, with its reason |
| Y21 | dc:4314-4382 | After REHASH: spies gone or disabled detached ("[SpyClient] Detached spy client id %d (removed or disabled in DB)."), new ones introduced, orphaned channels a join in 0-10 s or "[SpyClient] No available spy client to take over %s after removal (%s)." | `Y`/life.rs `resync`, R commands/info.rs `rehash_command` | life::rehash_resyncs_the_spies, spam_spy::rehash_resyncs_the_spies | same |
| Y22 | dc:864-929 | A kicked spy: "[SpyClient] %s was kicked from %s by %s (%s)." (`<server>`); 24 h window; at 2 the channel stops ("Stopping monitoring of %s after %d spy client kicks in 24h.") and a promoted second parts; else a replacement in 300-1500 s or "No available spy client to replace %s in %s (%s)." | `Y`/channels.rs `kicked`, `Y`/wire.rs `on_spy_kick` | channels::kicks_are_reported_and_two_in_a_day_stop_the_channel, channels::a_kick_after_a_day_starts_a_new_window, channels::a_stopped_channel_parts_its_promoted_second_spy, wire::a_kick_of_a_spy_is_reported | same |
| Y23 | dronescan.h:711; dc:901 (insert), read at dc:3999, 4043, 4208, 4264, 4359, never erased | A stopped channel stays stopped until the module is loaded again; ENABLE does not restart it | `Y`/mod.rs `stopped` | channels::kicks_are_reported_and_two_in_a_day_stop_the_channel | same |
| Y24 | dc:478-485, 797-804, 822-829, 3536-3546 | A channel message counts for the primary spy only; with no primary on the network for every spy on the channel | `S`/wire.rs `spam_message` (`seen_by`), `Y`/mod.rs `is_primary` | wire::only_the_primary_spy_counts_and_is_named | same |
| Y25 | msg_P.cc 48-115; dc:786-791 | The bot on the channel counts too, apart from the spies (twice when both are there) | `S`/wire.rs `spam_message` (an empty `seen_by` is the bot) | wire::the_pseudo_user_and_the_primary_both_count | same |
| Y26 | dc:452-458, 773-779, 847-853 | PRIVMSG, NOTICE and CTCP to a spy count from anyone, operators too; no command, no CTCP reply | `S`/wire.rs `spam_message`, R lib.rs (no dispatch) | wire::a_message_to_a_spy_is_checked_and_never_a_command | same |
| Y27 | dc:3354-3375 | The detector: the spy that saw it, else the channel's primary, else the bot | `S`/wire.rs `spam_fire` | wire::only_the_primary_spy_counts_and_is_named, wire::the_pseudo_user_and_the_primary_both_count | same |
| Y28 | dc:3396-3409 | `report_source` exactly `SPYCLIENT`: sent as the witness when it is in the console channel, else as the bot | `S`/wire.rs `spam_fire` (the spy's PRIVMSG, logged under the console's excluded `log` sub-target so the core does not post it again), `S`/mod.rs `Fire::report_spy` | wire::report_source_spyclient_speaks_as_the_spy_in_the_console (both paths) | same |
| Y29 | dc:516-531; server.cc 2763-2777; Network.cc 333-362 | Spies' quits not checked (the departing spy has no channels left: see S43) | `S`/wire.rs `spam_quit`, `Y`/mod.rs `was_spy` (`owns` at quit time: the core reports the quit before the pool's `Gone`; a spy gone while still in the state is remembered until its quit) | wire::a_spys_quit_is_not_checked (both orders, nothing left behind) | same |
| Y30 | SC:1725-1950, 172-197 | SPYCLIENT LIST, SHOW, ADD (modes `+i` unless given), DEL (detach first), ENABLE/E, DISABLE, SET (each field; enabled change introduces or detaches); all digits is an id; every text | `C`/spyclient.rs, `ST`/spies.rs | spam_spy::spyclient_verbs_are_gnuworlds | same; the database first, the cache only once accepted (as P48) |
| Y31 | SC:1980-2021, 202-238 | CHAN LIST and SHOW spy columns | `C`/chan.rs | spam_spy::chan_addspy_and_remspy | same |
| Y32 | SC:2111-2158 | CHAN ENABLE/DISABLE: written, then watched (a join in 0-300 s or the warning; the bot joins a joinasservice one) or parted and its joins cancelled; "Monitored channel '%s' %s." | `C`/chan_spy.rs `enable` | spam_spy::chan_enable_and_disable_act_at_once | same |
| Y33 | SC:2237-2340 | CHAN ADDSPY/REMSPY: the channel in lower case, nick lookup only, their texts; no spy moves | `C`/chan_spy.rs | spam_spy::chan_addspy_and_remspy | same |
| Y34 | SC:2063-2067, 2092-2100, 2213-2231 | CHAN ADD, DEL and SET enabled act on the spies at once | `C`/chan.rs `start_watching`, `stop_watching` | spam_spy::chan_del_and_set_disabled_part_the_spy, spam_spy::chan_enable_and_disable_act_at_once | same |
| Y35 | SC:111-118, levels.h 50-51 | SPYCLIENT LIST and SHOW at 300, the other spy verbs at 750, "Access denied." below, before the words are counted | `C`/spyclient.rs, `C`/chan.rs | spam::reads_need_300_and_writes_750 | same |
| Y36 | — | The grant: `channel.join` (forcejoin), `account.set` (spy accounts), `extra_pseudo_users` = `max_spy_clients` + 1, any nick, `+i` | R grant.rs, R config.rs `max_spy_clients` | tests::the_manifest_declares_presence_events_scopes_and_notes, rustworld grant::the_docs_quote_the_commands_output | new (plan); `max_spy_clients` is not a GNUWorld key; the spies' modes in the grant are `+i` only: deviation (agreed, user 2026-12-20) |
| Y37 | — | A nick the network refuses all the same (a race with the state) is asked again with a suffix, up to three times | `Y`/life.rs `refused` | life::a_refused_nick_is_asked_again_with_a_suffix | new (GNUWorld's synchronous check cannot race) |
| Y38 | — | Across a hot upgrade the pool's users are carried, but the spies' tags are not | `Y`/state.rs `SavedSpies` (the whole bookkeeping, H6); `Y`/life.rs `landed` (a carried spy kept, a leaving one quit again), `refused` (`hot upgrade` asked again), `ready` (a spy no longer enabled detached); `Y`/channels.rs `burst` (a covered channel skipped) | `Y`/tests/handover.rs (all), `Y`/tests/wire.rs the_spies_are_kept_across_a_hot_upgrade | new (closed in phase 7, H6) |
| Y39 | — | A join or quit the core does not take: a join is recorded when asked, so one the core refused is dropped at once, and the minute's sweep drops a primary or second spy not among the channel's members 60 s after it was put there (then the retry joins again); a refused quit is asked again by the sweep until the spy is gone | `Y`/channels.rs `join_failed`, `drop_absent`; `Y`/mod.rs `sweep`, `quit_failed`; `Y`/wire.rs `apply` (`Failure`) | channels::a_spy_missing_from_the_members_is_joined_again, channels::a_join_the_core_refused_is_dropped_at_once, life::a_refused_quit_is_retried_by_the_sweep, apply::refusals_come_back_as_failures | new (port-only: GNUWorld's joins and quits are synchronous; agreed, user 2026-12-20) |
| Y40 | dc:555-575, 1666-1730 | A spy's own live join goes through the drone and join-flood accounting, as any join (GNUWorld's `postJoin` with `JoinKind::Join`) | R lib.rs (every `Live` join) | — | same (untested) |
| Y41 | dc:864-912 | A kick of a spy counts toward the two-kick stop in any channel, the console and the spy clients channel too | `Y`/channels.rs `kicked` | — | same (untested) |
| Y42 | dc:797-804, 3536-3546 | A channel message in the console or the spy clients channel, which have no primary, is checked for every spy on it (fail-open) | `S`/wire.rs `spam_message` | wire::only_the_primary_spy_counts_and_is_named (no primary) | same |
| Y43 | — | The core refusing an introduce: no room left in the grant (`TooMany`), or the spy invalid (`Invalid`: nick, ident, host, modes) is said in the console; so is a lasting refusal by the network (e.g. `service: invalid account name` for an account IRCu cannot hold, ircu3 0e3bad5e; `a_refused_nick_is_asked_again_with_a_suffix`), each as well as logged | `Y`/life.rs `spawn_failed` | life::no_room_and_an_invalid_spy_are_said_in_the_console | new (port-only; agreed, user 2026-12-20) |
| Y44 | dc:4177-4189 (next tick) | A spy gone unasked comes back after 10 s, doubled for each repeat within five minutes, at most five minutes, so a spy killed on sight does not loop | `Y`/life.rs `return_delay`, `Y`/mod.rs `tick` | life::a_spy_gone_otherwise_is_replaced_and_comes_back_after_a_backoff | deviation (agreed, user 2026-12-20): kept |
| Y45 | — | A user landed under a tag the module dropped (a spy detached on its way) and reported only by a pool resync is quit; a detach settles a pending burst | `Y`/life.rs `pool_resync`, `detach` | life::a_pool_resync_reconciles_the_spies, life::a_detach_settles_the_burst | new (port-only; agreed, user 2026-12-20) |

Status tally (Y1-Y45, after the audit's findings): same 32 (Y1-Y4, Y6-Y11, Y13, Y14, Y17, Y18, Y21-Y35, Y40-Y42;
Y3 with a proposed deviation on the account ID), fixed (proposed) 1 (Y12), deviation (proposed) 6 (Y5, Y15, Y16, Y19,
Y20, Y44), new 5 (Y36, with a proposed deviation on the spies' modes; Y37, Y39, Y43, Y45), missing 1 (Y38: phase 7),
mismatch 0. After phase 7: Y38 new (closed by H6); missing 0. Closed from earlier phases: S28, S42, S43, P40-P47 (same).
After the user's decisions (2026-12-20): fixed (agreed) 1 (Y12), deviation (agreed) 3 (Y3, Y16, Y44), deviation
(proposed) 3 (Y5, Y15, Y19); Y20 same (spies quit with random reasons at unload too, which the code already did).
After the user's second round (2026-12-20): deviation (agreed) 6 (Y3, Y5, Y15, Y16, Y19, Y44); Y36's `+i` grant and
the port-only Y39, Y43, Y45 agreed; deviation (proposed) 0.

### Proposed deviations (phase 6, for the user)

1. Y3: the spy's account ID is not sent (the core's `UserSpec` has the account name only). Decided by the user
   2026-12-20: spies are introduced without an account ID.
2. Y5: at `Ready` the channels are scheduled once the spies have landed or been refused.
3. Y12 (fixed): a channel that does not exist is not recorded as covered, so the retry joins it later. Decided by the
   user 2026-12-20: kept fixed.
4. Y15: a spy's personal quit returns once the network reports it gone. Y16 and Y44: a spy gone unasked returns
   after 10 s, doubled per repeat within five minutes, at most five minutes (decided by the user 2026-12-20: kept).
5. Y19: the minute sweeps do nothing while the link is down.
6. Y20: withdrawn. The core sends `Shutdown` on unload and reload as well, so the spies quit with random reasons
   there too, as the user wants (2026-12-20).
7. Y39, Y43, Y45 (port-only): refused joins and quits are dropped or retried; no room and invalid spies are said in
   the console; a user landed under a dropped tag is quit.
8. Y36: the grant allows the spies `+i` only; a spy stored with other modes is refused by the network.
9. The plan's "immediate joins": GNUWorld schedules a channel's spy join within 0-300 s on ADD, ENABLE and SET
   enabled, and ADDSPY and REMSPY move no spy; that is what is built (parts are immediate).

Decided by the user 2026-12-20 (second round): Y5, Y15 and Y19 agreed (2, 4, 5), Y39, Y43 and Y45 agreed (7), Y36's
`+i` grant agreed (8).

## Phase 7: import, hot upgrade, docs, milestone (2026-12-20)

Built by the phase 7 builder and audited (2026-12-20); the audit's findings are resolved in the rows below. GNUWorld has no hot upgrade, so the H rows have
no GNUWorld line: they are new behaviour, checked against the plan (decision 8) and docs/modules.md "Hot upgrade".
`I` = `R`/import (mod.rs users and exceptional channels, spam.rs the rest, source.rs the reading), tests in
`I`/tests.rs (`import::tests::…`) against a GNUWorld-shaped source built from doc/dronescan.sql; `H` = `R`/state.rs,
tests in `R`/state/tests.rs (`state::tests::…`) and `Y`/tests/handover.rs (`handover::…`).

| # | GNUWorld (file:line) | Behaviour | RustWorld (file) | Test | Status |
|---|---|---|---|---|---|
| H1 | — | `save_state` / `restore_state`: MessagePack with named fields, format 2 (format 1 still read, H7); a format this build does not know, or bytes that do not decode, are refused and change nothing (the core then starts the module fresh); `init` applies the state after the tables load, since loading the spam graph forgets the repeat tracking (dc:2369) | `H` `encode`, `decode`, `Dronescan::save`, `restore`, `apply_restored`; R lib.rs `save_state`, `restore_state`, `init` | state::the_state_survives_a_round_trip, state::bytes_this_build_cannot_read_change_nothing, state::tests::carried::a_state_of_format_1_still_restores | new |
| H2 | dc:805 (`droneChannels`) | The active list is carried; the calibration at the first `Ready` after the upgrade leaves its channels out of the check (they are not reported again); later checks are as before. The calibration and the client scores are made again at `Ready` (plan decision 8) | `H` `apply_restored`; R detect.rs `end_of_burst` (`skip_active_once`) | state::a_carried_drone_channel_is_not_reported_again | new |
| H3 | dc:357, `glineQueue`, `recentlyGlinedIps` | The G-line queue and the recently G-lined IPs are carried (the IPs by age, so the 120-second window goes on) | `H`; R flood/gline.rs `GlineQueue::waiting`, `restored` | state::the_state_survives_a_round_trip | new |
| H4 | `spamScoreMap`, `repeatTrackMap`, `pendingSpamActionTimers` (dc:2826-3445) | The spam scores, the repeat tracking (capped as S46 on restore) and the delayed actions are carried; each action is armed again, or run when due, at the first event after the upgrade (the refused-timer path of S47); saved and restored within bounds: 50 000 texts (those expiring last) and 50 000 scoring buckets (the most recently scored), 100 000 occurrences across each (the newest; 10 000 per text, as live), so a save fits the core's 2 s | `H`; R spam/repeats.rs `Repeats::restored`, `H` `SAVE_MAX_TEXTS`, `SAVE_MAX_SCORES`, `SAVE_MAX_OCCURRENCES`, `bound_repeats`, `bound_scores`; `R`/spam/repeats.rs `RepeatEntry::keep_newest` | state::the_state_survives_a_round_trip, state::a_due_action_runs_at_the_first_event, state::the_saved_spam_state_is_bounded | new; plan decision 8 said "scores restart empty", the phase 7 brief asked for them to be carried, which is built; kept (agreed, user 2026-12-20) |
| H5 | STATUSCommand.cc 50 | STATUS's start is carried, so the uptime goes on across the upgrade (M21) | `H` (`started_ms`) | state::the_state_survives_a_round_trip | new |
| H6 | — | The spies' bookkeeping is carried: live, spawning, leaving, former, primaries and seconds, covers, cooldowns, kick windows, stopped channels, pending joins and personal quits, the sweeps' last tries, the joins awaiting confirmation (Y39), the quits to retry (Y39), the returns and each spy's kill backoff (Y44), the tag counter (moved past every tag in use). After the first `Ready` the core's announcements are met: `Landed` for a carried spy keeps it; `Gone` retires it and it returns after its backoff; `Refused` with `hot upgrade` asks it again under its own nick, waiting 10 s while a client of it (quit by the core just before the `Ready`) still holds the nick, with a suffix only if it holds it still; `Landed` for a spy whose quit was asked before the upgrade quits it again; a carried spy deleted or disabled meanwhile is detached at the `Ready`; the burst schedules no join for a channel whose primary is on the network; a carried channel deleted, disabled or made joinasservice meanwhile is left at the `Ready` (its primary and second part, its pending joins are cancelled); a carried spy deleted after the upgrade parts and quits | `Y`/state.rs; `Y`/life.rs, channels.rs | handover::the_bookkeeping_survives_a_round_trip, handover::a_carried_spy_is_kept_when_it_is_announced_again, handover::a_carried_spy_gone_in_the_upgrade_comes_back, handover::a_spy_pending_at_the_upgrade_is_introduced_again, handover::a_leaving_spy_announced_again_is_quit_again, handover::a_carried_spy_no_longer_enabled_is_detached_at_ready, wire::the_spies_are_kept_across_a_hot_upgrade, handover::a_carried_channel_no_longer_watched_is_left_at_ready, handover::a_pending_spy_waits_for_its_old_client_to_leave, wire::a_spy_carried_across_a_hot_upgrade_is_deleted_and_quits | new (closes Y38) |
| H7 | — | Carried (format 2): what SET changed (CC, CM, NM and the test variables as the words given, replayed over the new file's settings, so a setting SET did not change takes the new file's value; SET GL, on only while the new file's `jc_gline_enable` is true), the join windows with their per-IP tables, the nick counts and the cross-channel tracker (its records by age, so `jc_joins_per_ip_time` goes on, and its pending list); bounded: 50 000 join windows (most joins) and 50 000 nick counts (highest), 100 000 sessions across the windows (newest), 50 000 per-IP records across the windows (most joins), 50 000 tracker records (newest) and pending IPs, 100 000 tracker names, SET words up to 512 bytes and 16 variables. Format 1 still restores, without them. Not carried: the calibration and client scores (made again at `Ready`), the periodic timers (armed afresh by `init`; a handed-over one is ignored when it fires) | R drone/changes.rs `SetChanges`, `Settings::set_cc`, `set_margin`, `set_variable`, `replay`; commands/drone.rs (SET records, SET GL); flood/saved.rs `Floods::save`, `restore`, `bound_windows`, `bound_nicks`, `bound_tracker`; `H` `STATE_VERSION` 2, `STATE_VERSION_V1`, `decode`, `apply_restored`; R lib.rs `handle` (only the timers this instance armed count) | state::tests::carried::what_set_changed_survives_a_hot_upgrade, set_gl_on_needs_the_new_file, the_flood_counters_survive_a_hot_upgrade, a_state_of_format_1_still_restores, set_changes_are_bounded; flood::tests::saved::a_flooded_window_and_the_tracker_round_trip, the_saved_windows_are_bounded, the_saved_nick_counts_and_tracker_are_bounded, a_restored_record_keeps_its_age; commands::tests::drone::set_keeps_what_it_changed_for_a_hot_upgrade; commands::tests::flood::set_gl_turns_glines_off_and_on | new (user 2026-12-20) |
| H8 | — | After a restore the gauges `drone_channels_active` and `gline_queue_length` show the handed-over state from `init` on | `H` `set_gauges`; R lib.rs `init` | state::the_gauges_show_the_handed_over_state | new |
| I1 | doc/dronescan.sql 1-11; sqlUser.cc 20-25 (`user_name` only) | GNUWorld's users have no account ID; RustWorld's are identified by account and account ID (decision 5), never bound on first use. A user with an ID given by `--account-id <account>=<id>` (the manual override) is imported with it; every other is written to `import_pending` (migration 0003: account, level, `last_seen`, `created`, `last_updated(_by)`) and listed as pending, resolved by the module (I9). Forced, a user without an ID the target has already is updated in place, its ID kept. A name that is no account's or a level of 0 or less is skipped; an ID given for an account no GNUWorld user has is listed and not used, and an account given with different IDs is listed, none used, its user pending; `flags` (unused) left out | `I`/mod.rs `import_users`, `pend_user`, `Report::pending`; R bin/dronescan-import.rs `account_id` | import::a_gnuworld_database_is_imported, import::a_user_without_an_account_id_is_left_pending, import::without_account_ids_every_user_is_pending, import::a_forced_run_updates_a_resolved_user_in_place, import::a_forced_second_run_changes_nothing, dronescan-import tests::account_ids_are_account_equals_a_positive_id | deviation (agreed, decision 5; the pending users and `--account-id` decided by the user 2026-12-20) |
| I2 | — | One transaction, a dry run that rolls it back, a non-empty target refused unless `--force`, upserts by natural key (account, casefolded channel, lower(name), lower(nick), type and value, rule and event or action), so a forced rerun changes nothing: an update keeps the target's `modified_at` / `updated_at` where GNUWorld's is 0 (never set), and `last_seen` where GNUWorld has none; nothing deleted. GNUWorld's ids kept where the target does not use them, a row that cannot keep its id taking one past both sides' highest; no sequence touched before the commit, then each set to its table's highest id (`setval(..., max, true)`, an empty table's left alone), so a dry run leaves nothing but the migrations; `requires_event_id` and `wait_on_rule_id` follow the imported ids | `I`/mod.rs `run`, `I`/spam.rs `free_id!`, `settle_sequences`, `secs_or_keep!` | import::a_dry_run_writes_nothing, import::a_forced_second_run_changes_nothing, import::ids_the_target_uses_are_left_to_it, import::forced_runs_keep_the_timestamps, import::sequences_move_only_on_a_commit | new (as ccontrol-import); the audit's mismatch (a forced rerun rewrote timestamps; a dry run advanced sequences) resolved |
| I3 | dc:3042, 3403 | `points_per` other than exactly `IP` is written `CLIENT`, `report_source` other than exactly `SPYCLIENT` is written `BOT`: how GNUWorld reads them | `I`/spam.rs `import_rules` | import::a_gnuworld_database_is_imported (`client`, `bot`) | same (the schema's CHECK of P26 needs one of the two words) |
| I4 | sqlSpamEvent.cc 71, 105; sqlSpamAction.cc 41, 57-61; SC:2168-2174 | A negative `max_occurrence`, `duration`, `rand_min`, `rand_max`, override or `second_spy_join_interval_min` is GNUWorld's "none": written as NULL, as the SPAM commands write it | `I`/mod.rs `none_if_negative` | import::a_gnuworld_database_is_imported | same |
| I5 | GNUWorld migrations 002, 014; doc/dronescan.sql | Rows RustWorld's schema cannot hold are skipped and listed: an event type not in GNUWorld's HEAD (pre-002 names), an action type other than GLINE or KILL (REPORT, removed by 014), an exclusion type GNUWorld does not have, a target outside 0 to 255, a monitored channel whose name is no channel's (P58), a name, nick or monitored channel taken under another case (`#Foo` and `#foo`), links to rows left out; a `requires_event_id` or `wait_on_rule_id` pointing at a row left out is written as none and listed | `I`/spam.rs | import::a_gnuworld_database_is_imported | deviation (agreed, user 2026-12-20): GNUWorld would load such rows and ignore them at run time |
| I6 | REMEXCEPTIONALCHANNELCommand.cc | Exceptional channels by RFC 1459 casefold, the first of two names differing only in case kept | `I`/mod.rs `import_channels` | import::a_gnuworld_database_is_imported | same as the minor recorded deviation (casefold keys) |
| I7 | doc/dronescan.sql (`fakeclients`, `comlog`) | Not imported: `fakeclients` (gone, decision 3) and `comlog` (LASTCOM reads the audit log) | `I`/mod.rs `NOT_IMPORTED` | import::a_gnuworld_database_is_imported (the summary) | gone (agreed) |
| I8 | sqlSpam*.cc `modified_by` (a users id) | `created_by` and `modified_by` name the GNUWorld user's account; timestamps of 0 are now; a rule's channel is written in lower case, as GNUWorld's ADDCHAN stores it (SPAMCommand.cc 1309; REMCHAN compares exactly) | `I`/spam.rs `account_of`, `secs_or_now!` | import::a_gnuworld_database_is_imported (`#LATER` stored as `#later`) | deviation (agreed, P51) |
| I9 | — | The module resolves the pending users at its first `Ready` after it loads, and after a REHASH (at once while the network is up, else at the next `Ready`): an account that is a user already is left as it is (no second row); a client logged in to the account with a non-zero ID gives it (the delivery's state); else `ctx.account_id` (the policy backend, then the channel service via XQUERY ISUSER when `[member] channel_service` is set), each lookup in a spawned task whose result comes back down the `Resolver`'s channel, taken by a 1 s poll timer while any is outstanding, so the module never waits for one; a resolution asked for while one runs (REHASH) starts after it; a result of another resolution, or for an instance unloaded, is dropped. Found: the user is added with that ID, its level and GNUWorld's fields, the row dropped, `[I] [Import] Added ...` in the console and the log, and an `IMPORTUSER` audit record. Not found, or no answer: not added, the row dropped, `[W] [Import] Did not add <account> (level <n>): <why>.`. A database failure leaves the row for the next try. The grant gains `account.lookup` and `query.xquery` | R pending.rs `resolve`; store/pending.rs `pending_users`, `adopt_pending`, `drop_pending`; lib.rs `handle` (`pending_users_due`, the `Resolver`'s timer); commands/info.rs `rehash_command`; grant.rs | commands::tests::pending::a_pending_user_logged_in_now_is_added_with_its_id, a_pending_user_is_added_with_the_looked_up_id, a_pending_user_with_no_account_is_dropped, a_pending_user_nobody_can_answer_for_is_dropped, a_pending_user_that_is_a_user_already_is_not_added_twice, adopting_an_existing_user_inserts_nothing, pending_users_are_resolved_at_the_first_ready_and_by_rehash, a_rehash_before_the_first_ready_leaves_them_to_it, a_lookup_that_never_answers_does_not_stall_the_module, a_rehash_during_a_resolution_waits_for_it; rustworld grant::the_docs_quote_the_commands_output | new (user decision 2026-12-20: "use if online, prompt cserv if online, don't add if neither") |
| D1 | — | docs/mod/dronescan.md complete (setup, grant, access, every command, the spam engine, spies, SPAM, timers, hot upgrade, the importer, parity decisions, differences with the proposed ones marked, metrics); examples/modules/dronescan.toml and the example's disabled `[[module]]`; docs/metrics.md rows for the spam families; README; after the audit: the durations that may be 0 (`recalibrate_interval`, `second_spy_join_interval`), the phase 7 proposals (H4, H7, I1, I5) in "Proposed deviations, awaiting the user's decision", the uptime across a hot upgrade, the save's bounds, the dry run leaving no trace | docs | rustworld grant::the_docs_quote_the_commands_output, cli::check_config_accepts_every_shipped_config_without_warnings | new; the audit's mismatch (the doc gaps) resolved |
| MS1 | — | Milestone: the cloner's 20 clones on `#rw-clones` are reported as a drone channel after RESET (test config `vote_cutoff = 10`: COMMONREAL alone) | crates/rustworld/tests/milestone/dronescan.rs `dronescan_stage` | milestone (ignored; needs irc-up) | new; passed on the first run (2026-12-20) |
| MS2 | — | Milestone: a spy client joins a monitored channel the pseudo-user is not on, and a text there gives the `[S]` line naming it; across the hot upgrade it stays (no QUIT), still reports, and STATUS's uptime goes on by at least the time between its two readings; deleted, it parts the channel (bob, sharing no channel with it any more, sees the PART, not its QUIT, as GNUWorld's detachSpyClient parts first) and leaves the network (WHOIS 401) | same, `dronescan_after_upgrade` | milestone | new; first run (2026-12-20, ircu3 7842a729): all passed but the deletion check, which looked for a QUIT bob could not see; check corrected, rerun pending |
| MS3 | — | Milestone: a GLINE rule removes the client that said its text (a `GATEWAYIP *` exclusion keeps the G-line to that client's `user@ip`) | same | milestone | new; passed on the first run (2026-12-20) |

Status tally (H1-H8, I1-I8, D1, MS1-MS3, 20 rows, after the audit's findings): same 3 (I3, I4, I6), new 12 (H1-H6,
H8, I2, D1, MS1-MS3, with Y38 closed by H6), deviation (agreed) 3 (I1, I7 gone, I8), deviation (proposed) 2 (H7, I5;
and I1's `--account-id`), missing 0, mismatch 0 (I2 and D1, mismatches in the audit, resolved). MS1 and MS3 passed on
the first milestone run; MS2's last check is corrected and awaits the rerun.

After the user's decisions (2026-12-20), with I9 (21 rows): new 13 (I9 added), deviation (agreed) 3 (I1 with
`--account-id` and the pending users, I7 gone, I8), deviation (proposed) 2 (H7, I5); H4 agreed (kept).

After the user's second round (2026-12-20): new 14 (H7 now new behaviour), deviation (agreed) 4 (I1, I5, I7 gone, I8),
deviation (proposed) 0.

### Proposed deviations (phase 7, for the user)

1. H7: SET's changes, the flood windows and the calibration are not carried across a hot upgrade.
2. H4: the spam scores are carried, as the phase 7 brief asked, where plan decision 8 had them restart empty. Decided
   by the user 2026-12-20: kept.
3. I1: `dronescan-import --account-id <account>=<id>`, since GNUWorld's dronescan stores no account IDs. Decided by the
   user 2026-12-20: kept as a manual override; a user without one is pending and resolved by the module (I9).
4. I5: source rows RustWorld's schema cannot hold are skipped and listed rather than carried.
5. H6: a spy pending at the freeze whose old client still holds its nick waits 10 s for it before it is asked again
   (a suffix only if the nick is held still).

Decided by the user 2026-12-20 (second round): Y5, Y15, Y19, Y36 (`+i`) and Y39, Y43, Y45 agreed; I5 agreed; H7 replaced
by new behaviour: SET's changes, the flood counters and the cross-channel tracker are carried (format 2).

## User decisions (2026-12-20)

On the proposed deviations (docs/mod/dronescan.md moves each from "awaiting the user's decision" to the parity
decisions or the differences):

1. Importer users (I1, I9): "use if online, prompt cserv if online, don't add if neither". `--account-id` stays as a
   manual override; a user without one goes to `import_pending` (migration 0003) and the module resolves it at its
   first `Ready` and after REHASH: the ID of a client logged in to the account, else `ctx.account_id` (the policy
   backend, then the channel service); found, the user is added and audited; not found or unanswered, not added; the
   row is dropped either way, said in the console and the log. The grant gains `account.lookup` and `query.xquery`.
2. Empty names (P57): SPAM EVENT, RULE and ACTION SET `<x>` name with no value is refused ("Name cannot be empty.") and
   nothing changes: deviation (agreed).
3. Threshold of 0 or less (S21, P25): aligned with GNUWorld: the firing kept, the WARN at load and REHASH kept: same.
4. Kept: the spy kill backoff (Y16, Y44); the fixed GNUWorld bugs (P13, P15a, P23, P36, P48, P63, Y12: kept fixed);
   `points_per` limited to CLIENT and IP (P26); the spam scores and repeat tracking carried across a hot upgrade (H4).

The other proposed deviations were decided in the second round below.

## User decisions (2026-12-20, second round)

1. P54: aligned with GNUWorld. SPAM names and values are limited as GNUWorld's `varchar` columns limit them
   (doc/dronescan.sql; `text` columns stay unlimited); a longer value is refused with GNUWorld's reply for the failed
   write of that object and nothing changes; enforced by the store before every SPAM write and by migration 0004's
   CHECKs. P54 is same.
2. H7: new behaviour. What SET changed (test variables, CC, CM, NM, SET GL), the join and nick counters and windows and
   the cross-channel tracker are carried across a hot upgrade (state format 2, bounded; format 1 still restores without
   them). The calibration is still made again at the link.
3. Agreed: P16, P58, Y19, I5; the phase 1-3 minor ones (the G-line ID counter not shared, missing config keys default,
   extra config validation, exceptional channels by RFC 1459 casefold, the users cache always reloads); S15, S27
   (orders), S17, S23, S25, S46, S47, S53, S55 and P53 (400-byte splits), P59, Y5, Y15, Y36, Y39, Y43, Y45.

No proposed deviation is open.

## Console through the core's log channel (2026-12-22)

User decision 2026-12-22: the console channel becomes the instance's log channel, posted by the core's irc sink, as
mod.ccontrol's msgchan (ccontrol ledger 1, M8). `CS` = `R`/console.rs.

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| L1 | dc:2125-2160 (`log`: `[D] `/`[I] `/`[W] `/`[E] ` and the text, a `Message` to the console when at least `consoleLevel`); dc:417, 885, 909, 922, 3599, 3606, 4017, 4341, 4378 (`[SpyClient]` lines) and 3403-3409 (the `[S]` line), `Message`s to the console whatever `consoleLevel`; LASTCOMCommand.cc:71 (`log(ERR)`); `elog` elsewhere | The console's lines | The manifest declares `console_channel` as a `LogChannel`, every record of the instance but the sub-targets `log`, `event` (the whole spam report, `dronescan-event.log`), `action` (`spam-action.log`) and `command` (the commands given and the operators refused for want of a user: GNUWorld's `lastcom` and error log). The rule: only `CS` `log` logs under the instance's own target, for what GNUWorld posted to its console: its `log()` lines at their level (LASTCOM's query failure at ERROR), its `[S]` and `[SpyClient]` messages at WARN, and the `[Import]` outcomes (I9). Everything else (GNUWorld's `elog`, or no counterpart: refused acts, failed writes, timers, uncompilable patterns, zero thresholds) goes through `CS` `log_only` under `log`; a test fails on any other `log_event` without a sub-target. `CS` `log` splits a line so that each record with the sink's prefix fits 400 bytes (S55). A `SPYCLIENT` report its spy sends (Y28) is logged under `log`. The sink posts as `[LEVEL] module::<instance>: <text>`: queue, sanitising, rate limit, drop reports, server notices while the pseudo-user is away (the grant gains `server.notice`), `[logging]` levels capped by `[core.log] level` or `[core.log.channel."<console_channel>"] level`. `console_level` is refused, naming `[core.log] level`. Stays direct: command replies (to the user), the topic, the `+o`, INVITE, a SPYCLIENT report from its spy | `CS` `log_channel`, `log`, `log_only`, `EXCLUDED`, `LOG_ONLY`; R lib.rs `manifest`; config.rs (`console_level`); spam/wire.rs `spam_fire`; spy/wire.rs `apply`; commands/mod.rs `COMMAND_TARGET`; commands/info.rs (LASTCOM); grant.rs; crates/rustworld/tests/milestone/dronescan.rs (`DS_WARN`) | console::tests::the_log_channel_is_the_console_without_the_excluded_sub_targets, console::tests::log_records_the_line_at_its_level, console::tests::log_only_lines_stay_out_of_the_console, console::tests::only_console_log_reaches_the_console, console::tests::a_long_line_is_split_into_records_the_sink_posts_whole, config::tests::console_level_is_refused_naming_core_log_level, tests::the_manifest_declares_presence_events_scopes_and_notes, commands::tests::command_records_stay_out_of_the_console, spy::tests::apply::effects_become_host_requests, the console tests through `testlog` (detect, flood, spam, spy, commands); milestone MS1-MS3 (rerun pending) | deviation (agreed, user 2026-12-22, as ccontrol's M8): the format, the sink's handling and `[core.log]` for `consoleLevel` |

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

Minor ones, agreed by the user 2026-12-20:
- the G-line ID counter is not shared with other modules;
- missing config keys default instead of failing (`Require`);
- extra config validation;
- console and reply lines split at 400 instead of truncated at 511 and 512 (S55, P53; a console line's 400 bytes
  include the log sink's prefix since 2026-12-22, L1);
- exceptional channels keyed by RFC 1459 casefold;
- the users cache always reloads.

Recorded elsewhere:
- a G-line on an IP names the IP as the state has it (`*@::2`), where GNUWorld used its printed text (`*@0::2`); an
  IPv6 address `ircd_ntoa` prints wrongly is so G-lined as itself (docs: a fixed GNUWorld bug);
- the nick-change checks and the nick flood counter (M5, user decision 2026-12-19).

Agreed by the user 2026-12-22:
- the console channel is the instance's log channel, posted by the core's irc sink (`[LEVEL] module::<instance>:`
  lines, `[core.log] level` for `consoleLevel`, the `[S]` and `[SpyClient]` lines as WARN records, only what GNUWorld
  posted to its console reaching it), as mod.ccontrol's msgchan (L1).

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

- The C++ transcription for the golden tests (`tests/parity/`, plan §3) exists for the spam engine only
  (`tests/parity/dronescan_spam.py`, phase 4); the golden tests of phases 2 and 3 were worked by hand.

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
- the console topic (the prefixes until 2026-12-22, L1);
- opInConsole;
- config defaults;
- the network acts' sources.
