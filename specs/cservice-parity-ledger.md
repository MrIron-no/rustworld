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
| F16 | cs:602-606, 726-730 | Admins exempt | R flood.rs (`admin_level`), dispatch.rs `admin_level` (0 until phase 4) | flood::tests::an_admin_is_exempt | later (phase 4 levels) |
| F17 | cs:614-624, 645-656, 740-749; libgnuworld/misc.cc 451-469 | The ignore: `createBanMask` of the client, an hour of database time, an existing mask kept | R flood.rs `ignore`, `ban_mask` | flood::tests::ban_masks_are_create_ban_mask, flood::tests::an_existing_ignore_keeps_its_end | same |
| F18 | cs:618, 647, 742 (`Silence`), 2242 (`UnSilence`) | The mask silenced on the network; ircu matches an IPv6 /64 mask as a block | R flood.rs `is_ignored`, `mask_matches` (X drops a matching client's messages) | flood::tests::a_client_over_input_flood_is_ignored_with_gnuworlds_notice, flood::tests::ignore_masks_match_ipv6_blocks | deviation (P3) |
| F19 | cs:2236-2263, 2944-2953 | `expireSilence` on the expiry timer, every `expire_interval`, lifting ignores that ended | R flood.rs `expire`, lib.rs `on_expire` | flood::tests::the_ignore_is_lifted_by_the_expiry_after_an_hour, dispatch::tests::a_flooding_client_is_ignored_then_let_through | same |
| F20 | cs:634-638, 666-670, 751-753, 3164-3184 | `logAdminMessage` of the flood to `relay_channel` when FLOOD_MESSAGES is 1, with the first two words of the line | R dispatch.rs `tripped`, `log_admin_message`; flood.rs `comment` | dispatch::tests::a_flood_is_relayed_when_flood_messages_is_one, dispatch::tests::an_unlanded_commands_relay_comment_is_its_first_two_words | same |
| F21 | cs:883-904 | The command log record when `log_commands` | R dispatch.rs `on_message` (`COMMAND_TARGET`) | dispatch::tests::log_commands_records_each_command_run | deviation (P7) |
| F22 | cs:846-861 (IPR), 866-880 (adminlog) | IP restriction of admins; the admin log row | - | - | later (phases 3, 4) |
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
| H6 | SHOWCOMMANDSCommand.cc 84-143 | The per-channel view by access level | - | - | later (phase 4) |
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
later 4 (F10, F16, F22, H6; T10 became same in phase 2). Untested: none.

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
| A11 | cs:2440-2480 | `cacheExpireLevels`: FORCE cleared, idle channels parted | - | - | later (phases 4, 5; Q8) |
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

Status tally (R1-R15, K1-K17, N1-N9, Y1-Y15, A1-A15; 71 rows): same 27 (R1, R3, R4, R6, R7, R8, R10, R12, R15, K1, K2, K4, K5, K6, K7, K10, N1, Y8, Y9, Y10, A1, A4, A5, A7, A8, A9, A14), new 15 (R14, K8, K11, K15, K17, N2, N3, N4, N6, N8, N9, Y6, Y7, Y15, A13), deviation 17 (R9, R11, R13, K3, K9, K12, K13, N5, N7, Y1, Y2, Y4, Y13, A3, A6, A12, A15), fixed 5 (R2, R5, K14, Y5, Y14), later 6 (K16, Y3, Y11, Y12, A2, A11), gone 1 (A10). Untested: K16, Y11, A2, A10, A11, A14 (nothing ported, or nothing to test).
