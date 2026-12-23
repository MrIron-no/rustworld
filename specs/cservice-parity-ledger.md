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
| F18 | cs:618, 647, 742 (`Silence`), 2242 (`UnSilence`) | The mask silenced on the network; ircu matches an IPv6 /64 mask as a block | R flood.rs `is_ignored`, `mask_matches` (X drops a matching client's messages) | flood::tests::a_client_over_input_flood_is_ignored_with_gnuworlds_notice, flood::tests::ignore_masks_match_ipv6_blocks | deviation (P3) |
| F19 | cs:2236-2263, 2944-2953 | `expireSilence` on the expiry timer, every `expire_interval`, lifting ignores that ended | R flood.rs `expire`, lib.rs `on_expire` | flood::tests::the_ignore_is_lifted_by_the_expiry_after_an_hour, dispatch::tests::a_flooding_client_is_ignored_then_let_through | same |
| F20 | cs:634-638, 666-670, 751-753, 3164-3184 | `logAdminMessage` of the flood to `relay_channel` when FLOOD_MESSAGES is 1, with the first two words of the line | R dispatch.rs `tripped`, `log_admin_message`; flood.rs `comment` | dispatch::tests::a_flood_is_relayed_when_flood_messages_is_one, dispatch::tests::an_unlanded_commands_relay_comment_is_its_first_two_words | same |
| F21 | cs:883-904 | The command log record when `log_commands` | R dispatch.rs `on_message` (`COMMAND_TARGET`) | dispatch::tests::log_commands_records_each_command_run | deviation (P7) |
| F22 | cs:846-861 (IPR), 866-880 (adminlog) | IP restriction of admins; the admin log row | R dispatch.rs `passes_ipr` (phase 3, L19), `admin_log` (phase 4, V17) | auth::ipr::tests::commands_are_checked_until_the_client_passes, commands::force::tests::adminlog_rows | same (closed in phase 4; the 255-byte cut: fixed, S6) |
| F23 | cs:1248-1302, src/client.cc 268-286, libircu/msg_P.cc 229-292 | CTCP: ignored clients nothing; flood check; 5 points; GNUWorld's answers, not counted as output | R dispatch.rs `on_ctcp`, `ctcp_reply` | dispatch::tests::ctcps_get_gnuworlds_answers, dispatch::tests::ctcp_replies | same (VERSION: P4) |
| F24 | src/server.cc 2280-2318 | A text sent a line at a time, a long line broken at a space | R dispatch.rs `notice_lines` | dispatch::tests::texts_are_cut_as_send_text | same |
| F25 | src/client.cc 484, libircu/msg_P.cc 295-317 | Only private messages to X are commands | R dispatch.rs `on_message` | dispatch::tests::only_privmsgs_to_x_are_read | same |
| F26 | networkData (cs:1420) | A client's flood data freed when it leaves | R lib.rs (UserQuit, UserKilled), flood.rs `forget` | tests::a_client_that_quits_is_forgotten | same |
| F27 | cs:595-650, 744 (`getNickUserHost()`); iClient.h 186-188, 221 | A client named by the host ircu shows (hidden for `+x` with an account) in its ban mask, the ignore matching, SHOWIGNORE, the relay lines and the command log | R dispatch.rs `sender_of`; crates/core/src/query.rs `displayed_host` | dispatch::tests::a_hidden_client_is_known_by_its_hidden_host, dispatch::tests::log_commands_records_each_command_run; core query::tests::the_displayed_host_is_the_hidden_one_with_x_and_an_account | same |
| F28 | cs:591 (`ipFloodMap` never shrinks) | IP points of an address not charged in `flood_duration` dropped on the expiry timer (any client of it would reset them first) | R flood.rs `prune_ip_points`, lib.rs `on_expire` | flood::tests::stale_ip_points_are_pruned | deviation P15 |
| F29 | cs:591, 642, 826 (`theClient->getIP()`) | A sender the state lacks has no IP bucket: the IP rule skipped for it | R flood.rs (`Sender::ip` `None`), dispatch.rs `sender_of` | dispatch::tests::a_sender_missing_from_the_state_has_no_ip_points | new (GNUWorld always has the client) |
| F30 | cs:2251-2254 | The expiry clears the flag of the ignore's own client only; a second client on the mask stays ignored | R flood.rs `expire` | flood::tests::a_second_client_on_the_same_mask_stays_ignored | same (P13, to ask) |
| F31 | - | An expiry timer the host refuses fails the load | R lib.rs `arm_expire` | tests::a_refused_expiry_timer_is_an_error | new |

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
| G1 | cs:100-160 (`OnAttach`), example.conf 23-28 | The pseudo-user X, in no channel yet | R config.rs `presence`, lib.rs `manifest` | tests::the_manifest_declares_the_pseudo_user, config::tests::the_presence_is_the_pseudo_user_in_no_channel | same (channels: phase 5) |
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

Status tally (C1-C11, T1-T14, F1-F31, H1-H9, G1-G3; 68 rows): same 41 (C2, C3, C8, T2-T7, T9, T10, T13, F1, F4-F9,
F11-F15, F17, F19, F20, F23-F27, F30, H1-H3, H5, H7, H8, G1, G3), new 6 (C9, T1, T12, F29, F31, G2), deviation 13 (C1,
C4-C7, C10, C11, T14, F3, F18, F21, F28, H9; C10 and C11 complete in later phases), fixed 1 (T8), gone 3 (T11, F2, H4),
later 4 (F10, F16, F22, H6; T10 became same in phase 2; F16, F22 and H6 became same in phase 4). Untested: none.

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
| R13 | CHANINFOCommand.cc:196; cservice-api db/queries/channel.sql 67-70 | `deleted` not read: a soft-deleted level stays live | R cache/records.rs (no `deleted` column) | cache::tests::records::a_soft_deleted_level_stays_loaded | deviation (Q2, as GNUWorld, to ask) |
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
| Y3 | cs:2678 | `doAutoTopic` on a channel update | `ChannelChanged` reported | cache::tests::each_change_is_reported | later (phase 5) |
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
| A1 | cs:4446-4466 | A client connecting with an account (`OnNick`, `+r`) bound to the user of that name, its flags sent | R accounts.rs `on_user_connected`, `bind_session` | accounts::tests::connect_and_account_change_bind | same |
| A2 | cs:4467-4471 | A live `+r` connect runs `doCommonAuth` (the login side) | Binding only | - | later (phase 3) |
| A3 | cs:4390-4392, 4446-4470 | GNUWorld binds the clients of a net burst (`OnNick`), never those present when it attached; RustWorld binds every client with an account at load and after a `Resync`, their flags checked | R accounts.rs `bind_all` | accounts::tests::sessions_are_bound_at_load_and_flags_sent_only_when_different, accounts::tests::a_resync_moves_a_binding | deviation (Q21) |
| A4 | cs:4393-4408 | An account set later (`OnAccount`): bound; to a name without a user, GNUWorld keeps the old binding, RustWorld unbinds | R accounts.rs `on_account_change` | accounts::tests::connect_and_account_change_bind, accounts::tests::sessions_follow_their_users_rows | same; its flags sent: deviation (Q9); the unbinding: deviation (Q20) |
| A5 | cs:4419-4439 | Unbound on quit and kill (`F_LOGGEDIN`, deprecated, not kept) | R accounts.rs `on_session_gone` | accounts::tests::sessions_are_unbound_on_quit_kill_and_removal | same |
| A6 | - | Unbound when the user row is removed | R cache/mod.rs `remove_user` | accounts::tests::sessions_are_unbound_on_quit_kill_and_removal | deviation (Q4) |
| A7 | cs:9082-9125; cservice.h 391-398; iClient.h 104-110; src/server.cc 3073-3081 | `flagMap`; sent only when the client's flags differ, with the client's own account id | R accounts.rs `account_flags`, `send_account_flags` | accounts::tests::account_flags_map_as_gnuworld, accounts::tests::sessions_are_bound_at_load_and_flags_sent_only_when_different, accounts::tests::a_web_flag_change_reaches_every_bound_session | same |
| A8 | cs:2884-2887 | A changed user's flags sent to every client bound to it | R accounts.rs `account_changes` | accounts::tests::a_web_flag_change_reaches_every_bound_session | same |
| A9 | cs:2387-2422; sqlUser.cc 200-218 | Users bound for over a day: `users_lastseen` made if missing, `last_seen` set to now (one INSERT and one UPDATE for all of them; a user deleted meanwhile left out, so it cannot fail the batch) | R accounts.rs `refresh_lastseen`, lib.rs `on_cache_timer` | accounts::tests::the_lastseen_refresh_makes_and_updates_rows, accounts::tests::the_lastseen_refresh_skips_a_deleted_user | same; the day's start: deviation (Q10) |
| A10 | cs:2428-2436 | Idle users evicted from the cache | - | - | gone (D1) |
| A11 | cs:2440-2480 | `cacheExpireLevels`: FORCE cleared, idle channels parted | R commands/force.rs `clear_forces` (phase 4, V16); the parting later | commands::force::tests::the_cache_timer_clears_every_force | FORCE: same (closed in phase 4); idle parting: later (phase 5; Q8) |
| A12 | example.conf 129; cs:2955-2960 | `cache_interval` kept (3600): the refresh's timer | R config.rs | config::tests::defaults_are_gnuworlds_example, config::tests::the_example_file_is_the_defaults | deviation (Q8) |
| A13 | - | Scope `account.set` with its note; the grant block | R lib.rs `SCOPE_NOTES` | tests::the_manifest_declares_the_pseudo_user; rustworld grant.rs the_docs_quote_the_commands_output | new |
| A14 | util irc.rs 47-53 | A name the mesh does not allow as an account is never a session's account, so never bound | (nothing needed) | - | same (nothing to test) |
| A15 | cs:2879-2882, 4393-4473 | A user that appears, is renamed or goes: the sessions of its names bound again (GNUWorld: bound only at `OnNick`/`OnAccount`; a renamed user never found by `updateUsers`) | R accounts.rs `account_changes`, `rebind_names` | accounts::tests::sessions_follow_their_users_rows | deviation (Q19, Q20) |

### Notes

- The cache's changes that act on the network (`ChannelRegistered`, `ChannelChanged`, `ChannelPurged`,
  `UserRemoved`) are produced and tested here; their effects land in phases 3 and 5.
- GNUWorld's `bans.id` and `ip_restrict.id` have no unique constraint; the reload by key takes the first row by mask
  (bans) or by id (IP restrictions).
- In GNUWorld's schema a user cannot be deleted while it has levels (`levels_users_id_ref`); its fingerprints go by
  `ON DELETE CASCADE`, and the cascade fires the fingerprints' trigger.

Status tally (R1-R15, K1-K17, N1-N9, Y1-Y15, A1-A15; 71 rows): same 27 (R1, R3, R4, R6, R7, R8, R10, R12, R15, K1, K2, K4, K5, K6, K7, K10, N1, Y8, Y9, Y10, A1, A4, A5, A7, A8, A9, A14), new 15 (R14, K8, K11, K15, K17, N2, N3, N4, N6, N8, N9, Y6, Y7, Y15, A13), deviation 17 (R9, R11, R13, K3, K9, K12, K13, N5, N7, Y1, Y2, Y4, Y13, A3, A6, A12, A15), fixed 5 (R2, R5, K14, Y5, Y14), later 6 (K16, Y3, Y11, Y12, A2, A11; A11's FORCE part became same in phase 4), gone 1 (A10). Untested: K16, Y11, A2, A10, A11, A14 (nothing ported, or nothing to test; A11's FORCE part is tested from phase 4).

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
| L11 | cs:7281-7299 | The alert's check digit | R auth/crypto.rs `failed_login_checksum` | auth::crypto::tests::the_failed_login_checksum | same |

### Admin level and IP restriction (task 3)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| L12 | cs:1868-1902 | `getAdminAccessLevel` with `verify` | R access.rs `admin_access_level`, `admin_level` | access::tests::the_admin_level_is_the_access_on_star | same |
| L13 | cs:1838-1842, 1886-1890 | No `*`: GNUWorld exits | One ERROR, everyone level 0 | access::tests::a_missing_star_is_logged_once | deviation (R10) |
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
| L22 | cs:7045-7057 | The user (`=nick` too); global suspension before the password | R auth/mod.rs `authenticate` | auth::tests::each_result_has_gnuworlds_text | same; a wrong password gets INVALID_PASS first: fixed (R37, user decision 2026-12-24, auth::tests::a_wrong_password_reveals_no_account_state) |
| L23 | cs:7059-7082 | The fingerprint, EXTERNAL, CERTONLY | R auth/mod.rs `authenticate` (LOGIN: no fingerprint) | auth::tests::each_result_has_gnuworlds_text | deviation (R4); a wrong password gets INVALID_PASS first: fixed (R37, user decision 2026-12-24, auth::tests::a_wrong_password_reveals_no_account_state) |
| L24 | cs:7084-7115 | The token's place; `enable_totp` off ignores it | R auth/mod.rs `authenticate` | auth::tests::totp_tokens, auth::tests::enable_totp_off_ignores_the_token | same (R11); a wrong password gets INVALID_PASS first: fixed (R37, user decision 2026-12-24, auth::tests::a_wrong_password_reveals_no_account_state) |
| L25 | cs:7117-7125 | IPR at login | R auth/mod.rs `authenticate` | auth::tests::a_failed_ipr_check_is_relayed | same; a wrong password gets INVALID_PASS first: fixed (R37, user decision 2026-12-24, auth::tests::a_wrong_password_reveals_no_account_state) |
| L26 | cs:7127-7137 | The password: the words before the token, joined by one space | R auth/mod.rs `authenticate` | auth::tests::each_result_has_gnuworlds_text, auth::tests::totp_tokens | same |
| L27 | cs:7138-7158 | The SCRAM record written when empty, before the token check, `last_updated_by` the client's mask | R auth/mod.rs `write_scram_record`; store/users.rs `set_scram_record` | auth::tests::totp_tokens | same; the write column by column: fixed (R7) |
| L28 | cs:7177-7213 | MAXLOGINS (unsigned: 0 refuses all) and the same-IP (and ident) exception | R auth/mod.rs `maxlogins_allow` | auth::tests::maxlogins_lists_the_sessions_first, auth::tests::the_same_ip_exception (also the `LOGINS_FROM_SAME_IP` cap) | same |
| L29 | cs:7026, 7215-7217 | `ipr_ts` stored on success | R auth/mod.rs `authenticate` | auth::ipr::tests::commands_are_checked_until_the_client_passes | fixed (R8) |
| L30 | cs:7239-7385 | Each result's text, English | R auth/process.rs `failure_text` | auth::tests::each_result_has_gnuworlds_text, auth::tests::failure_texts_are_english, auth::tests::too_early_counts_nothing_and_shows_the_seconds_left, auth::tests::totp_tokens, auth::tests::the_client_limit_stops_after_twenty_failures, auth::tests::maxlogins_lists_the_sessions_first | same |
| L31 | cs:7266-7307 | The failed-login alert to `priv_relay_channel`, with the check digit, once per `FAILED_LOGINS_RATE` (900 when 0) | R auth/process.rs `process_authentication`, `alert_due` | auth::tests::the_alert_fires_on_the_fifty_second_failure | same (R26) |
| L32 | cs:7313-7333 | `(IPR)`, the relay line, the alert without the check digit or the 900 default | R auth/process.rs `process_authentication` | auth::tests::a_failed_ipr_check_is_relayed | same (R30); a wrong password gets INVALID_PASS first: fixed (R37, user decision 2026-12-24, auth::tests::a_wrong_password_reveals_no_account_state) |
| L33 | cs:7340-7360 | "Current Sessions: …" before the MAXLOGINS failure, the user's own name | R auth/process.rs `process_authentication` | auth::tests::maxlogins_lists_the_sessions_first | same |
| L34 | cs:7391-7402 | The client's and user's counters, not for TOO_EARLY, AUTH_ERROR or the default | R auth/process.rs `process_authentication` | auth::tests::too_early_counts_nothing_and_shows_the_seconds_left, auth::tests::the_client_limit_stops_after_twenty_failures, auth::tests::totp_tokens | same (R27) |
| L35 | cs:7405-7428 | A client logging in by command gets the notice; SASL gets the text back | R auth/process.rs `Processed` | auth::tests::each_result_has_gnuworlds_text | same |
| L36 | cs:3189-3208 | `logPrivAdminMessage` | R dispatch.rs `log_priv_admin_message` | auth::tests::the_alert_fires_on_the_fifty_second_failure, commands::login::tests::admins_are_relayed_by_level | same (R28) |
| L37 | - | One warning at load when TOTP users exist with `enable_totp` off | R auth/mod.rs `warn_totp_switch` | auth::tests::enable_totp_off_ignores_the_token | new (R11) |
| L38 | doc/cservice.sql | The schema check covers `user_sec_history`, `userlog`, `notices` and `users.post_forms` | R store/schema.rs `NEEDED` | store::tests::first_missing_goes_in_order, store::tests::the_schema_check_passes_on_gnuworlds_schema_and_names_what_is_missing | same |

### doCommonAuth and LOGIN (task 5)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| L39 | cs:8380-8391 | The user of the client's own account first (LoC) | R auth/common.rs `do_common_auth` | commands::login::tests::a_live_connect_is_logged_in_and_a_burst_bound | same |
| L40 | cs:8396-8409, 6555-6580 | The multi-login warning to the other sessions, cut at 511 bytes, counted | R auth/common.rs `notice_all_authed`, `cut` | commands::login::tests::a_second_session_warns_the_first | same (R20) |
| L41 | cs:8411-8433 | `users_lastseen` made and set with the real mask and IP | R store/users.rs `login_lastseen` | commands::login::tests::a_login_as_gnuworld | same |
| L42 | cs:8452, 9053-9075 | `user_sec_history` `LOGIN` | R store/users.rs `insert_sec_history` | commands::login::tests::a_login_as_gnuworld | same |
| L43 | cs:8454-8470 | The success notice (2), the failed attempts (176), the user's count reset | R auth/common.rs `do_common_auth` | commands::login::tests::a_login_as_gnuworld, commands::login::tests::the_failed_attempts_are_told_and_reset | same |
| L44 | cs:8472-8499 | The other sessions (180-182) | R auth/common.rs `list_other_sessions` | commands::login::tests::a_second_session_warns_the_first | same |
| L45 | cs:8501-8523 | The admin relay line by level, or the greeting (9998) | R auth/common.rs `do_common_auth` | commands::login::tests::admins_are_relayed_by_level, commands::login::tests::a_login_as_gnuworld | same (R28) |
| L46 | cs:8532-8534; src/server.cc 2583-2604 | The account: name, `users.id`, `makeAccountFlags`; not for LoC | R auth/common.rs `set_account` (awaited 2 s) | commands::login::tests::a_login_as_gnuworld, commands::login::tests::a_live_connect_is_logged_in_and_a_burst_bound, commands::login::tests::the_account_set_timed_out_or_refused | same (R6); a refusal unbinds and tells the client, a time-out keeps the binding: deviation (R5) |
| L47 | cs:8537-8539 | AUTOHIDE's `+x` | - | - | later (R21) |
| L48 | cs:8545-8549 | The global suspension notice (reachable by a live connect only), then nothing more | R auth/common.rs `SUSPENDED_NOTICE` | commands::login::tests::a_suspended_user_is_told_and_nothing_more | same |
| L49 | cs:8554-8561 | Bans on the client's channels | hook | - | later (phase 8) |
| L50 | cs:8563-8685 | Auto-op, auto-voice, auto-invite | hook | - | later (phase 5) |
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
| L59 | SUSPENDMECommand.cc 36-64 | Usage, not logged in, and one text for every refusal | R commands/account.rs `suspendme` | commands::account::tests::suspendme_refusals | same (R23); a wrong password counted, with the alert: fixed (R36, user decision 2026-12-24, commands::account::tests::suspendme_counts_wrong_passwords) |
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

Status tally (L1-L67; 67 rows): new 4 (L1, L37, L66, L67), same 46 (L2, L3, L4, L6, L8, L9, L10, L11, L12, L14, L15, L16, L17, L18, L19, L21, L22, L24, L25, L26, L27, L28, L30, L31, L32, L33, L34, L35, L36, L38, L39, L40, L41, L42, L43, L44, L45, L46, L48, L53, L55, L57, L58, L59, L60, L61), fixed 7 (L5, L7, L29, L52, L56, L62, L63), deviation 6 (L13, L20, L23, L54, L64, L65), later 4 (L47, L49, L50, L51). Untested: L47, L49, L50, L51 (nothing ported).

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
| V14 | FORCECommand.cc 88-106 | The entry (`map::insert`), the relay line, 63 with the current level, the `EV_FORCE` channellog row | R commands/force.rs `force` | commands::force::tests::force_gives_the_admin_level, commands::force::tests::force_refusals | same (a second FORCE keeps the first: S12) |
| V15 | UNFORCECommand.cc 32-96 | UNFORCE: no `#` check, the entry removed (144 with the current admin level) or 145; succeeds | R commands/force.rs `unforce` | commands::force::tests::unforce_removes_the_entry | same (S12) |
| V16 | cs:2440-2457, 2955-2960 | The cache timer clears every channel's forced levels, with GNUWorld's DEBUG lines; the levels kept across row reloads | R commands/force.rs `clear_forces`; lib.rs `on_cache_timer` | commands::force::tests::the_cache_timer_clears_every_force | same (S3) |
| V17 | cs:845, 862-880 | The `adminlog` row: a client bound before the command, its user's admin level after it, not LOGIN, NEWPASS or SUSPENDME; the command, `st.assemble(1)`, `currentTime()`, the real mask | R dispatch.rs `admin_log`; store/logs.rs `insert_adminlog` | commands::force::tests::adminlog_rows | same; the 255-byte cut: fixed (S6) |
| V18 | cs:863 | `totalCommands` counts the commands that succeed | R dispatch.rs `on_message`; lib.rs `total_commands` | commands::status::tests::status_star | same |

### ACCESS, ISREG, VERIFY, SHOWCOMMANDS (task 3)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| V19 | ACCESSCommand.cc 68-107 | ACCESS: three words (`ACCESS #chan` alone the usage), a login, the channel (an admin's history search of an unregistered one), `*` for admins | R commands/access.rs `access` | commands::access::tests::access_lists_and_patterns, commands::access::tests::access_history_search_and_star | same (S12) |
| V20 | ACCESSCommand.cc 116-227 | The option scan over every word; `-min`/`-max` unsigned against 1000 (24, 25); options 3-6 never reset the scan; `-all` for admins; the query's conditions | R commands/access.rs `options`; store/reads.rs `access_rows` | commands::access::tests::access_options, commands::access::tests::the_option_scan | same |
| V21 | ACCESSCommand.cc 250-357 | The pattern (the third word, `-` is `*`, `=nick`), the automode filters, each user's lines (26, 27, 29 and 193 or 194, 30, 28 with `-modif`), the cut at 15 and the end lines (31-34) | R commands/access.rs `access`, `access_entry`, `automode_shown`, `user_status_flags` | commands::access::tests::access_lists_and_patterns, commands::access::tests::access_options, commands::access::tests::access_suspensions_and_missing_lastseen, commands::access::tests::access_stops_at_fifteen | same; `L`: deviation (S2); the time left: fixed (S10(a)); no `users_lastseen` row: as GNUWorld (S10(c)); equal levels by name (S11); the cut at 15 (S12) |
| V22 | SHOWCOMMANDSCommand.cc 58-143 | The per-channel view: 7 for an unregistered channel (fails); the lines by effective level (with notices) and admin level, the `+`s, PANIC at 42, then the level-0 and operators' lines | R commands/info.rs `showcommands`, `level_lines` | commands::tests::showcommands_per_level, commands::tests::showcommands_level_zero_view | same (S12; without `motd*`, D19) |
| V23 | ISREGCommand.cc 32-55 | ISREG: the registered name (64) or the name given (65); no login | R commands/verify.rs `isreg` | commands::verify::tests::isreg_answers | same |
| V24 | VERIFYCommand.cc 31-81 | VERIFY: not found (5), `+k` (159), not logged in (147 for an operator, else 148), the displayed mask, ` and an IRC operator` (164); no login | R commands/verify.rs `verify` | commands::verify::tests::verify_before_the_levels | same |
| V25 | VERIFYCommand.cc 83-155 | The admin level with `verify`; no admin and no coder level (149, fails); alumni (183); 1-500 (150), 501-949 (151), 950-1000 (152) | R commands/verify.rs `verify` | commands::verify::tests::verify_bands | same |
| V26 | VERIFYCommand.cc 87-102, 157-200 (commented out; `cLevel = 0` at 102) | The coder answers on the effective level on `coder_channel`, without notices: 1-199 (160), 200-399 (161), 400-498 (162), 499 and above (163) | R commands/verify.rs `coder_band`, `verify` | commands::verify::tests::verify_bands, commands::verify::tests::the_coder_bands | deviation (D16, S4) |

### CHANINFO, INFO and STATUS (task 4)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| V27 | CHANINFOCommand.cc 66-99 | One handler: usage, a login, `#` anywhere is a channel; an unknown user (73) succeeds | R commands/chaninfo.rs `chaninfo` | commands::chaninfo::tests::info_as_self | same |
| V28 | CHANINFOCommand.cc 102-210 | INFO's flags: who sees which, TOTP and its disabled methods, LANG, AUTOHIDE, MAXLOGINS, INVITE (`deleted = 0`, S1), NONE | R commands/chaninfo.rs `info_flags` | commands::chaninfo::tests::info_as_self, commands::chaninfo::tests::info_by_an_admin_below_800 | same; an unknown language: fixed (S13) |
| V29 | CHANINFOCommand.cc 212-243 | An invisible user to others: one line, the flags, the owned channels to an operator; fails | R commands/chaninfo.rs `user_info` | commands::chaninfo::tests::info_as_others_and_invisible | same |
| V30 | CHANINFOCommand.cc 245-291 | `Information about`, users 1 and 42, the sessions (staff's hidden hosts below 800), OFFLINE, the flags, LAST SEEN | R commands/chaninfo.rs `user_info` | commands::chaninfo::tests::info_as_self, commands::chaninfo::tests::info_as_others_and_invisible, commands::chaninfo::tests::info_by_an_admin_below_800, commands::chaninfo::tests::info_by_an_admin_at_800 | same (`LAST SEEN: Never ago.`: S12) |
| V31 | CHANINFOCommand.cc 293-373 | For admins: the last 3 comments, fraud, the suspension or unsuspension with the `[Web]: ` rewrite below 800, the e-mail | R commands/chaninfo.rs `user_info`, `web_reason` | commands::chaninfo::tests::info_by_an_admin_below_800, commands::chaninfo::tests::info_by_an_admin_at_800, commands::chaninfo::tests::web_reasons_and_linked_lines | same; no userlog row: fixed (S10(d)) |
| V32 | CHANINFOCommand.cc 374-459 | The last mask (Not Available for staff below 800), the last IP for admins, the channels, the owned channels to an operator, the suspected usernames from 800 (skipped when the function fails) | R commands/chaninfo.rs `user_info`, `linked_lines` | commands::chaninfo::tests::info_as_self, commands::chaninfo::tests::info_by_an_admin_below_800, commands::chaninfo::tests::info_by_an_admin_at_800 | same |
| V33 | CHANINFOCommand.cc 466-654 | An unregistered channel's application view | - | - | later (S8, phase 12) |
| V34 | CHANINFOCommand.cc 655-674 | An unregistered channel: 7, and the last purge for admins | R commands/chaninfo.rs `channel_info` | commands::chaninfo::tests::chaninfo_of_an_unregistered_channel | same; sent as written (S9) |
| V35 | CHANINFOCommand.cc 677-775 | The owners, SPECIAL stops non-admins, the description, the suspension (event 19: word 2, words 5 on), comment, keywords, URL, welcome, TEMP | R commands/chaninfo.rs `channel_info`; store/reads.rs `owners` | commands::chaninfo::tests::chaninfo_of_registered_channels | same; the welcome line: fixed (S9) |
| V36 | STATUSCommand.cc 40-96 | STATUS' refusals: usage, a login, `*` for admins and coders, not registered, level 1 or an admin level or an operator | R commands/status.rs `status` | commands::status::tests::status_refusals | same |
| V37 | STATUSCommand.cc 98-266 | Members and ops, the modes from 200, in the channel, MassDeopPro, the flags in order and by viewer, FLOODPRO, FLOATLIM, JOINLIM, the active join mode, USERFLAGS | R commands/status.rs `status`, `status_flags`, `floodpro_line` | commands::status::tests::status_lines_by_viewer, commands::status::tests::floodpro_variants | same (NOVOICE and the open NOTAKE: S12; USERFLAGS as written: S9) |
| V38 | STATUSCommand.cc 267-359 | The `Auth:` list from the database's levels, nicks shown when in the channel or to an admin, sent before 400 bytes; the forced levels to admins | R commands/status.rs `status`; store/reads.rs `levels_by_access` | commands::status::tests::status_lines_by_viewer, commands::status::tests::the_auth_list_is_flushed_at_400 | same; equal levels by name (S11) |
| V39 | cs:6712-6893 | `STATUS *`: the counts, the network totals, the commands, the uptime, the variables | R commands/status.rs `coder_stats`; store/reads.rs `coder_counts` | commands::status::tests::status_star | deviation (S7) |

### Notes

- GNUWorld code not ported because nothing uses it: the commented-out file `adminLog` (cs:792-805, D17); STATUS'
  commented-out `DB TS` line (STATUSCommand.cc 362-368); CHANINFO's commented-out `Real Name` line and supporters
  check (in the application view, phase 12); `getAccessLevel` (cs:2015-2022), which no phase 4 command calls. The
  `incStat("COMMANDS." + Command)` counters (cs:864) are STATS' (phase 10).
- ACCESS, CHANINFO's owners and STATUS' `Auth:` list read the database, as GNUWorld does (they need
  `users_lastseen`, or GNUWorld's order); `outputChannelAccesses` reads the cache (the same rows).
- VERIFY with no coder channel answers as GNUWorld (level 0, nothing logged); `STATUS *` logs it (S5).
- The flood points of the phase's commands are phase 1's (F-rows): ACCESS 5, CHANINFO and INFO 3, ISREG 4, VERIFY 3,
  STATUS 4, FORCE and UNFORCE 8.

Status tally (V1-V39; 39 rows): same 35 (V1-V11, V13-V25, V27-V32, V34-V38), new 1 (V12), deviation 2 (V26, V39),
later 1 (V33). V4, V6, V7, V10, V17, V21, V28, V31, V34 and V35 also carry a deviation or a fix in their status.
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
