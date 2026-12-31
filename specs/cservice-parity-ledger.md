# mod.cservice parity ledger

One section per phase of the port (specs/2026-12-23-mod-cservice-port.md). Each row traces one behaviour to GNUWorld's
source, its port and its test. The deviations, with their statuses, are in specs/cservice-deviations.md; a row whose
status is a deviation names it.

Paths:
- `cs` = /Users/erik/Code/gnuworld/mod.cservice/cservice.cc; other GNUWorld files are named as they are, under
  /Users/erik/Code/gnuworld (`mod.cservice/` omitted for its files).
- `R` = crates/mod-cservice/src. Tests are named by path under `R` (`…::tests::…`), or by file under
  crates/rustworld/tests.

Status values: same, deviation (Dn or Pn of the deviations file), fixed (a GNUWorld bug, fixed, awaiting the user),
gone (not ported), later (a later phase completes it; a command of a later phase is answered as GNUWorld answers an
unknown command until then), new (RustWorld's own, no GNUWorld counterpart).

## Phase 1: crate, config, texts and dispatch (2026-12-23; corrected after the audit)

### Config (task 1)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| C1 | cs:6937-6946, 6952-6990, cservice_confvars.h; bin/cservice.example.conf | Every kept key; GNUWorld `Require`s each, the port defaults each to the example's value | R config.rs `RawConfig`, `Config` | config::tests::defaults_are_gnuworlds_example | deviation (P9) |
| C2 | cs:6973-6974 | `min_supporters` at most `required_supporters` | R config.rs `Config::parse` | config::tests::gnuworlds_clamps_apply | same |
| C3 | cs:6987-6988 | `day_seconds` at least 1 | R config.rs `Config::parse` | config::tests::gnuworlds_clamps_apply | same |
| C4 | cs:6979-6985, cservice_config.h | `enable_totp`; the build switches `ALLOW_HELLO`, `USE_SETMAXLOGINS`, SET TOTP as keys, off | R config.rs | config::tests::every_switch_defaults_off | deviation (D12-D15) |
| C5 | example.conf 210-231, 244, 392-393 | Keys of features not ported refused, naming the key | R config.rs `REFUSED`, `check_refused` | config::tests::unported_keys_are_refused_naming_them; cservice_config.rs an_unported_gnuworld_key_is_refused_naming_it | deviation (D3, D5, D7, D17; P1) |
| C6 | example.conf 6-28, 155, 219, 251, 311, 395 | sql_*, the identity keys, `webrelay_interval`, `preload_user_days`, `connection_retry_total`, `reject_app_on_userfraud`, prometheus_* refused | R config.rs `REFUSED` | config::tests::unported_keys_are_refused_naming_them | deviation (P1) |
| C7 | example.conf 378 | `chanfix_servername` unset by default | R config.rs | config::tests::defaults_are_gnuworlds_example, config::tests::the_example_file_is_the_defaults | deviation (P14) |
| C8 | cs:270-274 | The database is required | R lib.rs `no_database` | tests::init_needs_core_database | same (the pool is `[core.database]`) |
| C9 | - | The module registered as kind `cservice` | crates/rustworld/src/modules.rs | rustworld modules::tests::the_registry_holds_the_built_in_modules | new |
| C10 | example.conf 69; cs:2622-2632, 2937-2941, 2974 | `update_interval` kept (180): the judge's traffic pass and the OPLIST requests, no polling | R config.rs | config::tests::defaults_are_gnuworlds_example | deviation (P10); later (phase 12) |
| C11 | example.conf 148; cs:2928-2935, 2489-2502 | `connection_check_frequency` kept (10): the reop pass | R config.rs | config::tests::defaults_are_gnuworlds_example | deviation (P10); later (phase 5) |

### Schema check and texts (task 3)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| T1 | doc/cservice.sql 91-117, 775-781 | The tables and columns read exist; the first missing named; nothing created or altered | R store/schema.rs | store::tests::the_schema_check_passes_on_gnuworlds_schema_and_names_what_is_missing, store::tests::first_missing_goes_in_order | new (decision 1) |
| T2 | cs:6914-6931, 6901-6909, cservice.h 187 | `variables` loaded, names without case; `asInt` is `atoi` | R store/texts.rs `Texts::load`, `variable`, `variable_int`, `atoi` | store::tests::the_texts_load_with_gnuworlds_counts, store::tests::atoi_reads_as_c | same |
| T3 | cs:2106-2115, cservice.h 712 | `languages` by code | R store/texts.rs | store::tests::the_texts_load_with_gnuworlds_counts | same |
| T4 | cs:2117-2133 | `translations` by (language, response), first row wins | R store/texts.rs | store::tests::the_texts_load_with_gnuworlds_counts (4334) | same |
| T5 | cs:2049-2058, cservice.h 727 | `help` by (language, topic), first row wins (998 of 1003 rows) | R store/texts.rs | store::tests::the_texts_load_with_gnuworlds_counts | same |
| T6 | cs:2064-2101 | `getResponse`: the user's language, English, the caller's text, GNUWorld's own | R store/texts.rs `Texts::response` | store::tests::response_falls_back_as_get_response | same |
| T7 | cs:2021-2037 | `getHelpMessage`: topic, `SET <topic>`, in the user's language | R store/texts.rs `Texts::help` | store::tests::help_by_topic_and_language | same |
| T8 | cs:2039-2040 | English fallback of a missing topic | R store/texts.rs `Texts::help` | store::tests::help_by_topic_and_language, commands::tests::help_for_a_french_client | fixed (P2; no visible effect on the shipped data) |
| T9 | client.h 759 (`formatMessage`) | A response's `%s`, `%i`, `%d`, `%.2f`, `%%` filled | R store/texts.rs `fill` | store::tests::fill_replaces_conversions_in_order | same |
| T10 | cs:297-311; 2665, 2796, 2877 | The database server's time offset, measured at load; GNUWorld measures it again at every poll | R store/mod.rs `Store::open`, lib.rs `current_time` | (every DB test opens the store); sync::tests::the_reconcile_remeasures_the_offset | same (phase 2: measured again at every reconcile, Y8) |
| T11 | cs:2137-2160 | `rehashMOTD` | - | - | gone (D19) |
| T12 | - | One function reloads the texts (REHASH, phase 10) | R store/mod.rs `reload_texts` | store::tests::response_falls_back_as_get_response | new |
| T13 | cs:6914-6931, 2106-2135, 2049-2058 (`GetValue`, raw bytes) | Text columns read as the database's bytes, UTF-8 where valid, else Latin-1: a `SQL_ASCII` database of Latin-1 loads | R store/texts.rs `decode`, `Texts::load` | store::tests::texts_load_from_a_sql_ascii_database_with_latin1_bytes, store::tests::decode_is_utf8_else_latin1 | same |
| T14 | src/server.cc 2280-2318 (bytes as stored) | Texts sent as UTF-8 | R dispatch.rs `notice` | store::tests::texts_load_from_a_sql_ascii_database_with_latin1_bytes | deviation (P11) |

### Dispatch, flood and ignores (task 5)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| F1 | cs:181-264, 85-87 | The command table with each kept command's flood points (CHANINFO's second registration, 219, replacing the first) | R dispatch.rs `COMMANDS` | dispatch::tests::each_kept_command_costs_gnuworlds_points | same |
| F2 | cs:189, 190, 192, 195-198, 200-202, 234-235, 256 | SEARCH, MOTD, RANDOM, NOTE, NOTES, W, OPERJOIN, OPERPART, QUOTE not registered | R dispatch.rs `COMMANDS` | dispatch::tests::unported_commands_are_not_registered | gone (D5-D10, D19) |
| F3 | cs:263-265 | HELLO only with `allow_hello` | R dispatch.rs `registered`, `lookup` | dispatch::tests::unported_commands_are_not_registered | deviation (D13) |
| F4 | cs:768-769, 560-569 | An ignored client gets nothing | R dispatch.rs `on_message`, flood.rs `is_ignored` | dispatch::tests::a_flooding_client_is_ignored_then_let_through | same |
| F5 | cs:771-775 | A line with no word: `Incomplete command`, no points | R dispatch.rs | dispatch::tests::an_empty_line_is_an_incomplete_command | same |
| F6 | cs:771, 781; libgnuworld/StringTokenizer.cc 71-170 | Words split on spaces only; the command word upper-cased; a line of a tab or a CR is an unknown command | R dispatch.rs `words` | dispatch::tests::words_are_split_on_spaces_only, dispatch::tests::secure_only_commands_are_refused_on_a_plain_path | same (P6 withdrawn) |
| F7 | cs:786-790 | LOGIN, NEWPASS, SUSPENDME on a plain path refused with GNUWorld's text, before the lookup, no points | R dispatch.rs `SECURE_ONLY` | dispatch::tests::secure_only_commands_are_refused_on_a_plain_path | same |
| F8 | cs:811-826 | An unknown command: flood checks with `PRIVMSG`, no answer, 3 points to the client and its IP | R dispatch.rs `UNKNOWN_POINTS` | dispatch::tests::an_unknown_command_is_silent_and_costs_three, commands::tests::motd_gets_no_answer | same |
| F9 | cs:827-843 | A registered command: flood checks with the whole line, then its points to the client and its IP | R dispatch.rs `on_message` | commands::tests::help_with_no_texts_and_the_points_of_landed_commands, dispatch::tests::an_unlanded_commands_relay_comment_is_its_first_two_words | same |
| F10 | - | A kept command of a later phase answered as an unknown command (but flood-checked with its line, as F9) | R dispatch.rs `CommandInfo::handler` | dispatch::tests::an_unknown_command_is_silent_and_costs_three | later (P5) |
| F11 | cs:583-592 | The flood window: after `flood_duration`, points, output and the IP's points cleared | R flood.rs `has_flooded` | flood::tests::the_window_resets_after_flood_duration | same |
| F12 | cs:597-640 | Above `input_flood`: points cleared, GNUWorld's notice, ignored | R flood.rs `has_flooded` | flood::tests::a_client_over_input_flood_is_ignored_with_gnuworlds_notice, dispatch::tests::a_flooding_client_is_ignored_then_let_through | same |
| F13 | cs:642-672 | The IP above five times `input_flood`: the friends' notice, ignored | R flood.rs `has_flooded` | flood::tests::per_ip_flood_ignores_the_clients_friends, dispatch::tests::per_ip_flood_through_dispatch | same |
| F14 | src/ip.cc 82-87, libgnuworld/misc.cc 413-443 | IP points by address, IPv6 by its /64 | R flood.rs `ip_key` | flood::tests::ipv6_points_are_kept_per_64 | same (P8: IPv6 text) |
| F15 | cs:705-759, 5942-5950 | Output flood by the bytes of every notice; above `output_flood` the notice, ignored | R flood.rs `has_output_flooded`, `sent`; dispatch.rs `notice` | flood::tests::output_flood_by_bytes, dispatch::tests::output_flood_by_bytes_through_dispatch | same |
| F16 | cs:602-606, 726-730 | Admins exempt | R flood.rs (`admin_level`), dispatch.rs `admin_level` (the admin level from phase 3, L14) | flood::tests::an_admin_is_exempt | same (closed in phase 4: the level is phase 3's L12, L14) |
| F17 | cs:614-624, 645-656, 740-749; libgnuworld/misc.cc 451-469 | The ignore: `createBanMask` of the client, an hour of database time, an existing mask kept | R flood.rs `ignore`, `ban_mask` | flood::tests::ban_masks_are_create_ban_mask, flood::tests::an_existing_ignore_keeps_its_end | same |
| F18 | cs:618, 647, 742 (`Silence`), 2242 (`UnSilence`); src/client.cc 519-528 | The mask silenced on the network from X; ircu matches an IPv6 /64 mask as a block | R dispatch.rs `tripped`, `silence` (`Action::Silence` from X), lib.rs `on_expire` (the removal); flood.rs `Trip::mask`, `expire`; X also drops a matching client's messages itself (flood.rs `is_ignored`, `mask_matches`) as a backstop; a refusal (the 25-entry cap) logged once at WARN; mesh-ircu3 dispatch.rs `silence_op` | flood::tests::a_trip_names_the_mask_to_silence, flood::tests::the_expiry_gives_the_masks_it_lifts, dispatch::tests::a_flooding_client_is_silenced_until_the_expiry, dispatch::tests::output_and_ctcp_floods_are_silenced, dispatch::tests::a_refused_silence_is_logged_once, flood::tests::a_client_over_input_flood_is_ignored_with_gnuworlds_notice, flood::tests::ignore_masks_match_ipv6_blocks; mesh-ircu3 tests/silence.rs a_silence_keeps_a_client_from_the_pseudo_user | same (P3 withdrawn 2026-12-26; the 25-entry cap until ircu3 rules 3) |
| F19 | cs:2236-2263, 2944-2953 | `expireSilence` on the expiry timer, every `expire_interval`, lifting ignores that ended | R flood.rs `expire`, lib.rs `on_expire` | flood::tests::the_ignore_is_lifted_by_the_expiry_after_an_hour, dispatch::tests::a_flooding_client_is_ignored_then_let_through | same |
| F20 | cs:634-638, 666-670, 751-753, 3164-3184 | `logAdminMessage` of the flood to `relay_channel` when FLOOD_MESSAGES is 1, with the first two words of the line | R dispatch.rs `tripped`, `log_admin_message`; flood.rs `comment` | dispatch::tests::a_flood_is_relayed_when_flood_messages_is_one, dispatch::tests::an_unlanded_commands_relay_comment_is_its_first_two_words | same |
| F21 | cs:883-904 | The command log record when `log_commands`: the command, its arguments (not for LOGIN, NEWPASS, SUSPENDME), the client, the account's name and id | R dispatch.rs `on_message` (`COMMAND_TARGET`), `command_log_text` | dispatch::tests::log_commands_records_each_command_run, dispatch::tests::the_command_log_text | fixed (P7, the user's decision of 2026-12-25; a text, not fields) |
| F22 | cs:846-861 (IPR), 866-880 (adminlog) | IP restriction of admins; the admin log row | R dispatch.rs `passes_ipr` (phase 3, L19), `admin_log` (phase 4, V17) | auth::ipr::tests::commands_are_checked_until_the_client_passes, commands::force::tests::adminlog_rows | same (closed in phase 4; the 255-byte cut: fixed, S6) |
| F23 | cs:1248-1302, src/client.cc 268-286, libircu/msg_P.cc 229-292 | CTCP: ignored clients nothing; flood check; 5 points; GNUWorld's answers, not counted as output | R dispatch.rs `on_ctcp`, `ctcp_reply` | dispatch::tests::ctcps_get_gnuworlds_answers, dispatch::tests::ctcp_replies | same (VERSION: P4) |
| F24 | src/server.cc 2280-2318 | A text sent a line at a time, a long line broken at a space | R dispatch.rs `notice_lines` | dispatch::tests::texts_are_cut_as_send_text | same |
| F25 | src/client.cc 484, libircu/msg_P.cc 295-317 | Only private messages to X are commands | R dispatch.rs `on_message` | dispatch::tests::only_privmsgs_to_x_are_read | same |
| F26 | networkData (cs:1420) | A client's flood data freed when it leaves | R lib.rs (UserQuit, UserKilled), flood.rs `forget` | tests::a_client_that_quits_is_forgotten | same |
| F27 | cs:595-650, 744 (`getNickUserHost()`); iClient.h 186-188, 221 | A client named by the host ircu shows (hidden for `+x` with an account) in its ban mask, the ignore matching, SHOWIGNORE, the relay lines and the command log | R dispatch.rs `sender_of`; crates/core/src/query.rs `displayed_host` | dispatch::tests::a_hidden_client_is_known_by_its_hidden_host, dispatch::tests::log_commands_records_each_command_run; core query::tests::the_displayed_host_is_the_hidden_one_with_x_and_an_account | same |
| F28 | cs:591 (`ipFloodMap` never shrinks) | IP points of an address not charged in `flood_duration` dropped on the expiry timer (any client of it would reset them first) | R flood.rs `prune_ip_points`, lib.rs `on_expire` | flood::tests::stale_ip_points_are_pruned | deviation P15 |
| F29 | cs:591, 642, 826 (`theClient->getIP()`) | A sender the state lacks has no IP bucket: the IP rule skipped for it | R flood.rs (`Sender::ip` `None`), dispatch.rs `sender_of` | dispatch::tests::a_sender_missing_from_the_state_has_no_ip_points | new (GNUWorld always has the client) |
| F30 | cs:2251-2254 | The expiry clears the flag of the ignore's own client only; a second client on the mask stays ignored. RustWorld frees every client the mask ignored, unless a live ignore still ignores it | R flood.rs `expire`, `Flood::ignored_by` | flood::tests::every_client_ignored_by_an_expired_mask_is_freed, flood::tests::a_client_another_live_ignore_covers_stays_ignored, flood::tests::the_ignoring_masks_go_with_the_client | deviation (P13, agreed 2026-12-26) |
| F31 | - | An expiry timer the host refuses fails the load | R lib.rs `arm_expire` | tests::a_refused_expiry_timer_is_an_error | new |
| F32 | - | X's SILENCE list on the network reconciled with the ignores at a `Resync`, a `Ready` and X's own `UserConnected` (after a restart, a reload or X introduced again): stale entries removed, missing masks added | R dispatch.rs `reconcile_silences`, flood.rs `silence_changes`, lib.rs `handle` | flood::tests::the_silence_list_is_reconciled_with_the_ignores, dispatch::tests::the_silence_list_is_reconciled_with_the_ignores | new (P3) |

### HELP, SHOWCOMMANDS, SHOWIGNORE (task 7)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| H1 | HELPCommand.cc 38-44 | No topic is HELP; else the words after HELP joined by a space, upper case | R commands/info.rs `help` | commands::tests::help_without_a_topic_is_help_help, commands::tests::help_by_topic_in_any_case_and_set_options | same |
| H2 | HELPCommand.cc 46-54 | The topic in the client's language, else its INDEX | R commands/info.rs `help` | commands::tests::help_by_topic_in_any_case_and_set_options, commands::tests::help_for_a_french_client | same |
| H3 | HELPCommand.cc 55-61 | Else the topic in English, else `There is no help available for that topic.` | R commands/info.rs `help` | commands::tests::help_on_an_unknown_topic, commands::tests::help_with_no_texts_and_the_points_of_landed_commands | same |
| H4 | MOTDCommand.cc | MOTD | - | commands::tests::motd_gets_no_answer | gone (D19) |
| H5 | SHOWCOMMANDSCommand.cc 49-56, 58-82 | Level-0 line, the operators' line to an IRC operator; also with a channel from a client not logged in | R commands/info.rs `showcommands`, `LEVEL_0`, `LEVEL_OPER` | commands::tests::showcommands_level_zero_view | same, without `motd*` (D19) |
| H6 | SHOWCOMMANDSCommand.cc 84-143 | The per-channel view by access level | R commands/info.rs `showcommands`, `level_lines` (phase 4, V22) | commands::tests::showcommands_per_level | same (closed in phase 4) |
| H7 | SHOWIGNORECommand.cc 42-46 | No ignores: response 119 | R commands/info.rs `showignore` | commands::tests::showignore_with_no_ignores, commands::tests::help_with_no_texts_and_the_points_of_landed_commands | same |
| H8 | SHOWIGNORECommand.cc 48-61 | The list: responses 118, 170 (`((expires - now) / 60) % 60` minutes), 120 | R commands/info.rs `showignore` | commands::tests::showignore_lists_the_ignored_clients, dispatch::tests::a_hidden_client_is_known_by_its_hidden_host | same |
| H9 | doc/cservice.help.sql | The help rows of MOTD, OPERJOIN, OPERPART, QUOTE, SEARCH and SET KEYWORDS left in the shared data; HELP shows them | - (data untouched) | - | deviation (P12, to ask) |

### Presence, grant, docs (task 9)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| G1 | cs:100-160 (`OnAttach`), example.conf 23-28 | The pseudo-user X, in no channel yet | R config.rs `presence`, lib.rs `manifest` | tests::the_manifest_declares_the_pseudo_user, config::tests::the_presence_is_the_pseudo_user_in_no_channel | same (from phase 5 X joins its channels itself, W12) |
| G2 | - | Scopes `pseudo`, `server.notice` with their notes; the grant block | R lib.rs `SCOPE_NOTES` | rustworld grant.rs the_docs_quote_the_commands_output | new |
| G3 | bin/cservice.example.conf | `examples/modules/cservice.toml`: every key at its default; the disabled entry in `examples/rustworld.toml` | examples/ | config::tests::the_example_file_is_the_defaults; cservice_config.rs the_example_is_valid_with_cservice_enabled | same |

### Notes

- GNUWorld's SQL files load into PostgreSQL unchanged (R store/testdb.rs), into a `UTF8` database (the Latin-1 help
  and translation lines converted) or a `SQL_ASCII` one (the bytes as they are, loaded with `client_encoding`
  `SQL_ASCII`, as psql without a client encoding). `cservice.update.sql` is not loaded (`cservice.sql` already has it).
- `rehashMOTD` (cs:2150-2151) builds `language_id = 1AND response_id = 9999` with no space, which current PostgreSQL
  rejects, after erasing the MOTD from the cache: a GNUWorld bug, moot here since MOTD is not ported (D19).
- GNUWorld does not answer an unknown command (cs:811-826); the spec's "answered with its text" is that silence.
- An ignore lasts `currentTime() + 3600` (cs:620, 652, 744), lifted by the expiry timer; `flood_duration` is the flood
  window only.

Status tally (C1-C11, T1-T14, F1-F31, H1-H9, G1-G3; 68 rows): same 40 (C2, C3, C8, T2-T7, T9, T10, T13, F1, F4-F9,
F11-F15, F17, F19, F20, F23-F27, H1-H3, H5, H7, H8, G1, G3), new 6 (C9, T1, T12, F29, F31, G2), deviation 13 (C1,
C4-C7, C10, C11, T14, F3, F18, F28, F30, H9; C10 and C11 complete in later phases), fixed 2 (T8, F21), gone 3 (T11, F2, H4),
later 4 (F10, F16, F22, H6; T10 became same in phase 2; F16, F22 and H6 became same in phase 4). Untested: none. F21
fixed by the user's decision of 2026-12-25 (P7); F30 a deviation by the user's decision of 2026-12-26 (P13).

## Phase 2: cache, notify sync and accounts (2026-12-24)

Spec: specs/2026-12-24-mod-cservice-phase-2.md. Changes in phase 1's rows: C6 (`cache_interval` is no longer refused,
A12), T10 (the offset is measured again at every reconcile: now same).

### Records and loads (task 1)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| R1 | constants.h 42-45; sqlUser.cc 118-141 | A user: the 14 columns of `sql::user_fields`, each through `GetValue` and `atoi` | R cache/records.rs `User` | cache::tests::records::records_load_every_column_from_gnuworlds_inserts, cache::tests::records::records_load_from_cservice_apis_inserts | same |
| R2 | sqlUser.cc 136-137 | `failed_logins` and `failed_login_ts` zeroed at every reload | R cache/records.rs `UserRuntime`, kept by cache/mod.rs | cache::tests::runtime_fields_survive_a_reload | fixed (Q1) |
| R3 | constants.h 38-41; sqlChannel.cc 213-247 | A channel: the 25 columns of `sql::channel_fields` | R cache/records.rs `Channel` | cache::tests::records::records_load_every_column_from_gnuworlds_inserts, cache::tests::records::records_load_from_cservice_apis_inserts | same |
| R4 | sqlChannel.cc 312-329, 331-387 | `flood_pro` unpacked by C's `div` into five `unsigned short`s | R cache/records.rs `FloodPeriods::unpack` | cache::tests::records::flood_pro_unpacks_as_set_all_flood | same |
| R5 | sqlChannel.cc 314-315 | A zero `flood_pro` leaves the old periods | zeros | cache::tests::records::flood_pro_unpacks_as_set_all_flood | fixed (Q11) |
| R6 | constants.h 46-48; sqlLevel.cc 90-105 | A level: the 13 columns of `sql::level_fields` | R cache/records.rs `Level` | cache::tests::records::records_load_every_column_from_gnuworlds_inserts, cache::tests::records::records_load_from_cservice_apis_inserts | same |
| R7 | constants.h 49-50; sqlBan.cc 51-63 | A ban: the 9 columns of `sql::ban_fields` | R cache/records.rs `Ban` | cache::tests::records::records_load_every_column_from_gnuworlds_inserts | same |
| R8 | cs:6517-6527 | A fingerprint: `fingerprint`, `user_id` | R cache/records.rs `Fingerprint` | cache::tests::every_index_finds_its_rows, sync::tests::web_writes_reach_the_cache | same |
| R9 | doc/cservice.sql 595-612, 800-811, 824-840; cs:8963-8989 | `ip_restrict`, `noreg`, `whitelist` (GNUWorld queries them per use) and `glines` (loaded by `loadGlines`): every column | R cache/records.rs `IpRestrict`, `NoReg`, `Whitelist`, `Gline` | cache::tests::records::nulls_read_as_zero_and_empty | deviation (D1: cached) |
| R10 | libpq `GetValue`; `atoi` | NULL reads as 0 or ""; numbers through `atoi`; flags as C converts `int` to `unsigned int` | R cache/records.rs `text`, `int`, `flags`; cache/load.rs (`format('%s', …)`) | cache::tests::records::nulls_read_as_zero_and_empty, cache::tests::records::values_read_as_atoi_and_get_value | same |
| R11 | - | Text read as the database's bytes, UTF-8 if valid, else Latin-1; an `inet` as PostgreSQL writes it | R cache/load.rs | cache::tests::records::latin1_text_reads_as_latin1, cache::tests::records::nulls_read_as_zero_and_empty | deviation (P11) |
| R12 | sqlUser.h 44-59; sqlChannel.cc 52-76; sqlLevel.cc 41-46 | The flag constants, GNUWorld's names and values | R cache/records/flags.rs | accounts::tests::account_flags_map_as_gnuworld, cache::tests::records::records_load_every_column_from_gnuworlds_inserts | same |
| R13 | CHANINFOCommand.cc:196; cservice-api db/queries/channel.sql 67-70 | `deleted` not read: a soft-deleted level stays live | R cache/records.rs (no `deleted` column) | cache::tests::records::a_soft_deleted_level_stays_loaded | deviation (Q2, as GNUWorld: the user's decision of 2026-12-25) |
| R14 | constants.h 38-51; cs:2392, 3044 | The schema check covers the cached tables' columns, `users_lastseen` and `webnotices` | R store/schema.rs `NEEDED` | cache::tests::records::the_schema_check_names_a_missing_cache_column, store::tests::first_missing_goes_in_order | new (decision 1) |
| R15 | sqlBan.cc; doc/cservice.sql 193-206 | `bans.id` is not unique (the key is banmask, channel_id): of two rows with one id in a channel, the first by mask is kept, as `banList.insert` keeps the first | R cache/load.rs `key_tail`, cache/mod.rs `reconcile` | cache::tests::the_reconcile_finds_deletions_and_changes | same |

### The cache (task 2)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| K1 | cs:6369-6397 | Only channels with `registered_ts <> 0` held | R cache/load.rs `full_tail`, cache/mod.rs `apply` | cache::tests::records::records_load_every_column_from_gnuworlds_inserts, cache::tests::a_purged_channel_takes_its_levels_and_bans | same |
| K2 | cs:6402-6479 | Levels and bans of a channel not held are dropped | R cache/mod.rs `apply` | cache::tests::rows_of_an_unheld_channel_are_dropped | same |
| K3 | cs:1443-1498, 6488-6512 | Users loaded lazily or preloaded by `users_lastseen` | Every user held | sync::tests::the_start_loads_the_cache | deviation (D1) |
| K4 | cservice.h 222, 225; libgnuworld misc.cc 221 | User and channel names compared as `strcasecmp` (ASCII), not rfc1459 | R cache/mod.rs `name_key` | cache::tests::names_compare_as_ascii_strcasecmp | same |
| K5 | cservice.h 229 | Levels by (user_id, channel_id); by channel and by user | R cache/mod.rs `level`, `channel_levels`, `user_levels` | cache::tests::every_index_finds_its_rows | same |
| K6 | sqlChannel.h 459 | A channel's bans by id | R cache/mod.rs `channel_bans`, `ban` | cache::tests::every_index_finds_its_rows | same |
| K7 | cservice.h 211, 232 | G-lines by host and fingerprints, case-sensitive | R cache/mod.rs `gline_by_host`, `fingerprint_user` | cache::tests::every_index_finds_its_rows | same |
| K8 | - | IP restrictions by user, noreg by id, the whitelist by IP | R cache/mod.rs | cache::tests::every_index_finds_its_rows | new (D1) |
| K9 | sqlUser.cc 98-99; doc/cservice.sql 213-215 | Two users with names that fold the same: the lower id under the name, a warning naming both; the other takes the name when the holder goes | R cache/names.rs, sync.rs `log_clashes` | cache::tests::a_name_held_twice_goes_to_the_lower_id | deviation (Q14) |
| K10 | cs:1443-1458 | `=nick`: the user the nick's session is bound to | R cache/mod.rs `user_record` | cache::tests::the_nick_lookup_goes_through_the_binding, accounts::tests::connect_and_account_change_bind | same |
| K11 | - | Every change reported as a `CacheChange`; nothing for an identical row | R cache/change.rs, cache/mod.rs `apply` | cache::tests::each_change_is_reported | new |
| K12 | cs:2863-2890 (never sees a deletion) | A removed user takes its levels and its bindings | R cache/mod.rs `remove_user` | cache::tests::a_removed_user_takes_its_levels_and_bindings | deviation (Q4) |
| K13 | cs:2642-2655 (never sees a purge) | `registered_ts = 0` or a deleted row: `ChannelPurged`, its levels and bans removed | R cache/mod.rs `purge_channel` | cache::tests::a_purged_channel_takes_its_levels_and_bans | deviation (Q4) |
| K14 | sqlUser.cc 136-137; sqlChannel.h 440-530; sqlLevel.h 131-146 | Runtime fields kept across reloads | R cache/mod.rs `UserEntry`, `ChannelEntry`, `LevelEntry` | cache::tests::runtime_fields_survive_a_reload | fixed (Q1) |
| K15 | - | The reconcile: every loaded row applied, every held key the load lacks removed | R cache/mod.rs `reconcile` | cache::tests::the_reconcile_finds_deletions_and_changes | new (D2) |
| K16 | sqlChannel.h 440-530 | The channel's flood counters per mask (`chanFloodMap`) | - | - | later (phase 9) |
| K17 | - | Each batch of changes carries its origin (the initial load, a notify reload, a reconcile), so later phases can tell the load's `…Added` changes apart | R cache/change.rs `Origin`, sync.rs `on_changes` | sync::tests::the_start_loads_the_cache | new |

### The notify triggers (task 3)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| N1 | doc/cservice.sql 672-703; cs:6360 | GNUWorld's own triggers and `LISTEN channels_u; users_u; levels_u` left as they are, never consumed | R store/notify.rs (own trigger name and channel) | store::notify::tests::the_install_is_idempotent, store::notify::tests::the_scripts_agree_with_the_install, sync::tests::a_malformed_payload_is_ignored (`users_u` not read) | same |
| N2 | - | A trigger on 11 tables (insert, update, delete) and on `webnotices` (insert); the payload is the key only, a text key cut to 200; a key change also sends the old key | R store/notify.rs `TABLES`, `FUNCTION` | store::notify::tests::each_write_sends_its_key, store::notify::tests::a_payload_carries_no_row_data | new (D2) |
| N3 | - | A refused notification never fails the writer | R store/notify.rs `FUNCTION` (exception block) | store::notify::tests::a_failing_notification_never_aborts_the_writer, store::notify::tests::without_the_privilege_the_install_names_it (a writer without rights on the schema) | new |
| N4 | - | Installed at load in one transaction, serialised by an advisory lock; skipped when the version is current and every trigger is there | R store/notify.rs `install` | store::notify::tests::the_install_is_idempotent | new |
| N5 | - | Without the privilege: `NoPrivilege` naming it; the module loads, logs one error and syncs by the reconcile | R store/notify.rs `install`, sync.rs `start` | store::notify::tests::without_the_privilege_the_install_names_it, sync::tests::without_the_trigger_privilege_the_module_loads | deviation (Q3) |
| N6 | - | `docs/mod/cservice-triggers.sql` and `cservice-uninstall.sql`, generated from the install; the uninstall leaves GNUWorld's tables as they were | R store/notify.rs `install_script`, `uninstall_script` | store::notify::tests::the_scripts_agree_with_the_install | new |
| N7 | - | The install waits at most 5 s for a lock (`lock_timeout`); a timeout or deadlock is `Locked`: one error, the reconcile alone | R store/notify.rs `install_waiting`, sync.rs `start` | store::notify::tests::a_competing_lock_makes_the_install_give_up | deviation (Q3) |
| N8 | - | A trigger created only where none is; replaced (`CREATE OR REPLACE TRIGGER`, PostgreSQL 14; `DROP` and `CREATE` before) only on a version bump or when disabled (`tgenabled`) | R store/notify.rs `steps`, `survey` | store::notify::tests::an_older_or_disabled_install_is_brought_up_to_date | new |
| N9 | - | The function runs with `search_path = pg_catalog, pg_temp` | R store/notify.rs `FUNCTION` | store::notify::tests::an_older_or_disabled_install_is_brought_up_to_date | new |

### Sync, reconcile and web notices (task 4)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| Y1 | cs:2622-2916 | Changes by other writers: polled by `last_updated` every 180 s; here the notified keys gathered for 200 ms and reloaded with one SELECT per table (`= ANY`), over 200 keys by the reconcile | R sync.rs `on_notify`, `flush`, `reload`; cache/load.rs `load_keys` | sync::tests::web_writes_reach_the_cache, sync::tests::notifications_are_reloaded_in_batches | deviation (D2, Q16) |
| Y2 | cs:2683-2712, 2724-2731 | A newly registered channel: its levels loaded (GNUWorld: only with a pending manager, through `sqlRegisterChannel`) | R sync.rs `reload`, cache/load.rs `load_channel_rows` | sync::tests::web_writes_reach_the_cache | deviation (Q13); the network side later (phases 5, 10) |
| Y3 | cs:2678 | `doAutoTopic` on a channel update | `ChannelChanged` reported, with the description, url and flags before; R sync.rs `web_auto_topics` (phase 5, W20) | cache::tests::each_change_is_reported, channel::presence::tests::the_web_sets_the_auto_topic | deviation (closed in phase 5: T4) |
| Y4 | cs:2916 | `updateBans` empty | Web bans seen | sync::tests::web_writes_reach_the_cache | deviation (Q5) |
| Y5 | cs:2899-2913 | `updateFingerprints` skips an empty table | An emptied table empties the map | sync::tests::web_writes_reach_the_cache (the last fingerprint goes with its user) | fixed (Q6) |
| Y6 | - | The reconcile: 5 s after the load, every 10 minutes, within 1 s of a reconnect (debounced), after a `Resync` | R sync.rs `on_sync_timer`, `on_notify`, lib.rs `handle` | sync::tests::the_reconcile_finds_missed_changes, sync::tests::a_reconnect_schedules_one_reconcile | new (D2) |
| Y7 | - | A malformed payload logged at warn and ignored | R sync.rs `parse` | sync::tests::a_malformed_payload_is_ignored | new |
| Y8 | cs:2665, 2796, 2877 | The database's time offset measured again (at every reconcile) | R store/mod.rs `remeasure_offset` | sync::tests::the_reconcile_remeasures_the_offset | same |
| Y9 | cs:3039-3074 | The web relay: due notices oldest first, `[X] <contents>` to the relay channel, then deleted; on a `webnotices` notification, at each reconcile and by a timer for the earliest notice not yet due; none at the start (the first is the 5 s reconcile's, as GNUWorld's first comes one interval after the attach, 135-148) | R sync/relay.rs `relay_webnotices` | sync::tests::webnotices_are_relayed_and_deleted | same; the timing deviation (Q7, agreed) |
| Y10 | cs:137-148 | At attach, notices older than 10 minutes deleted unsent | R sync/relay.rs `clear_old_webnotices` | sync::tests::webnotices_are_relayed_and_deleted | same; a failure keeps the relay going: deviation (Q12) |
| Y11 | cs:2622-2632 | `processDBUpdates` also runs `UpdatePendingOpLists` and `checkTrafficPass` | `update_interval` not armed in phase 2 | - | later (phase 12; C10) |
| Y12 | - | `pending` and `supporters` notifications | Parsed, not read | sync::tests::a_malformed_payload_is_ignored (`Notice::Later`) | later (phase 12) |
| Y13 | cs:3175-3178, 3064-3069 | Without the relay channel (the network synced): a warning per notice, the notices deleted all the same; before the snapshot shows a network, the relay waits, reading and deleting nothing | R sync/relay.rs, dispatch.rs `log_admin_message` | sync::tests::webnotices_without_the_relay_channel_are_deleted, sync::tests::webnotices_wait_for_the_network | deviation (Q17, as GNUWorld, to ask; the wait: Q7) |
| Y14 | cs:3066 | The relayed notices deleted by `created_ts <= <last>` (a same-second insert lost) | Deleted by the ids read | sync::tests::webnotices_are_relayed_and_deleted | fixed (Q18) |
| Y15 | - | Reconciles 5 s and 35 s after the load, for the window before the core's LISTEN is in force | R sync.rs `on_sync_timer` | sync::tests::the_reconcile_finds_missed_changes | new |

### Accounts and flags (task 5)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| A1 | cs:4446-4466 | A client connecting with an account (`OnNick`, `+r`) bound to its user, its flags sent: GNUWorld the user of that name, RustWorld the user of its account id (of that name for an id of 0) | R accounts.rs `on_user_connected`, `bind_session`, `account_user_of` | accounts::tests::connect_and_account_change_bind | same; by account id: deviation (Q20, agreed 2026-12-25) |
| A2 | cs:4467-4471 | A live `+r` connect runs `doCommonAuth` (the login side) | Binding only | - | later (phase 3) |
| A3 | cs:4390-4392, 4446-4470 | GNUWorld binds the clients of a net burst (`OnNick`), never those present when it attached; RustWorld binds every client with an account at load and after a `Resync`, their flags checked | R accounts.rs `bind_all` | accounts::tests::sessions_are_bound_at_load_and_flags_sent_only_when_different, accounts::tests::a_resync_moves_a_binding | deviation (Q21) |
| A4 | cs:4393-4408 | An account set later (`OnAccount`): bound, GNUWorld to the user of its name, RustWorld to the user of its account id (of its name for an id of 0); to a name without a user GNUWorld keeps the old binding, RustWorld unbinds when no user has the id (the name for an id of 0) | R accounts.rs `on_account_change`, `account_user_of` | accounts::tests::connect_and_account_change_bind, accounts::tests::sessions_follow_their_users_rows_by_id, accounts::tests::sessions_without_an_id_follow_their_users_names | same; its flags sent: deviation (Q9); by account id and the unbinding: deviation (Q20); both agreed 2026-12-25 |
| A5 | cs:4419-4439 | Unbound on quit and kill (`F_LOGGEDIN`, deprecated, not kept) | R accounts.rs `on_session_gone` | accounts::tests::sessions_are_unbound_on_quit_kill_and_removal | same |
| A6 | - | Unbound when the user row is removed | R cache/mod.rs `remove_user` | accounts::tests::sessions_are_unbound_on_quit_kill_and_removal | deviation (Q4) |
| A7 | cs:9082-9125; cservice.h 391-398; iClient.h 104-110; src/server.cc 3073-3081 | `flagMap`; sent only when the client's flags differ, with the client's own account id | R accounts.rs `account_flags`, `send_account_flags` | accounts::tests::account_flags_map_as_gnuworld, accounts::tests::sessions_are_bound_at_load_and_flags_sent_only_when_different, accounts::tests::a_web_flag_change_reaches_every_bound_session | same |
| A8 | cs:2884-2887 | A changed user's flags sent to every client bound to it | R accounts.rs `account_changes` | accounts::tests::a_web_flag_change_reaches_every_bound_session | same |
| A9 | cs:2387-2422; sqlUser.cc 200-218 | Users bound for over a day: `users_lastseen` made if missing, `last_seen` set to now (one INSERT and one UPDATE for all of them; a user deleted meanwhile left out, so it cannot fail the batch) | R accounts.rs `refresh_lastseen`, lib.rs `on_cache_timer` | accounts::tests::the_lastseen_refresh_makes_and_updates_rows, accounts::tests::the_lastseen_refresh_skips_a_deleted_user | same; the day's start: deviation (Q10) |
| A10 | cs:2428-2436 | Idle users evicted from the cache | - | - | gone (D1) |
| A11 | cs:2440-2480 | `cacheExpireLevels`: FORCE cleared, idle channels parted | R commands/force.rs `clear_forces` (phase 4, V16); channel/presence.rs `part_idle_channels` (phase 5, W19) | commands::force::tests::the_cache_timer_clears_every_force, channel::presence::tests::the_idle_part | FORCE: same (closed in phase 4); idle parting: same (closed in phase 5; T6, the clock fixed: T17) |
| A12 | example.conf 129; cs:2955-2960 | `cache_interval` kept (3600): the refresh's timer | R config.rs | config::tests::defaults_are_gnuworlds_example, config::tests::the_example_file_is_the_defaults | deviation (Q8) |
| A13 | - | Scope `account.set` with its note; the grant block | R lib.rs `SCOPE_NOTES` | tests::the_manifest_declares_the_pseudo_user; rustworld grant.rs the_docs_quote_the_commands_output | new |
| A14 | util irc.rs 47-53 | A name the mesh does not allow as an account is never a session's account, so never bound | (nothing needed) | - | same (nothing to test) |
| A15 | cs:2879-2882, 4393-4473 | A user that appears or goes: the sessions of its id bound again; a user that appears, is renamed or goes: the sessions without an id of its names bound again; a renamed user keeps the sessions of its id; a user re-added (a new id) does not take the old sessions (GNUWorld: bound only at `OnNick`/`OnAccount`, by name; a renamed user never found by `updateUsers`) | R accounts.rs `account_changes`, `rebind`, `account_user_of` | accounts::tests::sessions_follow_their_users_rows_by_id, accounts::tests::sessions_without_an_id_follow_their_users_names | deviation (Q19, Q20; agreed 2026-12-25) |

### Notes

- The cache's changes that act on the network (`ChannelRegistered`, `ChannelChanged`, `ChannelPurged`,
  `UserRemoved`) are produced and tested here; their effects land in phases 3 and 5.
- GNUWorld's `bans.id` and `ip_restrict.id` have no unique constraint; the reload by key takes the first row by mask
  (bans) or by id (IP restrictions).
- In GNUWorld's schema a user cannot be deleted while it has levels (`levels_users_id_ref`); its fingerprints go by
  `ON DELETE CASCADE`, and the cascade fires the fingerprints' trigger.

Status tally (R1-R15, K1-K17, N1-N9, Y1-Y15, A1-A15; 71 rows): same 27 (R1, R3, R4, R6, R7, R8, R10, R12, R15, K1, K2, K4, K5, K6, K7, K10, N1, Y8, Y9, Y10, A1, A4, A5, A7, A8, A9, A14), new 15 (R14, K8, K11, K15, K17, N2, N3, N4, N6, N8, N9, Y6, Y7, Y15, A13), deviation 17 (R9, R11, R13, K3, K9, K12, K13, N5, N7, Y1, Y2, Y4, Y13, A3, A6, A12, A15), fixed 5 (R2, R5, K14, Y5, Y14), later 6 (K16, Y3, Y11, Y12, A2, A11; A11's FORCE part became same in phase 4), gone 1 (A10). Untested: K16, Y11, A2, A10, A11, A14 (nothing ported, or nothing to test; A11's FORCE part is tested from phase 4). Phase 5 closed Y3 (now deviation, T4) and A11's idle part (same).

## Phase 3: LOGIN and accounts (2026-12-24)

Spec: specs/2026-12-24-mod-cservice-phase-3.md. Deviations R1-R30 are in the deviations file's phase 3 section.

### Async handlers and per-session fields (task 1)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| L1 | cs:845-905 | A command's writes finish before its notices (GNUWorld's SQL blocks) | R dispatch.rs `Handler` (a future), `sync_handler!`, `async_handler!` | every dispatch and command test | new (R1) |
| L2 | networkData.h; cs:1640-1651, 1801-1826 | Each client's `failed_logins` and `ipr_ts`, freed with the client | R flood.rs `SessionAuth`, `Flood::auth`, `forget` | flood::tests::the_login_fields_go_with_the_client | same |
| L3 | sqlUser.h 106, 218-219 | A user's sessions in binding order (the MAXLOGINS exception reads the first) | R cache/records.rs `UserRuntime::sessions` (a `Vec`) | cache::tests::the_oldest_session_is_first | same |
| L4 | cs:2021-2101 | A logged-in client is answered in its user's language | R dispatch.rs `Request::language` | commands::tests::a_logged_in_client_is_answered_in_its_language | same |
| L5 | cs:626-633, 663-670 | The flood relay line of LOGIN, NEWPASS and SUSPENDME names the command word only | R flood.rs `comment`, `SECRET_COMMANDS` | flood::tests::the_flood_comment_of_a_secret_command_is_its_word_alone | fixed (R9) |

### Crypto (task 2)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| L6 | cs:6654-6710 | `isPasswordRight`: 8 salt characters + lowercase hex MD5(salt + password); under 9 bytes never | R auth/crypto.rs `password_matches` (constant-time) | auth::crypto::tests::gnuworld_and_cservice_api_hashes_verify, auth::crypto::tests::a_short_stored_value_fails | same |
| L7 | cs:8888-8925; NEWPASSCommand.cc 87-127 | A new stored password: 8 salt characters of `[a-zA-Z0-9.$*_]` | R auth/crypto.rs `make_password`, `random_string` (OS random source) | auth::crypto::tests::new_hashes_verify_and_use_the_alphabet | fixed (R12, R13) |
| L8 | cservice_crypt.cc 223-268 | `make_scram_sha256_record`: PBKDF2-HMAC-SHA256, 4096 iterations, 16-byte salt | R auth/crypto.rs `scram_record_with_salt`, `make_scram_record`, `pbkdf2_sha256` | auth::crypto::tests::a_scram_record_matches_an_independent_computation, auth::crypto::tests::pbkdf2_matches_rfc_7914 | same |
| L9 | cservice_crypt.cc 45-87, 160-221 | `parse_scram_sha256_record` and its errors | R auth/crypto.rs `parse_scram_record` | auth::crypto::tests::scram_records_round_trip | same |
| L10 | cs:7160-7174 | `oath_totp_validate(key, len, time(NULL), 30, 0, 1, token)`: RFC 6238 SHA-1, one step either side, 6-8 digits; a bad key AUTH_ERROR | R auth/crypto.rs `totp_valid`, `hotp`, `base32_decode` | auth::crypto::tests::totp_matches_rfc_6238, auth::crypto::tests::the_totp_window_is_one_step, auth::crypto::tests::bad_totp_keys_are_errors | same; the empty key: fixed (R11) |
| L11 | cs:7281-7299 | The alert's check digit; over the password without the TOTP token (GNUWorld: the token included, cs:7290) | R auth/crypto.rs `failed_login_checksum`; auth/process.rs `process_authentication`, auth/mod.rs `typed` | auth::crypto::tests::the_failed_login_checksum, auth::tests::the_alert_checksum_leaves_the_token_out | same; the token left out: deviation (R39, the user's decision of 2026-12-26) |

### Admin level and IP restriction (task 3)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| L12 | cs:1868-1902 | `getAdminAccessLevel` with `verify` | R access.rs `admin_access_level`, `admin_level` | access::tests::the_admin_level_is_the_access_on_star | same |
| L13 | cs:1838-1842, 1886-1890 | No `*`: GNUWorld exits | No load without `*`; its loss logged at ERROR and the module stopped (`ModuleError::Fatal`), X quitting; everyone level 0 meanwhile; R access.rs `require_admin_channel`, `check_admin_channel`; sync.rs `start`; lib.rs `handle` | sync::tests::a_missing_star_refuses_the_load, sync::tests::losing_star_stops_the_module, access::tests::a_missing_star_gives_level_zero | as GNUWorld in spirit (R10, the user's decision of 2026-12-26) |
| L14 | cs:597-600, 726-730 | An admin is exempt from the points and output limits | R dispatch.rs `on_message` (`Sender::admin_level`) | flood::tests::an_admin_is_exempt (the rule), access::tests::the_admin_level_is_the_access_on_star (the level) | same |
| L15 | cs:1667-1686, 1833-1863 | `needIPRcheck`, `hasIPR` (type 1); the TOTP exemption only with `enable_totp` on | R auth/ipr.rs `need_ipr_check` | auth::ipr::tests::need_ipr_check_branches | same; the exemption with TOTP off: fixed (R31) |
| L16 | cs:1715-1799 | `checkIPR`: expiring rows, then permanent; `IPR_DEFAULT_REJECT` for an admin with no row; `ipr_ts` the last row's `added` | R auth/ipr.rs `check_ipr` | auth::ipr::tests::permanent_rows, auth::ipr::tests::expiring_and_mixed_rows, auth::ipr::tests::expired_only_rows_and_no_rows, auth::ipr::tests::ipv6_rows | same; an admin with expired rows only is refused: fixed (R22, user decision 2026-12-24) |
| L17 | libgnuworld/match.cc 32-117; include/Numeric.h 437-592 | `match(value, ip)`: addresses and CIDR blocks, IPv4 as IPv4-mapped | R auth/ipr.rs `ip_mask_matches` | auth::ipr::tests::values_match_as_ircu_masks | same; an IPv4-mapped block: deviation (R19) |
| L18 | cs:1653-1663 | `last_used` of every row of the user with the matching value | R auth/ipr.rs `ipr_used` | auth::ipr::tests::permanent_rows | same |
| L19 | cs:845-860 | The check before a command (not LOGIN) until the client passes | R dispatch.rs `passes_ipr`, `IPR_REFUSED` | auth::ipr::tests::commands_are_checked_until_the_client_passes, commands::login::tests::a_logged_in_client_is_told_as_whom | same |

### authenticateUser and processAuthentication (task 4)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| L20 | cs:7029-7035 | The login delay (not SASL; `USE_LOGIN_DELAY`), from the load and every `Ready`, not a `Resync` | R auth/mod.rs `authenticate`, `login_time`, `start_login_delay`; lib.rs `loaded`, `handle` (`Ready`) | auth::tests::too_early_counts_nothing_and_shows_the_seconds_left, commands::login::tests::the_login_delay_starts_at_the_load_and_at_ready | deviation (R2) |
| L21 | cs:7037-7043 | `MAX_FAILED_LOGINS` per client | R auth/mod.rs `authenticate` | auth::tests::the_client_limit_stops_after_twenty_failures | same |
| L22 | cs:7045-7057 | The user (GNUWorld: `=nick` too; RustWorld: by name only); global suspension before the password | R auth/mod.rs `authenticate` | auth::tests::each_result_has_gnuworlds_text, commands::login::tests::login_takes_no_nick_lookup | same; no `=nick`: deviation (R29, the user's decision of 2026-12-26); a wrong password gets INVALID_PASS first: fixed (R37, user decision 2026-12-24, auth::tests::a_wrong_password_reveals_no_account_state) |
| L23 | cs:7059-7082 | The fingerprint, EXTERNAL, CERTONLY | R auth/mod.rs `authenticate` (LOGIN: no fingerprint) | auth::tests::each_result_has_gnuworlds_text | deviation (R4); a wrong password gets INVALID_PASS first: fixed (R37, user decision 2026-12-24, auth::tests::a_wrong_password_reveals_no_account_state) |
| L24 | cs:7084-7115 | The token's place; `enable_totp` off ignores it | R auth/mod.rs `authenticate` | auth::tests::totp_tokens, auth::tests::enable_totp_off_ignores_the_token | same (R11); a wrong password gets INVALID_PASS first: fixed (R37, user decision 2026-12-24, auth::tests::a_wrong_password_reveals_no_account_state) |
| L25 | cs:7117-7125 | IPR at login | R auth/mod.rs `authenticate` | auth::tests::a_failed_ipr_check_is_relayed | same; a wrong password gets INVALID_PASS first: fixed (R37, user decision 2026-12-24, auth::tests::a_wrong_password_reveals_no_account_state) |
| L26 | cs:7127-7137 | The password: the words before the token, joined by one space | R auth/mod.rs `authenticate` | auth::tests::each_result_has_gnuworlds_text, auth::tests::totp_tokens | same |
| L27 | cs:7138-7158 | The SCRAM record written when empty, before the token check, `last_updated_by` the client's mask; RustWorld also writes it when the record is not the password's (R25) | R auth/mod.rs `write_scram_record`; auth/crypto.rs `scram_record_matches`; store/users.rs `set_scram_record` | auth::tests::totp_tokens, auth::tests::a_stale_scram_record_is_refreshed, auth::crypto::tests::scram_records_match_their_password | same; the write column by column: fixed (R7); a stale record refreshed: fixed (R25, the user's decision of 2026-12-23) |
| L28 | cs:7177-7213 | MAXLOGINS (unsigned: 0 refuses all) and the same-IP (and ident) exception | R auth/mod.rs `maxlogins_allow` | auth::tests::maxlogins_lists_the_sessions_first, auth::tests::the_same_ip_exception (also the `LOGINS_FROM_SAME_IP` cap) | same |
| L29 | cs:7026, 7215-7217 | `ipr_ts` stored on success | R auth/mod.rs `authenticate` | auth::ipr::tests::commands_are_checked_until_the_client_passes | fixed (R8) |
| L30 | cs:7239-7385 | Each result's text, English | R auth/process.rs `failure_text` | auth::tests::each_result_has_gnuworlds_text, auth::tests::failure_texts_are_english, auth::tests::too_early_counts_nothing_and_shows_the_seconds_left, auth::tests::totp_tokens, auth::tests::the_client_limit_stops_after_twenty_failures, auth::tests::maxlogins_lists_the_sessions_first | same |
| L31 | cs:7266-7307 | The failed-login alert to `priv_relay_channel`, with the check digit, once per `FAILED_LOGINS_RATE` (900 when 0); GNUWorld compares the count before the failure (`>`, the 52nd with 50), RustWorld the count with it (the 51st), and tells that count | R auth/process.rs `process_authentication`, `wrong_password_alert`, `alert_due` | auth::tests::the_alert_fires_on_the_fifty_first_failure, commands::account::tests::suspendme_counts_wrong_passwords | fixed (R26, the user's decision of 2026-12-23) |
| L32 | cs:7313-7333 | `(IPR)`, the relay line, the alert without the check digit. GNUWorld's alert has no 900 default and its relay line goes out at every attempt; RustWorld's alert has the default (R30) and the relay line goes out at most once per `FAILED_LOGINS_RATE` (900 when 0) for the user, on a time of its own that a successful login clears (R38) | R auth/process.rs `process_authentication`, `failed_logins_rate`, `ipr_relay_due`; cache/records.rs `UserRuntime::ipr_relay_ts` | auth::tests::a_failed_ipr_check_is_relayed, auth::tests::counters::the_ipr_alert_and_relay_line_are_rate_limited, auth::tests::counters::the_ipr_relay_line_starts_again_after_a_login | fixed (R30, R38, the user's decision of 2026-12-23); a wrong password gets INVALID_PASS first: fixed (R37, user decision 2026-12-24, auth::tests::a_wrong_password_reveals_no_account_state) |
| L33 | cs:7340-7360 | "Current Sessions: …" before the MAXLOGINS failure, the user's own name | R auth/process.rs `process_authentication` | auth::tests::maxlogins_lists_the_sessions_first | same |
| L34 | cs:7391-7402 | The client's and user's counters, not for TOO_EARLY, AUTH_ERROR or the default | R auth/process.rs `process_authentication` | auth::tests::too_early_counts_nothing_and_shows_the_seconds_left, auth::tests::the_client_limit_stops_after_twenty_failures, auth::tests::totp_tokens | same; the client's count reset by a success: fixed (R27, the user's decision of 2026-12-23; L43) |
| L35 | cs:7405-7428 | A client logging in by command gets the notice; SASL gets the text back | R auth/process.rs `Processed` | auth::tests::each_result_has_gnuworlds_text | same |
| L36 | cs:3189-3208 | `logPrivAdminMessage`; its warning without the channel reads "privileged" where GNUWorld's reads "prileved" (3200) | R dispatch.rs `log_priv_admin_message` | auth::tests::the_alert_fires_on_the_fifty_first_failure, commands::login::tests::admins_are_relayed_by_level, dispatch::tests::the_privileged_relay_warning_is_spelt_right | same; the warning's spelling: fixed (R28, the user's decision of 2026-12-23) |
| L37 | - | One warning at load when TOTP users exist with `enable_totp` off | R auth/mod.rs `warn_totp_switch` | auth::tests::enable_totp_off_ignores_the_token | new (R11) |
| L38 | doc/cservice.sql | The schema check covers `user_sec_history`, `userlog`, `notices` and `users.post_forms` | R store/schema.rs `NEEDED` | store::tests::first_missing_goes_in_order, store::tests::the_schema_check_passes_on_gnuworlds_schema_and_names_what_is_missing | same |

### doCommonAuth and LOGIN (task 5)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| L39 | cs:8380-8391 | The user of the client's own account first (LoC) | R auth/common.rs `do_common_auth` | commands::login::tests::a_live_connect_is_logged_in_and_a_burst_bound | same |
| L40 | cs:8396-8409, 6555-6580 | The multi-login warning to the other sessions, cut at 511 bytes, counted | R auth/common.rs `notice_all_authed`, `cut` | commands::login::tests::a_second_session_warns_the_first | same (R20) |
| L41 | cs:8411-8433 | `users_lastseen` made and set with the real mask and IP | R store/users.rs `login_lastseen` | commands::login::tests::a_login_as_gnuworld | same |
| L42 | cs:8452, 9053-9075 | `user_sec_history` `LOGIN` | R store/users.rs `insert_sec_history` | commands::login::tests::a_login_as_gnuworld | same |
| L43 | cs:8454-8470 | The success notice (2), the failed attempts (176), the user's count reset; RustWorld also resets the client's own count (GNUWorld never does, 7392-7395) and the user's IPR relay time (R38) | R auth/common.rs `do_common_auth` | commands::login::tests::a_login_as_gnuworld, commands::login::tests::the_failed_attempts_are_told_and_reset, auth::tests::counters::a_login_resets_the_clients_count | same; the client's count: fixed (R27, the user's decision of 2026-12-23) |
| L44 | cs:8472-8499 | The other sessions (180-182) | R auth/common.rs `list_other_sessions` | commands::login::tests::a_second_session_warns_the_first | same |
| L45 | cs:8501-8523 | The admin relay line by level, or the greeting (9998); the privileged line without GNUWorld's stray `)` (8512) | R auth/common.rs `do_common_auth` | commands::login::tests::admins_are_relayed_by_level, commands::login::tests::a_login_as_gnuworld | same; the `)`: fixed (R28, the user's decision of 2026-12-23) |
| L46 | cs:8532-8534; src/server.cc 2583-2604 | The account: name, `users.id`, `makeAccountFlags`; not for LoC | R auth/common.rs `set_account` (awaited 2 s) | commands::login::tests::a_login_as_gnuworld, commands::login::tests::a_live_connect_is_logged_in_and_a_burst_bound, commands::login::tests::the_account_set_timed_out_or_refused | same (R6); a refusal unbinds and tells the client, a time-out keeps the binding: deviation (R5) |
| L47 | cs:8536-8539 | AUTOHIDE's `+x`: a user with `F_AUTOHIDE` whose client is not `+x`, after the account; GNUWorld only to a protocol 11 uplink, RustWorld as a user `OPMODE` from the server (`UserOpMode::HideHost`, scope `user.opmode`), which the network refuses for a P10 client or one without an account (not waited for) | R auth/common.rs `do_common_auth`, `autohide`; lib.rs `SCOPE_NOTES` | commands::login::tests::autohide_sets_x_at_login, tests::the_manifest_declares_the_pseudo_user | fixed (R21, the user's decision of 2026-12-23) |
| L48 | cs:8545-8549 | The global suspension notice (reachable by a live connect only), then nothing more | R auth/common.rs `SUSPENDED_NOTICE` | commands::login::tests::a_suspended_user_is_told_and_nothing_more | same |
| L49 | cs:8554-8561 | Bans on the client's channels | hook | - | later (phase 8) |
| L50 | cs:8563-8685 | Auto-op, auto-voice, auto-invite | R auth/common.rs `auto_modes_at_login` (phase 5, W38) | auth::common::tests::auto_op_and_auto_voice, auth::common::tests::each_skip | same (closed in phase 5; T12, T27) |
| L51 | cs:8691-8765 | Supporter notices | hook | - | later (phase 12) |
| L52 | cs:8791-8815 | The saved notices, oldest first, then deleted | R store/users.rs `notices`, `delete_notices` | commands::login::tests::a_login_as_gnuworld | fixed (R17: sent as written) |
| L53 | LOGINCommand.cc 40-77 | LOGIN: usage, "already authenticated as" (1) failing, the chain | R commands/login.rs `login` | commands::login::tests::a_logged_in_client_is_told_as_whom, commands::login::tests::a_login_as_gnuworld | same |
| L54 | - | LOGIN from a session with an account, or as a name the mesh refuses: AUTH_ERROR, nothing counted | R commands/login.rs `mesh_account_ok`, `auth_error` | commands::login::tests::accounts_the_network_will_not_take | deviation (R5) |
| L55 | cs:4446-4473 | A live `+r` connect runs `doCommonAuth` (phase 2's A2); a burst or a netsplit heal binds silently, by the core's `ConnectKind` (no connect-time window) | R accounts.rs `on_user_connected` (`ConnectKind::is_live`); core derive/hints.rs, derive.rs "Connect kinds" | commands::login::tests::a_live_connect_is_logged_in_and_a_heal_or_burst_bound (a mesh heal and a P10 burst silent, a live mesh connect and a live P10 NICK logged in), commands::login::tests::a_live_connect_of_a_bound_session_logs_in_nothing; rustworld-core derive_connect_kind (mesh connects and introductions, a heal, a correction, a full update, a rename and a quit in the update, P10 servers bursting in `old`, chains, unknown servers, a squit and relink) | same (R3) |
| L56 | sqlUser.cc 149-174; cs:8432 | `F_LOGGEDIN` never written | R store/users.rs (column-wise writes) | commands::login::tests::a_login_as_gnuworld, auth::tests::totp_tokens | fixed (R7) |

### NEWPASS, SUSPENDME, HELLO (task 6)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| L57 | NEWPASSCommand.cc 51-83 (the `USE_NEWPASS` body: `USE_NEWPASS` is #undef in the shipped cservice_config.h, the port enables it, D11) | Usage, not logged in, the name or nick (82), over 50 or under 6 bytes | R commands/account.rs `newpass` | commands::account::tests::newpass_refusals | same |
| L58 | NEWPASSCommand.cc 87-156 | New stored password and SCRAM record, `last_updated_by`, 83, `NEWPASS` history; flags untouched | R commands/account.rs `newpass`; store/users.rs `set_password` | commands::account::tests::newpass_changes_the_password, commands::account::tests::newpass_keeps_the_old_scram_record_when_none_is_made | same; the database first: fixed (R15); the other sessions told: fixed (R35, user decision 2026-12-24, commands::account::tests::newpass_tells_the_other_sessions) |
| L59 | SUSPENDMECommand.cc 36-64 | Usage, not logged in, and one text for every refusal | R commands/account.rs `suspendme` | commands::account::tests::suspendme_refusals | deviation (R23, user decision 2026-12-26: after the right password, a text of its own for a single session and for an account already suspended); a wrong password counted, with the alert: fixed (R36, user decision 2026-12-24, commands::account::tests::suspendme_counts_wrong_passwords) |
| L60 | SUSPENDMECommand.cc 66-79 | GLOBAL_SUSPEND written, flags to every session, notice, `userlog` (1), relay line, history; fails | R commands/account.rs `suspendme`; store/users.rs `set_flags`, `insert_userlog` | commands::account::tests::suspendme_suspends_and_pushes_the_flags | same; a failed write: deviation (R16) |
| L61 | HELLOCommand.cc 20-145; cs:264 (`ALLOW_HELLO` is #undef in the shipped cservice_config.h; the port has HELLO behind `allow_hello`, D13) | Only with `allow_hello`; the checks in order | R commands/account.rs `hello`, `email_ok`; store/users.rs `email_used` | commands::account::tests::hello_needs_its_switch, commands::account::tests::hello_refusals | same; the e-mail check: fixed (R12) |
| L62 | HELLOCommand.cc 147-186; sqlUser.cc 328-350; cs:6979-6981 | The account, its generated password, the three notices, the IP blocked for `hello_block_period` | R commands/account.rs `hello`; store/users.rs `insert_user` | commands::account::tests::hello_makes_an_account, commands::account::tests::generated_passwords_always_log_in, commands::account::tests::hello_blocks_an_ipv6_slash_64 | fixed (R12, R13, R14); the block list pruned (R18) |

### Notes

- GNUWorld code that is not ported because nothing uses it: `AUTH_FAILED` is a result no check gives (kept as
  `AuthResult::Failed` with its text, unreachable); `hasFP` (cs:1702-1712) is not in the login chain (CERT and SET use
  it, phases 10 and 7; its `COUNT(*)` always gives one row); the
  commented-out `setFailedLogins(0)`/`setLastFailedLoginTS(0)` inside the alert block (cs:8466-8467; the reset after
  it is ported); the commented-out `setSupporterNoticedStatus(chanId)` (phase 12); `USE_NOTES`' notes count (D7); the
  commented-out `elog` of NEWPASS's password (NEWPASSCommand.cc 133-134).
- `F_LOGGEDIN` is not kept in memory either (GNUWorld sets it at cs:8433 and clears it at 4426; only `commit` writes it out).
- Phase 2's A2 (`doCommonAuth` of a live `+r` connect, later) is L55.

### Audit fixes (2026-12-24)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| L63 | cs:1640-1651 | An IPR pass counts only for the user it was earned for | R flood.rs `SessionAuth::ipr_user`; dispatch.rs `passes_ipr` | auth::ipr::tests::a_pass_is_for_one_user | fixed (R33) |
| L64 | cs:4419-4439 | After a `Resync`, the fields of sessions the snapshot lacks are dropped | R flood.rs `retain_sessions`; lib.rs `handle` | flood::tests::fields_of_vanished_sessions_are_dropped | deviation (R34) |
| L65 | cservice_crypt.cc 176-186 | A parsed SCRAM record's iterations within 1-100 000; PBKDF2 clamped | R auth/crypto.rs `SCRAM_MAX_ITERATIONS` | auth::crypto::tests::bounds_are_errors_not_panics | deviation (R32) |
| L66 | - | An empty alphabet and a HOTP of other than 6-8 digits are errors, not panics | R auth/crypto.rs `random_string`, `hotp` | auth::crypto::tests::bounds_are_errors_not_panics | new |
| L67 | - | The `Debug` of `AuthRequest`, `User` and `ScramRecord` leaves the password, token, TOTP key and SCRAM data out; the core's dropped-request DEBUG lines name the request kind only (crates/core/src/host/requests.rs, `HostRequest::kind_name`) | R auth/mod.rs, cache/records.rs, auth/crypto.rs; crates/core/src/ctx/request.rs | commands::account::tests::secrets_stay_out_of_debug_output; rustworld-core ctx::request::kind_name_tests::a_submit_names_its_kind_without_its_text | new |

- The IP restriction check (L15-L19) reads the cache, fed by NOTIFY (within about a second) and the 10-minute
  reconcile: a row the web adds or removes takes effect that much later (GNUWorld queries `ip_restrict` at each
  check).
- `lower(users.email)` is indexed in GNUWorld's schema (`users_email_idx`, doc/cservice.sql 253), so HELLO's
  `lower(email) = lower($1)` uses it; nothing is added to the schema.

Status tally (L1-L67; 67 rows): new 4 (L1, L37, L66, L67), same 43 (L2, L3, L4, L6, L8, L9, L10, L11, L12, L14, L15, L16, L17, L18, L19, L21, L22, L24, L25, L26, L27, L28, L30, L33, L34, L35, L36, L38, L39, L40, L41, L42, L43, L44, L45, L46, L48, L53, L55, L57, L58, L60, L61), fixed 10 (L5, L7, L29, L31, L32, L47, L52, L56, L62, L63), deviation 7 (L13, L20, L23, L54, L59, L64, L65), later 3 (L49, L50, L51). Untested: L49, L50, L51 (nothing ported). Phase 5 closed L50 (same, tested). The user's decision of 2026-12-23 fixed L31 (R26), L32 (R30, R38) and L47 (R21), and parts of L27 (R25), L34 and L43 (R27), L36 and L45 (R28). The user's decision of 2026-12-26 made L59 a deviation (R23) and left the TOTP token out of L11's check digit (R39) and `=nick` out of L22's lookup (R29); L13 (R10) is now as GNUWorld in spirit, the module stopping instead of the
process (counted with the deviations).

## Phase 4: access computation and read commands (2026-12-24)

Spec: specs/2026-12-24-mod-cservice-phase-4.md. Deviations S1-S17 are in the deviations file's phase 4 section.

### Access and helpers (task 1)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| V1 | cs:1936-2008 | `getEffectiveAccessLevel` in GNUWorld's order: global suspension, forced level, no level, suspended channel, suspended level (`>` the database time), the admin level on `*`, the access | R access.rs `effective_access_level` | access::tests::effective_access_follows_gnuworlds_steps, access::tests::force_and_global_suspension_come_first | same |
| V2 | cs:1945, 1969-1971, 1984-1986, 6555-6580 | Its three notices, hard-coded English, to every bound session, at every call with `notify`, only for a user with sessions | R access.rs `effective_access_level`, auth/common.rs `notice_all_authed` | access::tests::effective_access_follows_gnuworlds_steps, access::tests::force_and_global_suspension_come_first | same |
| V3 | cs:1401-1411 | `isForced` | R access.rs `is_forced` | access::tests::force_and_global_suspension_come_first | same |
| V4 | cs:1907-1927 | `getCoderAccessLevel`: the access on `coder_channel`, 0 for a global suspension; no coder channel: GNUWorld exits | R access.rs `coder_access_level` | access::tests::the_coder_level_is_the_access_on_the_coder_channel | same; the missing channel: deviation (S5) |
| V5 | libgnuworld/misc.cc 521-537 | `prettyDuration` on the local clock | R text.rs `pretty_duration` | text::tests::pretty_duration_is_gnuworlds | same |
| V6 | libgnuworld/match.cc 32-57, 96-205; match_table.h | `match`: an address against an address, `*` and `?`, `\` escaping only `*` and `?`, ircu's `ToLower` (rfc1459 and Latin-1); a name never matches a `nick!user@host` | R text.rs `gnuworld_match` (a variant: `rustworld_util::glob_match` folds the same classes but escapes every character) | text::tests::gnuworld_match_cases | same; the address parse: technical (S16) |
| V7 | src/Channel.cc 467-526 | `getModeString`: GNUWorld's letter order, the key in clear and a space, the limit with none | R text.rs `mode_string` | text::tests::the_mode_string_is_gnuworlds | same; no `A`/`U`: deviation (S14) |
| V8 | cs:8836-8883 | `outputChannelAccesses`: highest first, auto-invite in bold, a line before 450 bytes, always a last line | R commands/common.rs `output_channel_accesses` (the cache: the query's rows, the registered channels' levels) | access::tests::channel_accesses_are_flushed_at_450 | same; equal levels by name (S11) |
| V9 | cs:5888-5906 | `writeChannelLog`: `[X]: <displayed mask> (<user or Not Logged In>) <message>` at the database time | R commands/common.rs `write_channel_log`; store/logs.rs `insert_channellog` | commands::force::tests::force_gives_the_admin_level, store::logs::tests::adminlog_and_channellog_rows | same (the displayed mask: S12) |
| V10 | cs:5911-5935; sqlUser.cc 220-322; sqlChannel.cc 118-153 | `getLastChannelEvent` (with `ctime`), `getLastEvent`, `getLastSeen`, `getLastHostMask`, `getLastIP`, a channel row by name registered or not | R store/logs.rs; text.rs `ctime` | store::logs::tests::the_reads_of_phase_4, text::tests::ctime_is_cs_ctime | same; `ctime` in UTC (S10(b)) |
| V11 | CHANINFOCommand.cc 277-281 | A session's hidden host whatever its modes (`getAccount() + getHiddenHostSuffix()`) | crates/core/src/query.rs `hidden_host` | rustworld-core query::tests::the_hidden_host_is_shown_without_x_too | same |
| V12 | doc/cservice.sql 342, 420-450, 784-796 | The schema check covers `adminlog` and `channellog`; a missing `get_linked_users` is a warning | R store/schema.rs `NEEDED`; sync.rs `start`; store/logs.rs `has_linked_users` | store::tests::the_schema_check_passes_on_gnuworlds_schema_and_names_what_is_missing, store::logs::tests::get_linked_users_is_looked_for, store::logs::tests::a_missing_get_linked_users_is_a_warning | new |

### FORCE, UNFORCE and the admin log (task 2)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| V13 | FORCECommand.cc 35-84 | FORCE's refusals in order: usage (true), not logged in, admin level under 1 (3), no `#` (89), not registered (7), NOFORCE below 1000 (208) | R commands/force.rs `force` | commands::force::tests::force_refusals | same |
| V14 | FORCECommand.cc 88-106 | The entry (`map::insert`), the relay line, 63 with the current level, the `EV_FORCE` channellog row | R commands/force.rs `force` | commands::force::tests::force_gives_the_admin_level, commands::force::tests::force_refusals | same (a second FORCE keeps the first: S12); it tells the level kept: deviation (S12 fixed part, the user's decision of 2026-12-26) |
| V15 | UNFORCECommand.cc 32-96 | UNFORCE: no `#` check, the entry removed (144 with the forced level; GNUWorld: the current admin level) or 145; succeeds | R commands/force.rs `unforce` | commands::force::tests::unforce_removes_the_entry | same; the level told: deviation (S12 fixed part, the user's decision of 2026-12-26) |
| V16 | cs:2440-2457, 2955-2960 | The cache timer clears every channel's forced levels, with GNUWorld's DEBUG lines; the levels kept across row reloads | R commands/force.rs `clear_forces`; lib.rs `on_cache_timer` | commands::force::tests::the_cache_timer_clears_every_force | same (S3) |
| V17 | cs:845, 862-880 | The `adminlog` row: a client bound before the command, its user's admin level after it, not LOGIN, NEWPASS or SUSPENDME; the command, `st.assemble(1)`, `currentTime()`, the real mask | R dispatch.rs `admin_log`; store/logs.rs `insert_adminlog` | commands::force::tests::adminlog_rows | same; the 255-byte cut: fixed (S6) |
| V18 | cs:863 | `totalCommands` counts the commands that succeed | R dispatch.rs `on_message`; lib.rs `total_commands` | commands::status::tests::status_star | same |

### ACCESS, ISREG, VERIFY, SHOWCOMMANDS (task 3)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| V19 | ACCESSCommand.cc 68-107 | ACCESS: three words (`ACCESS #chan` alone the usage), a login, the channel (an admin's history search of an unregistered one), `*` for admins | R commands/access.rs `access` | commands::access::tests::access_lists_and_patterns, commands::access::tests::access_history_search_and_star | same (S12) |
| V20 | ACCESSCommand.cc 116-227 | The option scan over every word; `-min`/`-max` unsigned against 1000 (24, 25); options 3-6 never reset the scan; `-all` for admins; the query's conditions | R commands/access.rs `options`; store/reads.rs `access_rows` | commands::access::tests::access_options, commands::access::tests::the_option_scan | same |
| V21 | ACCESSCommand.cc 250-357 | The pattern (the third word, `-` is `*`, `=nick`), the automode filters, each user's lines (26, 27, 29 and 193 or 194, 30, 28 with `-modif`), the cut at 15 and the end lines (31-34) | R commands/access.rs `access`, `access_entry`, `automode_shown`, `user_status_flags` | commands::access::tests::access_lists_and_patterns, commands::access::tests::access_options, commands::access::tests::access_suspensions_and_missing_lastseen, commands::access::tests::access_stops_at_fifteen | same; `L`: deviation (S2); the time left: fixed (S10(a)); no `users_lastseen` row: shown, `Never` (deviation, S10(c)); equal levels by name (S11); "more than 15" only past 15, and `LAST SEEN: Never.` (deviation, S12 fixed part, the user's decision of 2026-12-26) |
| V22 | SHOWCOMMANDSCommand.cc 58-143 | The per-channel view: 7 for an unregistered channel (fails); the lines by effective level (with notices) and admin level, the `+`s, PANIC at 42, then the level-0 and operators' lines | R commands/info.rs `showcommands`, `level_lines` | commands::tests::showcommands_per_level, commands::tests::showcommands_level_zero_view | same (S12; without `motd*`, D19) |
| V23 | ISREGCommand.cc 32-55 | ISREG: the registered name (64) or the name given (65); no login | R commands/verify.rs `isreg` | commands::verify::tests::isreg_answers | same |
| V24 | VERIFYCommand.cc 31-81 | VERIFY: not found (5), `+k` (159), not logged in (147 for an operator, else 148), the displayed mask, ` and an IRC operator` (164); no login. An operator is any `+o` client (`isOper()`), a pseudo-user shown as an operator included, for the target here and the sender everywhere (S17) | R commands/verify.rs `verify`, commands/common.rs `is_oper`, dispatch.rs `sender_of` | commands::verify::tests::verify_before_the_levels, dispatch::tests::sender_oper_is_any_plus_o_client | same (S17 withdrawn) |
| V25 | VERIFYCommand.cc 83-155 | The admin level with `verify`; no admin and no coder level (149, fails); alumni (183); 1-500 (150), 501-949 (151), 950-1000 (152) | R commands/verify.rs `verify` | commands::verify::tests::verify_bands | same |
| V26 | VERIFYCommand.cc 87-102, 157-200 (commented out; `cLevel = 0` at 102) | The coder answers on the effective level on `coder_channel`, without notices: 1-199 (160), 200-399 (161), 400-498 (162), 499 and above (163) | R commands/verify.rs `coder_band`, `verify` | commands::verify::tests::verify_bands, commands::verify::tests::the_coder_bands | deviation (D16, S4) |

### CHANINFO, INFO and STATUS (task 4)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| V27 | CHANINFOCommand.cc 66-99 | One handler: usage, a login, `#` anywhere is a channel; an unknown user (73) succeeds | R commands/chaninfo.rs `chaninfo` | commands::chaninfo::tests::info_as_self | same |
| V28 | CHANINFOCommand.cc 102-210 | INFO's flags: who sees which, TOTP and its disabled methods, LANG, AUTOHIDE, MAXLOGINS, INVITE (`deleted = 0`, S1), NONE | R commands/chaninfo.rs `info_flags` | commands::chaninfo::tests::info_as_self, commands::chaninfo::tests::info_by_an_admin_below_800 | same; an unknown language: fixed (S13) |
| V29 | CHANINFOCommand.cc 212-243 | An invisible user to others: one line, the flags, the owned channels to an operator; fails | R commands/chaninfo.rs `user_info` | commands::chaninfo::tests::info_as_others_and_invisible | same |
| V30 | CHANINFOCommand.cc 245-291 | `Information about`, users 1 and 42, the sessions (staff's hidden hosts below 800), OFFLINE, the flags, LAST SEEN | R commands/chaninfo.rs `user_info` | commands::chaninfo::tests::info_as_self, commands::chaninfo::tests::info_as_others_and_invisible, commands::chaninfo::tests::info_by_an_admin_below_800, commands::chaninfo::tests::info_by_an_admin_at_800 | same; `LAST SEEN: Never.` for 0 (deviation, S12 fixed part, the user's decision of 2026-12-26) |
| V31 | CHANINFOCommand.cc 293-373 | For admins: the last 3 comments, fraud, the suspension or unsuspension with the `[Web]: ` rewrite below 800, the e-mail | R commands/chaninfo.rs `user_info`, `web_reason` | commands::chaninfo::tests::info_by_an_admin_below_800, commands::chaninfo::tests::info_by_an_admin_at_800, commands::chaninfo::tests::web_reasons_and_linked_lines | same; no userlog row: fixed (S10(d)) |
| V32 | CHANINFOCommand.cc 374-459 | The last mask (Not Available for staff below 800), the last IP for admins, the channels, the owned channels to an operator, the suspected usernames from 800 (skipped when the function fails) | R commands/chaninfo.rs `user_info`, `linked_lines` | commands::chaninfo::tests::info_as_self, commands::chaninfo::tests::info_by_an_admin_below_800, commands::chaninfo::tests::info_by_an_admin_at_800 | same |
| V33 | CHANINFOCommand.cc 466-654 | An unregistered channel's application view | - | - | later (S8, phase 12) |
| V34 | CHANINFOCommand.cc 655-674 | An unregistered channel: 7, and the last purge for admins | R commands/chaninfo.rs `channel_info` | commands::chaninfo::tests::chaninfo_of_an_unregistered_channel | same; sent as written (S9) |
| V35 | CHANINFOCommand.cc 677-775 | The owners, SPECIAL stops non-admins, the description, the suspension (event 19: word 2, words 5 on), comment, keywords, URL, welcome, TEMP | R commands/chaninfo.rs `channel_info`; store/reads.rs `owners` | commands::chaninfo::tests::chaninfo_of_registered_channels, commands::chaninfo::tests::chaninfo_shows_an_owner_without_lastseen | same; the welcome line: fixed (S9); an owner without a `users_lastseen` row: shown, `Never` (deviation, S10(c)); `<user> - last seen: Never` for 0 (deviation, S12 fixed part, the user's decision of 2026-12-26) |
| V36 | STATUSCommand.cc 40-96 | STATUS' refusals: usage, a login, `*` for admins and coders, not registered, level 1 or an admin level or an operator | R commands/status.rs `status` | commands::status::tests::status_refusals | same |
| V37 | STATUSCommand.cc 98-266 | Members and ops, the modes from 200, in the channel, MassDeopPro, the flags in order and by viewer, FLOODPRO, FLOATLIM, JOINLIM, the active join mode, USERFLAGS | R commands/status.rs `status`, `status_flags`, `floodpro_line` | commands::status::tests::status_lines_by_viewer, commands::status::tests::floodpro_variants | same (NOVOICE: S12; USERFLAGS as written: S9); NOTAKE's parenthesis closed: deviation (S12 fixed part, the user's decision of 2026-12-26) |
| V38 | STATUSCommand.cc 267-359 | The `Auth:` list from the database's levels, nicks shown when in the channel or to an admin, sent before 400 bytes; the forced levels to admins | R commands/status.rs `status`; store/reads.rs `levels_by_access` | commands::status::tests::status_lines_by_viewer, commands::status::tests::the_auth_list_is_flushed_at_400 | same; equal levels by name (S11) |
| V39 | cs:6712-6893 | `STATUS *`: the counts, the network totals, the commands, the uptime, the variables | R commands/status.rs `coder_stats`; store/reads.rs `coder_counts` | commands::status::tests::status_star | deviation (S7) |

### Notes

- GNUWorld code not ported because nothing uses it: the commented-out file `adminLog` (cs:792-805, D17); STATUS'
  commented-out `DB TS` line (STATUSCommand.cc 362-368); CHANINFO's commented-out `Real Name` line and supporters
  check (in the application view, phase 12); `getAccessLevel` (cs:2015-2022), which no phase 4 command calls. The
  `incStat("COMMANDS." + Command)` counters (cs:864) are STATS' (phase 10).
- ACCESS, CHANINFO's owners and STATUS' `Auth:` list read the database, as GNUWorld does (they need
  `users_lastseen`, or GNUWorld's order; `users_lastseen` by a left join since 2026-12-26, S10(c)); `outputChannelAccesses` reads the cache (the same rows).
- VERIFY with no coder channel answers as GNUWorld (level 0, nothing logged); `STATUS *` logs it (S5).
- The flood points of the phase's commands are phase 1's (F-rows): ACCESS 5, CHANINFO and INFO 3, ISREG 4, VERIFY 3,
  STATUS 4, FORCE and UNFORCE 8.

Status tally (V1-V39; 39 rows): same 35 (V1-V11, V13-V25, V27-V32, V34-V38), new 1 (V12), deviation 2 (V26, V39),
later 1 (V33). V4, V6, V7, V10, V14, V15, V17, V21, V28, V30, V31, V34, V35 and V37 also carry a deviation or a fix in their status
(V14, V15, V21, V30, V35 and V37 S12's fixed part, the user's decision of 2026-12-26).
Untested: V33 (nothing ported).

### Audit fixes (2026-12-24)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| V40 | cs:866-868 | The `adminlog` decision on its own: LOGIN, NEWPASS and SUSPENDME never, also when they succeed; a user with no admin level after the command never | R dispatch.rs `admin_log_user` | commands::force::tests::the_adminlog_decision, commands::force::tests::adminlog_rows (each of the three succeeding, counted by `totalCommands`, with no row) | same |
| V41 | cs:5891-5892 | `writeChannelLog` of a client not logged in: `Not Logged In` | R commands/common.rs `write_channel_log` | commands::force::tests::a_channellog_row_of_a_client_not_logged_in | same |
| V42 | CHANINFOCommand.cc 272 | INFO hides the host of an F_OPER user (no `*` level) below admin level 800 | R commands/chaninfo.rs `session_lines` | commands::chaninfo::tests::info_hides_an_f_oper_users_host | same |
| V43 | STATUSCommand.cc 300-307 | With the network channel missing, an admin sees every logged-in user's nicks, anyone else none | R commands/status.rs `auth_lines` | commands::status::tests::auth_nicks_without_the_network_channel | same |

Status tally (V40-V43; 4 rows): same 4. Phase 4 in all (V1-V43; 43 rows): same 39, new 1, deviation 2, later 1.

### User decisions (2026-12-24, after the security review)

- R37's wrong password is refused before step 4, so the IP restriction check never runs for it
  (auth::tests::a_wrong_password_writes_no_ipr_last_used, auth::tests::r37_with_totp_on); SASL EXTERNAL without the
  fingerprint is refused before step 4 (auth::tests::sasl_kinds_and_account_state, which also has SCRAM keep the
  reasons). R22's row expiring at the database time is in force (auth::ipr::tests::a_row_expiring_now_is_in_force).
  Rows L22-L25 and L32 as before.

## Phase 5: channel presence and op commands (2026-12-23)

Spec: specs/2026-12-23-mod-cservice-phase-5.md. Deviations T1-T29 are in the deviations file's phase 5 section.
`P` = channel::presence::tests, `C` = channel::tests.

### Helpers and bans (task 4)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| W1 | cs:1552-1600; 3454-3464, 6391, 6421, 6463 (loads); 2742, 2803 (`updateLevels`) | `getChannelRecord` marks the channel used: every ported lookup (phase 4's read commands included), a load, a registration, a level added or changed; a row reload keeps it | R channel/mod.rs `touch_channel`; sync.rs `mark_used` | C::last_used_follows_gnuworld | same (T5) |
| W2 | cs:914, 1069, 1159 | A channel message, notice or CTCP looks the channel up, so marks it used; a deaf (`+d`, the default) X receives none | R lib.rs `handle` (`NetEvent::Message`) | P::a_channel_message_marks_the_channel_used, P::a_channel_message_marks_nothing_for_a_deaf_x | same (T5) |
| W3 | libgnuworld/misc.cc 618-660 | `stripModes`: the letters `lkAU` take their arguments in order | R channel/mod.rs `strip_modes` | C::strip_modes_is_gnuworlds, C::split_modes_takes_the_first_word | same |
| W4 | banMatcher.cc 40-55; libgnuworld/match.cc 59-75 | `banMatch`: no `@` matches nothing; `match` against nick, ident and the real host, shown host or IP; the hidden form for an account without `+x` | R channel/bans.rs `ban_match`; text.rs `match_client` | C::ban_match_is_gnuworlds, text::tests::the_client_match_is_gnuworlds | same (T3) |
| W5 | cs:5023-5041 | `isBannedOnChan`: the first ban by id that matches; expiry not tested | R channel/bans.rs `is_banned_on_chan` | C::is_banned_on_chan_takes_the_first_ban | same (T3) |
| W6 | cs:5051-5075, 4707-4737 | `checkBansOnJoin`, `doAllBansOnChan` | stubs (no ban) | - | later (phase 8, T3) |
| W7 | cs:4516-4705 | The four deop and devoice helpers: registered, X in and opped; deop skips `+k`, devoice does not; STRICTOP's below 100 or not logged in; the suspended user's sessions | R channel/enforce.rs | C::the_deop_helpers_and_their_guards | same |
| W8 | cs:5406-5421 | `doAutoTopic`: AUTOTOPIC, the description and ` ( url )`, the last topic time set whether or not the channel exists | R channel/enforce.rs `do_auto_topic` | C::the_auto_topic | same |
| W9 | cs:4739-4793; src/server.cc 2037-2096, 2524-2569; src/Channel_modes.cc 57-171 | `doTheRightThing`: X not opped: server `+R`, server op, X's stored modes through `xServer::Mode`'s parse and `changeModes`' filter (nothing sent when they leave nothing or refuse them; stored `R` goes, `u`/`M` refuse them at protocol 10, `Z` goes), the INFO line; the auto-topic; `BAN_CHECK_ON_BURST`; NOOP or SUSPEND; STRICTOP | R channel/enforce.rs `do_the_right_thing`, `reop`; channel/modes.rs `change_modes` | C::do_the_right_thing_order, C::do_the_right_thing_filters_the_stored_modes, channel::modes::tests | same (NOVOICE: T2; `+R` without the TS: T13; the filter as GNUWorld: T23, the user's decision of 2026-12-25; `xServer::Mode`'s parse as GNUWorld except `Z` accepted: T40, the user's decision of 2026-12-26) |
| W10 | JOINCommand.cc 84-89; PARTCommand.cc 86-102; SETCommand.cc 1341-1360 | X into or out of a registered channel: `in_chan`, the join count, the join with `+R`, the TS and op, or the part | R channel/mod.rs `join_registered_channel`, `part_registered_channel` | C::join_and_part_helpers | same |
| W11 | src/server.cc 2037-2096, 2135-2170 | `changeMembers`: a target not on the channel, a deop of `+k` and a change that changes nothing dropped; one act | R channel/mod.rs `change_members` | C::the_deop_helpers_and_their_guards, commands::op::tests::op_targets | same (a repeat sent once: T24) |

### Presence (task 5)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| W12 | cs:414-481 | `BurstChannels`: every held channel but `*`; an older network TS taken; AUTOJOIN joined opped with the TS and the modes (`R` added, `l` stripped under FLOATLIM), `in_chan` and the join count; any other existing channel `+R` by the server; "Channel join complete." | R channel/presence.rs `burst_channels`, `burst_modes` | P::the_burst_modes, P::the_burst_joins_and_registers | same (`R` in the letters: fixed, T16; `+R` without the TS: T13) |
| W13 | cs:414 (at each link) | The burst's trigger: X's `UserConnected`, or a `Ready` holding X before this load burst; once per link-up; a channel X is on after a hot upgrade not joined again; after a hot upgrade a registered channel X is on that is not AUTOJOIN is parted (T18); a channel held already not counted again | R channel/presence.rs `burst_on_connect`, `burst_on_ready` | P::the_burst_runs_once_per_link_up, P::fixes::the_reburst_count_and_the_hot_upgrade_part | deviation (T8, T18) |
| W14 | cs:3105-3115, 457-463 | X's own join runs `doTheRightThing`; X's op from the same update is not a mode event | R channel/presence.rs `on_channel_join`, `on_member_status` | P::own_join_runs_the_right_thing_once | deviation (T19; the burst join sets the auto-topic: T38) |
| W15 | cs:4804-5007 | `handleChannelJoin` in GNUWorld's order: `+R` also when X is out; X in; bans; auto-topic after `topic_duration`; logged in, access, level row; the auto-mode: AUTOOP unless NOOP or STRICTOP below 100, else AUTOVOICE (the login's rule) | R channel/presence.rs `handle_channel_join`; channel/mod.rs `auto_mode` | P::a_join_in_gnuworlds_order, C::the_auto_mode_rule | deviation (T12, decided 2026-12-23; bans: T3; the judge's branch: later, phase 12; the join limit: later, phase 9; the welcome: gone, T15; NOVOICE: T2) |
| W16 | cs:4180-4330 | `OnChannelModeO`: NOOP, global suspension, STRICTOP and a ban at 75 or less undone with their notices; the bad setter deopped but `+k`; the NOOP and STRICTOP notices; one deop; X opped runs `doTheRightThing`; X deopped relays "I've been deopped on %s!" and reops; the notices in the recipient's language (1001-1003, 59, 60; GNUWorld's English the default); X never deopped, a setter that is X is X; a plain member's redundant `+o` beside an op's does not make it the setter (W39) | R channel/presence.rs `on_member_status` | P::member_status_enforcement, P::x_deopped_and_opped, P::fixes::enforcement_notices_in_the_recipients_language, P::fixes::x_never_deops_itself | deviation (T12, T34; X deopped reops at once: T39; T11, T20; the relay line: B2; MASSDEOPPRO: later, phase 9) |
| W17 | cs:4120-4177 | `OnChannelModeV`: the NOVOICE flag cleared from memory, the rest compiled out | marks the channel used only | P::member_status_enforcement (a voice change) | deviation (T2, T15) |
| W18 | cs:2489-2502, 2928-2935 | `performReops` every `connection_check_frequency` | R channel/presence.rs `perform_reops`; lib.rs `on_reop_timer` | P::the_reop_timer | same (T10) |
| W19 | cs:2459-2477 | The idle part: registered, unused for `part_idle_chan`, `in_chan`, not SPECIAL; `in_chan`, AUTOJOIN written, the join count, channellog 11, the INFO line, the part; AUTOJOIN cleared in the row (`flags & ~AUTOJOIN`), the cache taking the flags written | R channel/presence.rs `part_idle_channels` | P::the_idle_part, P::fixes::the_idle_part_clears_autojoin_in_the_row | same (T6; a future `last_used`: fixed, T17; the row cleared in place: fixed, T36) |
| W20 | cs:2678 | `doAutoTopic` on a changed row | R sync.rs `web_auto_topics` | P::the_web_sets_the_auto_topic | deviation (T4) |
| W21 | - | Scopes `channel.mode`, `channel.kick`, `channel.topic`, `channel.invite`, `channel.clearmode`, `channel.register`, `channel.burst`, `channel.burst.ts` with their notes (and `pseudo`'s note naming OPLOG); the subscription to `Join`, `Part`, `MemberStatus` (`ChannelModeChange` dropped: unused); the grant block | R lib.rs `SCOPE_NOTES`, `manifest` | tests::the_manifest_declares_the_pseudo_user; rustworld grant.rs the_docs_quote_the_commands_output | new |

### OP, DEOP, VOICE, DEVOICE (task 6)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| W22 | OPCommand.cc 57-108 (and the same in the other commands) | The channel preamble: logged in, registered (7), X in it (18), the access with notices (3), the channel on the network (4) | R commands/op.rs `channel_preamble` | commands::op::tests::op_refusals_in_order | same |
| W23 | OPCommand.cc 113-147; DEOPCommand.cc 100-108 | OP and DEOP need X opped (171 with its default for both; GNUWorld's DEOP hard-codes the text); OP refused under NOOP (84) | R commands/op.rs `members` | commands::op::tests::levels_and_x_not_opped, commands::op::tests::op_refusals_in_order, commands::op::tests::op_and_deop_share_response_171 | deviation (T12, decided 2026-12-23) |
| W24 | OPCommand.cc 149-276; DEOPCommand.cc 121-218; VOICECommand.cc 123-210; DEVOICECommand.cc 107-185 | The targets: space-separated, or comma-separated from a third word with a comma; none is the sender; each refused with its notice (5, 6, 11, 12, 15, 16, 66, 85, 86, the suspension and the ban) or kept once; OP's suspension and ban refusals in the sender's language (1001, 1002) | R commands/op.rs `targets`, `check_target`, `op_target` | commands::op::tests::the_target_words, commands::op::tests::op_targets, commands::op::tests::op_suspended_strictop_and_banned, commands::op::tests::deop_targets, commands::op::tests::voice_and_devoice_targets | same |
| W25 | OPCommand.cc 262-275 (and the same in the others) | A kept target other than the sender told in its own language (8, 13, 9, 14) | R commands/op.rs `members` | commands::op::tests::target_language | same |
| W26 | OPCommand.cc 280-300; src/client.cc 384-405 | One mode act of the kept targets from X; OPLOG `<nick> (<user>) opped: <nicks>` as `WALLCHOPS` | R commands/op.rs `members`, `oplog`, `notice_channel_ops` | commands::op::tests::oplog_as_wallchops | same |
| W27 | cs:862-880 | The return values (the usage true, a refusal false, true once the preamble and X's op passed) and the adminlog rows | R commands/op.rs `members` | commands::op::tests::adminlog_rows | same |

### INVITE, TOPIC, MODE, KICK, CLEARMODE (task 7)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| W28 | INVITECommand.cc 42-128 | INVITE: 10 channels in either form; the ban notice in the sender's language (1006), per channel 7, 18, 3, a ban at 75 or more; X's invite of the sender; no empty check | R commands/invite.rs | commands::invite::tests::invite_refusals_and_the_invite, commands::invite::tests::invite_ban_notice, commands::invite::tests::invite_caps | deviation (T12, decided 2026-12-23) |
| W29 | TOPICCommand.cc 46-104 | TOPIC: the preamble (the empty notice as typed), 145 bytes of what is sent, `(<user>) <topic>` (141; GNUWorld's are `assemble(2)`'s), `(<user>) <topic>` from X | R commands/topic.rs | commands::topic::tests::topic_in_order, commands::topic::tests::topic_at_145_and_146 | deviation (T12, decided 2026-12-23) |
| W30 | MODECommand.cc 89-317; src/server.cc 2037-2096, 2524-2569; src/Channel_modes.cc 57-171 | MODE's letters: `o`/`v` the hint, `b` masks, `k`'s rules (223, 224), `+l` a number, last, the kept letters (never `R`, `Z`, `A`, `U`: `MODE -R` alone is the usage), the signs; the arguments a list to the act, never split again; a mask or key with a control character or whitespace refused; the change through `xServer::Mode`'s parse (an invalid key, limit or mask refuses it) and `changeModes`' filter (a ban there or not there dropped, `-k` on a channel without a key dropped, the signs once per turn; nothing left or refused: no act, the replies and OPLOG unchanged) | R commands/mode.rs `parse_modes`, `mode`; channel/modes.rs `change_modes` | commands::mode::tests::the_letters, commands::mode::tests::the_signs, commands::mode::tests::the_bans, commands::mode::tests::the_key, commands::mode::tests::the_limit, commands::mode::tests::u_and_m_need_protocol_11, commands::mode::tests::an_argument_with_a_tab, commands::mode::tests::the_change_filtered_as_change_modes, commands::mode::tests::mode_never_sends_r, commands::mode::tests::the_change_parsed_as_parse_modes, channel::modes::tests | same (`u`, `M`: T21; the filter as GNUWorld: T23, the user's decision of 2026-12-25; `xServer::Mode`'s parse as GNUWorld except `Z` accepted: T40, the user's decision of 2026-12-26; arguments: T33) |
| W31 | MODECommand.cc 45-88, 287-319 | MODE: the usage and preamble; one act; the reply (221), the bans (222), OPLOG, the hint (220); the network's refusal logged at DEBUG | R commands/mode.rs `mode` | commands::mode::tests::mode_refusals_in_order, commands::mode::tests::the_reply_after_the_wait, commands::mode::tests::the_reply_after_a_timeout, commands::mode::tests::mode_adminlog | deviation (T9, T33) |
| W32 | KICKCommand.cc 41-219 | KICK: masks from 200 with the CIDR check, the sender and `+k` skipped; nick targets 5, 6, 66 end it; no match (34); the reason forms; X's kicks; the kicks one paced batch, each member once (a set); a mask matches the real host too, as GNUWorld (KICKCommand.cc 116-117): an op at 200 can tell from a kick whether a `+x` member's real host matches (audit, security L5: parity, no change) | R commands/kick.rs | commands::kick::tests::kick_refusals_in_order, commands::kick::tests::kick_nicks, commands::kick::tests::kick_masks, commands::kick::tests::kicks_are_one_paced_batch, commands::kick::tests::one_kick_is_capped | same (each member once: T24; NOTAKE: later, T25; paced and capped at 500: T32) |
| W33 | libgnuworld/misc.cc 185-192, 300-333 | `IsNumeric`, `validUserMask`, `validCIDRLength` | R text.rs `is_numeric`, `valid_user_mask`, `valid_cidr_length` | text::tests::the_numeric_check_is_gnuworlds, text::tests::the_user_mask_check_is_gnuworlds, text::tests::the_cidr_length_check_is_gnuworlds | same (T26) |
| W34 | CLEARMODECommand.cc 45-115 | CLEARMODE: the preamble (400, the empty notice as typed), `mstnipklrDcCuMZ` cleared, 156, OPLOG | R commands/mode.rs `clearmode` | commands::mode::tests::clearmode | deviation (T22; no op check: T12) |

### JOIN, PART, login auto-modes (task 8)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| W35 | JOINCommand.cc 40-92 | JOIN: 7, the access (3) before X in it (167); channellog 2; the join | R commands/joinpart.rs `join` | commands::joinpart::tests::join_in_order, commands::joinpart::tests::join_without_a_channel_ts, commands::joinpart::tests::join_with_x_already_a_member | same (T7) |
| W36 | PARTCommand.cc 40-103 | PART: 7, X in it (18) before the access (3); the forced and normal reasons and channellog rows | R commands/joinpart.rs `part` | commands::joinpart::tests::part_refusals_in_order, commands::joinpart::tests::part_normal_and_forced | same (T7, T28) |
| W37 | cs:8554-8561 | The login's ban check of the client's channels X is in | R auth/common.rs `do_common_auth` (inert) | auth::common::tests::the_clients_channels_are_looked_up_for_bans | later (phase 8, T29) |
| W38 | cs:8563-8685 | The login's auto-op, auto-voice and auto-invite, each skip; the join's auto-mode rule (AUTOOP unless NOOP or STRICTOP below 100, else AUTOVOICE); the invite's ban notice (1006) | R auth/common.rs `auto_modes_at_login` | auth::common::tests::auto_op_and_auto_voice, auth::common::tests::each_skip, auth::common::tests::noop_and_strictop, auth::common::tests::auto_invite_and_the_ban_notice, auth::common::tests::only_a_real_login_runs_the_hook, auth::common::tests::a_suspended_user_gets_no_auto_modes | deviation (T12, decided 2026-12-23; T27) |

### Core: member status actors and WALLCHOPS (tasks 1, 2, 3)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| W39 | libircu/msg_B.cc 373-392; cs:4180-4181 (`theChanUser`) | `MemberStatus` carries `by` (the mode's user: a member, a service granted `channel.mode`, a `PseudoAct`'s pseudo-user; `None` for a server, a burst, a CLEARMODE, a TS takeover, a refused or no-op mode), `was_op` and `was_voice`; of several changes that happened, an op's (op in `old`), a server's or a granted service's wins over a plain member's, the last within a class | crates/core/src/derive.rs, derive/hints.rs, event/mod.rs | rustworld-core derive_member_status (a_members_mode_names_the_actor, server_burst_and_clearmode_give_no_actor, ts_takeover_gives_no_actor, a_non_members_mode_gives_no_actor, pseudo_act_names_the_pseudo_user, deop_then_op_gives_no_event, previous_status_is_kept_across_op, a_refused_mode_does_not_take_the_credit, clearmode_wipes_only_its_letters and the others), an_ops_change_is_preferred_over_a_plain_members | new (T1; the class rule: T35) |
| W40 | src/client.cc 384-405 (`NoticeChannelOps`) | `MsgKind::Wallchops`, outbound only, from a pseudo-user to a channel; refused from the server or to a user or a broadcast; mapped to ircu3's kind; inbound still dropped | crates/mesh/src/types.rs, crates/core/src/scope.rs, crates/mesh-ircu3/src/mapping.rs | rustworld-core scope::tests::a_wallchops_goes_from_a_pseudo_user_to_a_channel_only; rustworld-mesh-ircu3 mapping::tests::kinds, wallchops a_wallchops_reaches_the_channel_operators_only | new (T1) |
| W41 | cs:472, 4926 (`Mode` with the registration TS) | A server `Mode` with a TS (G2) | - | - | later (task 3; T13 until then) |

### Audit fixes and user decisions (2026-12-23)

| # | GNUWorld | RustWorld | Impl | Test | Status |
|---|---|---|---|---|---|
| W42 | PURGECommand.cc 224-235 (GNUWorld never sees a web purge, Q4) | A purge from the web or a deleted channel: the server's `-R` when the channel exists; when X was in it (`ChannelPurged.in_chan`), X's part with no reason and the join count down | R channel/mod.rs `leave_purged_channel`; sync.rs `purged_channels`; cache/mod.rs `purge_channel` | P::fixes::a_web_purge_leaves_the_channel, P::fixes::a_purge_whose_name_is_still_held_leaves_nothing, cache::tests::a_purged_channel_takes_its_levels_and_bans | deviation (T30) |
| W43 | - (`OnChannelModeO` misses no line) | After a `Resync`, and at a `Ready` once the load has burst, the sweep (`doTheRightThing`'s reop and deops, no auto-topic, `last_used` untouched) on every channel X is in, at most once per `connection_check_frequency` (a due one run by the reop timer), paced | R channel/sweep.rs `request_sweep`, `reop_tick`, `sweep_channels`; channel/presence.rs `burst_on_ready`; lib.rs `handle` | P::sweep::a_sweep_sets_no_topic_and_leaves_last_used, P::sweep::a_sweep_under_strictop_and_with_nothing_to_do, P::sweep::resyncs_inside_the_window_sweep_once, P::sweep::resync_and_ready_request_the_sweep | deviation (T31) |
| W44 | cs:5008-5014, 1304-1306 (`OnPart`, `handleChannelPart`'s `getChannelRecord`) | A part from a registered channel marks it used; the rest of `handleChannelPart` is phase 9's | R lib.rs `handle` (`NetEvent::Part`) | P::fixes::a_part_marks_the_channel_used | same (T5) |
| W45 | cs:461, 2476, JOINCommand.cc 89 and the like (`joinCount`) | The join count up only when X was not in the channel already; the gauge `channels_joined` | R channel/mod.rs `count_join`; metrics.rs | P::fixes::the_reburst_count_and_the_hot_upgrade_part, C::join_and_part_helpers | deviation (T37) |
| W46 | - (GNUWorld's sends do not fail) | The channel acts the host refuses while one event is handled logged once, a count with the last reason | R channel/mod.rs `Cservice::act`, `log_refusals`, `Refusals` | P::fixes::refused_acts_are_logged_once | deviation (T32) |
| W47 | SUSPENDMECommand.cc 51-55; cs:7038-7043 | SUSPENDME refused (`Self-suspension failed.`) for a client at `MAX_FAILED_LOGINS`, before the password; its wrong password raises the client's count | R commands/account.rs `suspendme` | commands::account::tests::suspendme_has_logins_client_cap, commands::account::tests::suspendme_counts_wrong_passwords | fixed (R40, user decision 2026-12-23) |

### Notes

- Phase 5 closes L50 (W38), Y3 (W20) and A11's idle part (W19); G1's channels are X's own joins (W12).
- GNUWorld's channel message, notice and CTCP handlers (cs:914, 1069, 1159) look the channel up first, so a message
  in a registered channel marks it used (W2). X is deaf (`+idk`) by default, so its server sends it none and the mark
  never happens; RustWorld's core delivers them, so X2 marks a channel only when configured without `+d` (the
  differential's F2, where X2 kept an idle channel GNUWorld parted).
- A web purge (`registered_ts` set to 0, phase 2's `ChannelPurged`, Q4) is left as PURGE leaves it (W42, T30): the
  helper is the one phase 10's PURGE is to call. Q4's network side is met for the purge.
- Not ported because nothing uses it yet: `OnChannelModeO`'s `deopCounter` (MASSDEOPPRO, phase 9), the judge's branch
  of `handleChannelJoin` (cs:4814-4900, phase 12), `doJoinLimit` and `updateLimits` (phase 9), the body of
  `handleChannelPart` (phase 9; its lookup is W44).
- The flood points of the phase's commands are phase 1's (F-rows): OP, DEOP, VOICE and DEVOICE 3, INVITE 2, TOPIC,
  MODE, KICK and CLEARMODE 4, JOIN and PART 8.
- **Differential stage (task 11)**: tags the tester will need besides phases 1-4's (J5 and S18 are now "same"):
  - T13: the TS of every registered channel X does not join (not AUTOJOIN) or that gets its `+R` from a client's
    join: GNUWorld's X gives it the registration TS, X2 leaves the channel's own, until G2 lands;
  - T11: the order of the deop lines of a burst or an enforcement (normalised);
  - T8 and T18: when the burst runs (X2's when its pseudo-user appears; a hot upgrade joins nothing);
  - T4: GNUWorld sets the auto-topic for any changed row at its poll (up to `update_interval` later), X2 only for a
    change of the description, url or AUTOTOPIC, within a second;
  - T9: MODE's reply after the network's answer;
  - T16: a stored `channel_mode` with a key (GNUWorld's key gains an `R`);
  - T22: CLEARMODE's lines (X2 sends one clear-mode act; GNUWorld's X a mode change of what is set, nothing when not
    opped);
  - T24: KICK of a member named twice, or matched by two masks (X2 kicks once);
  - T25: KICK on a NOTAKE channel;
  - B2: the relay line `I've been deopped on %s!`;
  - T14: a channel registered during the run (X2 joins it only at its next start).
  - T12 (decided 2026-12-23): a join or a login with AUTOOP and AUTOVOICE, or under NOOP or STRICTOP (one rule in
    X2); INVITE of 10 space-separated channels; TOPIC near 145 bytes with the `(<user>) ` prefix; the enforcement
    notices are the same in English (X2 looks them up under 1001-1006);
  - T30: a channel purged on the web (X2 parts it and sends `-R`; GNUWorld's X does nothing);
  - T31: a resync or a link up again (X2 enforces its channels again);
  - T32: KICK of many members (X2 paces them);
  - T33: MODE with a tab in an argument;
  - T18: a hot upgrade with X on a non-AUTOJOIN channel (X2 parts it).

Status tally (W1-W47; 47 rows): same 25 (W1-W5, W7-W12, W14, W18, W19, W22, W24-W27, W30, W32, W33, W35, W36,
W44), new 3 (W21, W39, W40), deviation 15 (W13, W15-W17, W20, W23, W28, W29, W31, W34, W38, W42, W43, W45, W46),
fixed 1 (W47), later 3 (W6, W37, W41). W9, W11, W12, W19, W24, W30, W32, W33, W35 and W36 also carry a deviation or
a fix in their status. Untested: W6, W41 (nothing ported).

## Phase 6: access-list commands (2026-12-27)

Spec: specs/2026-12-27-mod-cservice-phase-6.md. Deviations U1-U8 are in the deviations file's phase 6 section.
`A` = commands::adduser::tests, `RM` = commands::remuser::tests, `MI` = commands::modinfo::tests, `SU` =
commands::suspend::tests, `AC` = commands::addcomment::tests.

### Helpers and storage (task 1)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| M1 | ADDUSERCommand.cc 52-53, 163-169 | ADDUSER's INSERT: `channel_id`, `user_id`, `access`, `flags`, `added`, `added_by`, `last_modif`, `last_modif_by`, `last_updated` (the three times `currentTime()`) | R store/levels.rs `insert_level` | store::levels::tests::insert_level_writes_adduser_s_columns | same |
| M2 | sqlLevel.cc 109-132 | `sqlLevel::commit`: every column of the record, `last_updated` the database's time, by `(channel_id, user_id)`; a vanished row is no error (`Exec` succeeds) | R store/levels.rs `commit_level` | store::levels::tests::commit_level_writes_every_column | same |
| M3 | REMUSERCommand.cc 56, 159-162 | REMUSER's DELETE by `(channel_id, user_id)`; none left is no error | R store/levels.rs `delete_level` | store::levels::tests::delete_level_deletes_the_key | same |
| M4 | ADDUSERCommand.cc 184-195; REMUSERCommand.cc 180-182; the commits' in-memory change | The cache after each level write: the row read back when the write succeeds (the database's values, `last_updated` included), kept when it fails; the NOTIFY echo of X's own write changes nothing | R levels.rs `add_level`, `remove_level`, `commit_level`, `reload_level` | levels::tests (an_added_level…, a_committed_level…, a_removed_level…, the_cache_holds_the_row_as_stored) | deviation (U3) |
| M5 | cs:6582-6602 | `NoteAllAuthedClients` online: the text (cut at 1023 bytes, the 1024-byte buffer) to every bound session in binding order, each counted towards its output (`setOutputTotal`); nothing without X on the network (`Connected && MyUplink`) or for an empty text | R notes.rs `note_all_authed_clients` | notes::tests::a_bound_user_is_told_on_every_session, notes::tests::nothing_for_an_empty_text_or_without_x | same (U5) |
| M6 | cs:6603-6621, 6976-6977 | Offline: the trim at `max_notes` (the rows of the oldest time, one trim per note), then the insert with the database's time; `max_notes` 0 is 7; one transaction | R notes.rs; store/users.rs `save_notice`; config.rs `max_notes` | notes::tests::an_absent_user_gets_the_note_saved_trimmed_to_max_notes, notes::tests::max_notes_zero_is_seven_and_the_trim_takes_the_oldest_time, config::tests::max_notes_defaults_to_seven_and_zero_means_seven | same (U2) |
| M7 | cs:6608-6611 | The trim's DELETE has no `user_id` in its outer condition, deleting other users' notices of the same time | `user_id = $1` added | notes::tests::the_trim_leaves_other_users_notices | fixed (U7) |
| M8 | cs:2840-2855 | `getChannelManager`: the users with a cached level of exactly 500 (suspended or not) | R notes.rs `channel_managers` | notes::tests::the_managers_are_exactly_the_level_500_users | same (U6) |
| M9 | cs:6642-6647 | `NoteChannelManager`: each manager noted; the text used as a printf format | The text as it is | notes::tests::the_managers_are_noted_with_the_text_as_it_is | deviation (U1) |
| M10 | libgnuworld/misc.cc 198-219 | `IsTimeSpec`: a digit first, then digits and at most one of `smhd` (any case); the empty string passes | R text.rs `is_time_spec` | text::tests::the_time_spec_check_is_gnuworlds | same |
| M11 | libgnuworld/misc.cc 225-249 | `extractTime`: the unit from the last character only (`1h30` is 1 in the default unit), the default 0 read as 1, `atoi` (glibc's `strtol` narrowed to `int`) times the unit in `unsigned int`, so never negative | R text.rs `extract_time` | text::tests::extract_time_is_gnuworlds | same |
| M12 | cs:5958-5962 | `dbErrorMessage`: the text, `dbErrors` counted (GNUWorld never reads it) | R commands/common.rs `db_error_message`; lib.rs `db_errors` | A::a_failed_insert_is_the_database_error | same |

### ADDUSER, REMUSER, ADDCOMMENT (task 2)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| M13 | ADDUSERCommand.cc 55-117 | ADDUSER's order: the usage (true), logged in, 7, 400 (800 on `*`, the word as typed) with the access notices, 35 before 36 (`atoi`), 73 (`=nick` taken) | R commands/adduser.rs | A::adduser_refusals_in_order, A::access_higher_before_the_range, A::on_star_800_and_invis | same |
| M14 | ADDUSERCommand.cc 125-144 | A level with a non-zero access (37 with it); NOADDUSER (173 with its default) | R commands/adduser.rs | A::already_there_and_noadduser | same |
| M15 | ADDUSERCommand.cc 150-195 | USERFLAGS 1 AUTOOP, 2 AUTOVOICE, else none; `(<user>) <nick!ident@host>`; the insert, then the cache | R commands/adduser.rs | A::the_new_level_takes_the_userflags | same |
| M16 | ADDUSERCommand.cc 170-179, 204-215 | 38; the target noted in its language (187) unless the sender; the managers below 500; a failed insert `dbErrorMessage`; true after any insert | R commands/adduser.rs | A::the_target_is_noted_and_no_manager_at_500, A::the_managers_are_noted_below_500, A::adding_oneself_is_not_noted, A::a_failed_insert_is_the_database_error | same |
| M17 | ADDUSERCommand.cc 200-203 | On `*` the target's INVIS set and its row written (`last_updated_by` the client's `nick!ident@host`) | R commands/adduser.rs `set_invisible` | A::on_star_800_and_invis | same (U4f; `flags` and the update columns only: R7) |
| M18 | REMUSERCommand.cc 49-124 | REMUSER's order: the usage, logged in, 7, the target looked up before the access check (3 only for a known other target), 73, 75 | R commands/remuser.rs | RM::remuser_refusals_in_order | same (U4g) |
| M19 | REMUSERCommand.cc 133-153 | `*` and the sender (93, the table's text), a level of 500 and the sender (94), another at or above the sender's access (93) | R commands/remuser.rs | RM::star_self_owner_self_and_equal_level, RM::anyone_removes_themselves | same (U4g) |
| M20 | REMUSERCommand.cc 159-197 | The delete; 95; the target noted (189) unless the sender; the `*`-self line (unreachable); `dbErrorMessage`; then, success or not, the STRICTOP deop on a channel on the network and the managers below 500; true | R commands/remuser.rs | RM::anyone_removes_themselves, RM::an_offline_target_gets_the_note_saved, RM::strictop_deops_the_removed_user, RM::a_failed_delete_keeps_the_level | same (a failed delete keeps the level: U3) |
| M21 | ADDCOMMENTCommand.cc 33-73 | ADDCOMMENT: the usage; logged in without a notice; an admin level below 600 silent (false); 73; `userlog` 5 `<comment> (By <user>)` (`writeEvent`, sqlUser.cc 286-301), empty with the name alone; the two texts; true | R commands/addcomment.rs; store/users.rs `insert_userlog` | AC::addcomment_refusals_are_silent, AC::the_comment_and_the_blank | same (U4h) |

### MODINFO (task 3)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| M22 | MODINFOCommand.cc 44-70 | The usage (true) for fewer than four words, an unknown subcommand, ACCESS or AUTOMODE without a fifth word; then logged in | R commands/modinfo.rs `modinfo` | MI::the_short_forms_are_the_usage | same |
| M23 | MODINFOCommand.cc 72-110 | TOTP: admin level 800, the user ("I can't find %s anywhere"), not the sender, OFF clears `F_TOTP_ENABLED` and writes the row (failure "Failed to disable totp for %s"), the flags pushed, true; already off, ON, another option false; word 1 as typed | R commands/modinfo.rs `totp` | MI::totp_off, MI::totp_off_failed | same (U4e; the push after the write: U8; R7) |
| M24 | MODINFOCommand.cc 112-144 | The channel (7); 400, 800 on `*`, 1 for INVITE, with the access notices | R commands/modinfo.rs `modinfo` | MI::access_levels_and_targets, MI::invite | same |
| M25 | MODINFOCommand.cc 146-190 | INVITE: no own level (a forced admin) 3; `*` the potatoes; ON/OFF `F_AUTOINVITE` committed, 178; else the usage; false throughout | R commands/modinfo.rs `invite` | MI::invite | same (U4d) |
| M26 | MODINFOCommand.cc 196-218 | The target (73), its level (`getAccessLevel` 0: 75) | R commands/modinfo.rs `modinfo`, `Cservice::access_level` | MI::access_levels_and_targets | same |
| M27 | MODINFOCommand.cc 224-311 | ACCESS: 76 unless forced (`isForced`), 36, 77; the access, `last_modif(_by)`, the unsuspension reason cleared, the auto-flags dropped below 25/100 and added from 25/100 by USERFLAGS 2/1; committed unchecked; 78; 188 to the target unless the sender; the managers below 500; true | R commands/modinfo.rs `access` | MI::access_refusals_and_the_forced_sender, MI::access_auto_flags_and_the_reason | same (an unchecked commit that fails: U3) |
| M28 | MODINFOCommand.cc 313-390 | AUTOMODE: `*` the ego line; 76 above, or equal and not the sender; OP/VOICE/NONE as written, committed, 79/80/81, false; `last_modif` untouched; else the usage (true) | R commands/modinfo.rs `automode` | MI::automode | same (U4d) |

### SUSPEND and UNSUSPEND (task 4)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| M29 | SUSPENDCommand.cc 43-106 | The usage; logged in; a word with neither `#` nor `*` first is a user: admin level 0 the usage (true), below 750 3 (true), 73 (true), the target's admin level at or above (135, false), already suspended (true) | R commands/suspend.rs `suspend`, `global_suspend` | SU::global::global_suspend_refusals, SU::suspend_refusals_in_order | same (U4h) |
| M30 | SUSPENDCommand.cc 108-144 | GLOBAL_SUSPEND set and written, the flags pushed, the reply, `userlog` 1 (`assemble(2)`), each session deopped in the registered STRICTOP channels it is opped in (each channel's record looked up, so marked used) and told; the admin relay line; true | R commands/suspend.rs `global_suspend`, `set_global_suspend` | SU::global::global_suspend | same (no level dropped: U3; the push after the write: U8; a channel deopped once for all the user's sessions, as GNUWorld's own channel state gives) |
| M31 | SUSPENDCommand.cc 147-202 | Channel: fewer than four words the usage; 7; 100 (600 on `*`); 73 (true); `getAccessLevel` 0: 75 (true); at or above the sender's access: 135 (false) | R commands/suspend.rs `channel_suspend`, `channel_preamble` | SU::suspend_refusals_in_order | same |
| M32 | SUSPENDCommand.cc 204-237 | The duration (no time spec: the reason from word 3 and 3 hours; else `extractTime(word, 60)`), a numeric word 4 the suspend level else the reason, word 5 on the reason; over a year (negative impossible: M11) 137 (true); an empty reason "No reason supplied." | R commands/suspend.rs `parse_suspension` | SU::the_suspension_is_parsed_as_gnuworld_parses_it, SU::suspend_refusals_in_order, SU::the_reason_length | same |
| M33 | SUSPENDCommand.cc 239-286 | A duration of 0 cancels: a higher suspend level refused, the reason's length, expiry/suspender/reason cleared, the last change; a failed commit "Error updating channel status." with the ERROR line; 138; 186 and the managers' note unless the sender | R commands/suspend.rs `cancel_suspension`, `commit_cancellation` | SU::a_duration_of_zero_cancels, SU::a_failed_cancellation | same (U4c) |
| M34 | SUSPENDCommand.cc 288-342 | Already suspended (139, false); a reason not 2-300 bytes (192, false); the suspend level clamped to 1..min(access, 500); the expiry, `nick!ident@host`, the level, the reason, the last change, committed unchecked; the STRICTOP deop; 140 with `prettyDuration(currentTime() - duration)` (from the local clock); 185 and the managers unless the sender; true | R commands/suspend.rs `channel_suspend` | SU::a_suspension_is_written_and_deops_under_strictop, SU::the_suspend_level_is_clamped, SU::the_reason_length, SU::the_duration_text_counts_from_the_local_clock | same |
| M35 | UNSUSPENDCommand.cc 44-56 | The usage; not logged in: two notices | R commands/suspend.rs `unsuspend` | SU::unsuspend_refusals_in_order | same (U4a) |
| M36 | UNSUSPENDCommand.cc 65-106 | Global: below 750 the usage (true); 73 (true); not suspended (true); cleared and written, the flags pushed, the reply, the target noted (saved offline), `userlog` 2 empty, the relay line; true | R commands/suspend.rs `global_unsuspend` | SU::global::global_unsuspend | same (no `updateUserLevels`: U3; the push after the write: U8) |
| M37 | UNSUSPENDCommand.cc 108-190 | Channel: the usage below three words; 7; 100 (800 on `*`); "I don't know who %s is" (true); no level 73 (true); 146 (false); access at or above (false); a higher suspend level (false); a reason given: 2-300 bytes (192), not stored | R commands/suspend.rs `channel_unsuspend` | SU::unsuspend_refusals_in_order | same (U4b, U4i) |
| M38 | UNSUSPENDCommand.cc 191-220 | Expiry, suspender and reason cleared, the last change, committed (failure as SUSPEND's); 138; 186 and the managers unless the sender; true | R commands/suspend.rs `commit_cancellation` | SU::unsuspend_cancels, SU::a_failed_cancellation | same |

### Dispatch and docs (tasks 2-5)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| M39 | cs:181-264 (registration) | ADDUSER (8 points), REMUSER (4), MODINFO (6), SUSPEND (5), UNSUSPEND (5) and ADDCOMMENT (10) landed with their syntax and points; ADDCOMMENT's phase moved from 10 to 6, the spec bringing it here | R dispatch.rs `COMMANDS` | commands::*::tests (the usage lines); dispatch::tests::an_unknown_command_is_silent_and_costs_three (an unlanded command now UNBAN) | same |
| M40 | cs:862-880 | The return values decide the adminlog row and the command count: every true of an admin's command, the usage and the refusals that return true included, gets its row; INVITE and AUTOMODE (false) none | R dispatch.rs `on_message` | A::on_star_800_and_invis, AC::the_comment_and_the_blank, MI::totp_off, SU::global::global_unsuspend, SU::global::global_suspend | same (U4d) |

### Notes

- `dispatch.rs` was over 800 lines; its CTCP answers and its line cutting moved to `dispatch/ctcp.rs` and
  `dispatch/lines.rs` (re-exported, no change of behaviour).
- `insertRecord` (sqlLevel.cc 140-154) is not ported: nothing in this phase calls it (ADDUSER has its own INSERT,
  whose `last_updated` is `currentTime()`, not the database's `now`).
- `notices.message` is a `VARCHAR(300)`: a longer note fails to save, as GNUWorld's INSERT does; the port logs it.
- The spec's U5 assumed the output totals wait for phase 9; phase 1's flood keeps them, so the notes are counted as
  GNUWorld counts them.
- **Differential stage (task 7)**: tags the tester will need: U1 (a `%` in a name: GNUWorld's note is garbled or worse);
  U3 (a failed write, only with a database fault); U7 (a user's trim when another user has a note of the same time);
  U8 (the account set and the replies come in the same order).

Status tally (M1-M40; 40 rows): same 37 (M1-M3, M5, M6, M8, M10-M40), deviation 2 (M4, M9), fixed 1 (M7). M5, M6,
M8, M17-M21, M23, M25, M27-M30, M33, M35-M37 and M40 also name a U row in their status. Untested: none.

## Phase 7: SET (2026-12-29)

Spec: specs/2026-12-29-mod-cservice-phase-7.md. Deviations V1-V13 are in the deviations file's phase 7 section. `SET`
= SETCommand.cc. `ST` = commands::set::tests, `SU` = commands::set::user::tests, `SO` = commands::set::totp::tests,
`SA` = commands::set::admin::tests, `SM` = commands::set::manager::tests, `WR` = writes::tests, `NT` =
store::notify::tests.

### Entry, writes, ids and config (task 1)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| S1 | cs:213-216 | SET registered: 6 points, its syntax | R dispatch.rs `COMMANDS` (`async_handler!(set::set)`) | dispatch::tests::each_kept_command_costs_gnuworlds_points | same |
| S2 | SET 61-71 | Fewer than 3 words the usage, true; then `isAuthed(theClient, true)`: the notice, false | R commands/set.rs `set` | ST::usage_then_login | same |
| S3 | SET 77-80, 158, 437-439 | Word 1 without `#` (`*` too) is a user option, `option` and `value` upper; a name no user option takes is `invalid_option` (158), true | R commands/set.rs `set`, `user_route` | ST::user_options_and_the_invalid_one | same |
| S4 | SET 315-329, 349-435 | MAXLOGINS routed only with `allow_set_maxlogins`, TOTP only with `allow_irc_totp` and `enable_totp`; else `invalid_option` | R commands/set.rs `user_route` | ST::the_switches_route_maxlogins_and_totp | deviation (D14, V12; D15, V3) |
| S5 | SET 442-454 | The registered channel by word 1 (marked used), else `chan_not_reg` (7) with word 1 as typed, false | R commands/set.rs `set` | ST::an_unregistered_channel | same |
| S6 | SET 458-471 | `getEffectiveAccessLevel(…, false)`; `option` word 2 upper, `value` word 3 upper or empty, `reason` `assemble(4)` or empty | R commands/set.rs `channel_words`, `ChannelSet` | ST::the_channel_words | same |
| S7 | SET 477-520 | LOCKED before the lock check; a LOCKED channel refuses an admin below 600 (the registered name), true; 600 passes | R commands/set.rs `set`; response 1038 | ST::the_locked_channel | same (the id: V11) |
| S8 | SET 2029-2031 | Any other channel option (phase 9's, KEYWORDS, NONOTES, NOVOICE, WELCOME, anything) `mode_invalid` (117), true; on a LOCKED channel the lock refusal first | R commands/set.rs `set`, `mode_invalid` | ST::unknown_and_phase_9_options, ST::the_locked_channel | later (V2); gone for KEYWORDS (D6), NONOTES (D7), NOVOICE and WELCOME (D17) |
| S9 | cs:862-880 | The return value decides an admin's adminlog row and the count | R dispatch.rs `run_command` | ST::the_return_value_decides_the_adminlog_row | same |
| S10 | cs:866-868 | The row decided by the admin level after the command | `admin_log_anyway`: the row for the user bound before the command, whatever its level now | ST::admin_log_anyway_writes_the_row | deviation (V13g) |
| S11 | cs:866-880, 883-904 | The adminlog `args` and the command log hold the line's words | SET TOTP CONFIRM's token is `***` in both (`dispatch::redacted_args`) | dispatch::tests::the_redacted_arguments | deviation (V13e) |
| S12 | sqlUser.cc 150-175 | `sqlUser::commit`: the whole row, unchecked | R store/users.rs `update_flags`, `set_language`, `set_maxlogins`, `set_totp_key`; writes.rs: the columns alone, flags by bit operations (`F_LOGGEDIN` never), `last_updated` the database's, `last_updated_by` the sender's mask, the cache reloaded | WR::user_flags_are_bit_operations_and_cached, WR::user_columns_are_written_alone_and_cached | deviation (V1, R7) |
| S13 | sqlChannel.cc 252-292 | `sqlChannel::commit`: every column, unchecked | R store/channels.rs `update_flags`, `set_column`; writes.rs | WR::channel_writes_are_alone_and_cached | deviation (V1, T36) |
| S14 | every `commit` in SET | The in-memory change kept when the commit fails | A failed write (no row, a refused value) logged at ERROR; the cache keeps its row; the reply unchanged | WR::a_failed_write_leaves_the_cache, SM::a_failed_description_write | deviation (V1, U3) |
| S15 | cs:2652, 2678 (the poll's `doAutoTopic`) | The poll reads every channel row changed since the last one, X's own commits included, and runs `doAutoTopic` on each: an AUTOTOPIC channel's SET sets its topic again at the next poll | `Origin::Own`: `on_changes` without `web_auto_topics`; the echo changes nothing | WR::an_own_write_sets_no_web_topic, SM::autotopic_sets_the_topic | deviation (V1, T4) |
| S16 | responses.h; SET (the hard-coded texts) | The texts hard-coded in English | Responses 1030-1056 with GNUWorld's text the default; `docs/mod/cservice-responses.sql` | commands::responses::tests::the_ids_are_free_and_in_order, commands::responses::tests::the_sql_file_adds_the_english_rows, commands::responses::tests::the_set_texts_are_gnuworlds | deviation (V11, V3) |
| S17 | (none: SET TOTP commented out) | `allow_irc_totp` (no `allow_set_totp` alias), `totp_qr_url` (one `%s`, no other `%`; `""` unset), the load's WARN | R config.rs | config::tests::allow_set_totp_is_an_unknown_key, config::tests::totp_qr_url_needs_one_percent_s, config::tests::the_irc_totp_switch_warns_without_enable_totp | new (D15, V3) |

### User options, MAXLOGINS and TOTP (task 3)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| S18 | SET 82-161 | INVISIBLE, NOADDUSER, AUTOHIDE: ON/OFF the flag and 96/97, 174/175, 197/198 in the sender's language; another value the syntax line; true | R commands/set/user.rs `flag` | SU::invisible_noadduser_autohide, SU::the_replies_are_in_the_senders_language | same (the write: V1; AUTOHIDE compared live on the NEW_IRCU_FEATURES image, diff-phase-7: all same) |
| S19 | SET 163-197; cs:1702-1712 | CERTONLY: ON accepted whatever the fingerprints (`hasFP` always 1); the account flag not pushed | No fingerprint: 225, nothing written; the flags pushed by the reload | SU::certonly | fixed (V5, V6; both seen live on the NEW_IRCU_FEATURES image, diff-phase-7) |
| S20 | SET 223-265 | DISABLEAUTH: ON by an admin `F_NOADMIN`, 1030, the relay line; OFF with it set clears it, 1031, the relay line; else `invalid_option`; another value the syntax line; true | R commands/set/user.rs `disableauth` | SU::disableauth | same (V11; the adminlog row: V13g) |
| S21 | SET 267-313 | The user NOPURGE: admin level 0 `invalid_option`; self ON/OFF, or the user of word 2 (`=nick`) with word 3; unknown 73 (true); no value 1032 (false); 1033/1034 with the target's name | R commands/set/user.rs `nopurge` | SU::nopurge | same (V13a, V11) |
| S22 | SET 315-329 | MAXLOGINS: `atoi` as `unsigned int`; 0 or above 3 1035 (false); else `maxlogins` written, 1036 | R commands/set/user.rs `maxlogins` | SU::maxlogins_off, SU::maxlogins_on | deviation (V12) |
| S23 | SET 331-347 | LANG: the language by code (case-sensitive), `language_id` written, 114 in the new language with its name; none 1037 | R commands/set/user.rs `lang` | SU::lang_and_nonotes | same (V11) |
| S24 | SET 77-440 | NONOTES and any other name `invalid_option` | R commands/set/user.rs `run` | SU::lang_and_nonotes | gone (D7) |
| S25 | SET 349-435 (commented out) | SET TOTP with a switch off: `invalid_option` | R commands/set.rs `user_route` | SO::either_switch_off_is_invalid | deviation (V3) |
| S26 | SET 353-355 (commented out) | Only an admin, `F_OPER` or an IRC operator | Any logged-in user on its own account; a value other than ON and CONFIRM `invalid_option` | SO::on_writes_a_new_key, SO::either_switch_off_is_invalid | deviation (V13d) |
| S27 | SET 356-399 (commented out) | ON: enabled already 1043; the key from `rand()`; written (a failure 1044); 1045, 1046, the QR line, 1048, 1049 | 20 random bytes, base32 and hex; the QR line only with `totp_qr_url`; a failed write or random source 1044; the key never logged | SO::on_writes_a_new_key, SO::on_without_qr_enabled_and_failed | fixed (V4); the rest deviation (V3) |
| S28 | SET 400-432 (commented out) | CONFIRM: enabled 1043; 3 words 1050; no key 1051; the token at `time(NULL)`: a decode error 1052 (false), a wrong token 1053 (false); 4 words 1054; `-force` (any case) `F_TOTP_ENABLED` (1055; a failure 1044); another word 1056 | R commands/set/totp.rs `confirm`; the flags pushed by the reload | SO::confirm, SO::confirm_without_key_and_failed | deviation (V3, V13e; the push: V6) |
| S29 | SET 405-406 (commented out) | The decode error's `elog` prints the token | The ERROR names the user only; the token `***` in the logs (S11) | SO::confirm_token_is_never_logged | deviation (V3, V13e) |
| S30 | (liboath `oath_base32_encode`) | Base32 of the key | R auth/crypto.rs `base32_encode` (RFC 4648, upper case, padding only past a whole 5-byte group) | auth::crypto::tests::base32_encode_matches_rfc_4648, auth::crypto::tests::base32_round_trips | new (V4) |
| S31 | cs:1702-1712 | `hasFP` | R cache/mod.rs `fingerprint_count` over the cached fingerprints | SU::certonly | fixed (V5) |

### Admin channel flags (task 5)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| S32 | SET 477-505 | LOCKED (600): below it the usage (never the lock refusal); ON/OFF `F_LOCKED`, the status; another value the syntax line; true | R commands/set/admin.rs `locked` | SA::locked_then_the_lock | same (V13f) |
| S33 | SET 522-669, 723-780, 856-883 | CAUTION 501, NOREG 750, SPECIAL 750, NEVERREG 750, NOPURGE 501, TEMPMAN 501, VACATION 501, MIA 800: below the level the usage; ON/OFF the flag, the status; another or no value the syntax line; true | R commands/set/admin.rs `run`, `flag` | SA::each_flag_at_its_level | same (V13f; the write: V1) |
| S34 | SET 671-721 | SUSPEND (600): no reason 1039 before the value; the flag; `channellog` 19 "suspend reason: …" or 20 "unsuspend reason: …"; the relay line; on ON `deopAllOnChan`; the status; X stays | R commands/set/admin.rs `suspend` | SA::suspend_with_its_reason | same (V13b, V11) |
| S35 | SET 786-854 | NOFORCE: admin 0 the usage (true); below 1000 `insuf_access` (false); the flag, the status; on ON each forced entry below 1000 told on its sessions and removed, erasing inside the loop and dereferencing the user unchecked; no `channellog` row | User-id order; a gone user's entry dropped silently | SA::noforce_removes_the_forced | fixed (V7); the gates: same (V13f) |
| S36 | SET 1632-1659 | COMMENT (600, the usage below): `assemble(3)`; over 200 bytes 1040; written; 1041 or 1042 (a `%` sent as typed) | R commands/set/admin.rs `comment` | SA::comment | same (V11) |

### Channel manager options (task 7)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| S37 | SET 885-1630 (the level checks) | Each option's effective level (450 or 500), `insuf_access` below, true (USERFLAGS false); a forced sender's level; a suspended channel's 0 | R commands/set.rs `level_gate`; commands/set/manager.rs | SM::each_option_at_its_level, SM::a_forced_sender_and_a_suspended_channel | same |
| S38 | SET 885-910 | OPLOG (500): ON/OFF `F_OPLOG`, the status; another value the syntax line | R commands/set/manager.rs `flag` | SM::the_flags_on_and_off | same |
| S39 | SET 912-939 | NOOP (500): ON the flag and `deopAllOnChan` (every op but `+k`, only with X in and opped) | R commands/set/manager.rs `flag` | SM::noop_deops_every_op | same (the deop after the write: V1) |
| S40 | SET 970-997 | STRICTOP (500): ON the flag and `deopAllUnAuthedOnChan` | R commands/set/manager.rs `flag` | SM::strictop_deops_the_unauthenticated | same |
| S41 | SET 1304-1330 | AUTOTOPIC (450): ON the flag and `doAutoTopic` (`description ( url )`, the description alone with no url) | R commands/set/manager.rs `flag` | SM::autotopic_sets_the_topic | same (one topic: V1) |
| S42 | SET 1332-1371 | AUTOJOIN (500): ON the burst join with `+R` and the TS (none sent when X is a member already: `JoinChannel`, src/server.cc 1474-1479), counted always; OFF the status, then counted down and parted always | The count only when X was out; the join skipped as GNUWorld's when X is a member (JOIN alike); OFF parts and counts down only with X in | SM::autojoin_joins_and_parts, channel::tests::join_and_part_helpers, commands::joinpart::tests::join_with_x_already_a_member | fixed (V8); a suspended channel joined: same (V13h) |
| S43 | SET 1373-1429 | USERFLAGS (450, false below): no value the current setting; `NONE`/`OP`/`VOICE` or a number (`IsNumeric`, `atoi` as `int`), another word 3; outside 0-2 100 (false); written; 101 | R commands/set/manager.rs `userflags` | SM::userflags_by_name_or_number | same |
| S44 | SET 1459-1496 | DESCRIPTION/DESC (450): over 380 bytes 106 with 380; written (unchecked, `VARCHAR(300)`); 107 or 108; with AUTOTOPIC `doAutoTopic` | Then over 300 characters 106 with 300 | SM::description_and_its_lengths, SM::a_failed_description_write | fixed (V9) |
| S45 | SET 1498-1535 | URL (450): over 128 bytes 109 with 128; written; 110 or 111; with AUTOTOPIC `doAutoTopic` | R commands/set/manager.rs `url` | SM::url_and_its_length | same |
| S46 | SET 1602-1630 | MODE (450): not on the network 116 with word 1 (false); `getModeString`, FLOATLIM's `l` stripped; written into `VARCHAR(26)` unchecked; the status with the modes | `text::mode_string`, `channel::strip_modes`; the column widened (S48) | SM::mode_stores_the_channels_modes | deviation (V10); the rest same (V13c) |
| S47 | SET 998-1303, 1431-1457, 1661-2027 | Phase 9's options; KEYWORDS, NOVOICE, WELCOME | `mode_invalid`, for a manager too | SM::phase_9_options_are_unknown | later (V2); gone (D6, D17) |
| S48 | doc/cservice.sql 159 | `channel_mode VARCHAR(26)` | Widened to `VARCHAR(52)` at load after the trigger install, in its own transaction (INFO; WARN on a refusal or a lock timeout, the triggers kept); never narrowed; the install script's `DO`-block guard; the uninstall leaves it wide | NT::the_widening_widens_channel_mode, NT::without_ownership_the_triggers_install_and_the_widening_is_refused, NT::a_competing_lock_makes_the_widening_give_up, NT::the_scripts_agree_with_the_install | deviation (V10) |
| S49 | (none) | The load's schema check | `channel_mode` of any width passes | store::tests::the_schema_check_passes_on_gnuworlds_schema_and_names_what_is_missing (at 26), SM::mode_stores_the_channels_modes (at 52) | new (V10) |

### Notes

- The spec's test "a 2-byte UTF-8 text of 200 characters accepted" (task 7) could not pass: 200 two-byte characters
  are 400 bytes, over the 380-byte check. It was tested at 190 characters (380 bytes, accepted) and 191 (382 bytes,
  refused with 380): SM::description_and_its_lengths.
- The spec's note that an admin's `SET TOTP CONFIRM <token> -force` gets an adminlog row holding the token is
  superseded: the token is `***` there and in the command log (S11, V13e).
- GNUWorld's `level::set::lang` (500), `alwaysop`, `oponly`, `novoice`, `keywords` and `welcome` are read by no ported
  branch (LANG has no level).
- **Differential stage (task 11)**: run 2026-12-29/30 (specs/cservice-diff-phase-7.md): stage 7 0 unexpected. Compared live and expected: V2 (phase 9's
  options), D6 (KEYWORDS), V9 (a 301-380 character description), V10 (a mode string over 26 characters), V13g (an admin's DISABLEAUTH ON
  adminlog row, X2's copy only), V13e (the word in X's adminlog row, `***` in X2's), V14 (a member that was in the channel before X's JOIN:
  X2 deops it, X does not; CS-75), J10, B2, R7. Not comparable live: V3 and V12 (the switches are off in both builds), V8 (the join count is in
  memory; the network sees no second JOIN), V5 and V6 (the image's X has no SET CERTONLY and no SET AUTOHIDE: master's `#ifdef NEW_IRCU_FEATURES`
  at SET 136, undefined in the image; X2's replies are checked against the source's texts, the flag write and its push are covered by the unit
  tests only; H1 in the report).

Status tally (S1-S49; 49 rows): same 22 (S1-S3, S5-S7, S9, S18, S20, S21, S23, S32-S34, S36-S41, S43, S45), deviation
15 (S4, S10-S16, S22, S25, S26, S28, S29, S46, S48), fixed 6 (S19, S27, S31, S35, S42, S44; S27 counted by its key,
its texts a deviation), new 3 (S17, S30, S49), later 2 (S8, S47; both also gone for the options not ported), gone 1
(S24). S7, S18, S20, S21, S23, S32-S34, S36, S39, S41 and S42 also name a V row in their status. Untested: none.
