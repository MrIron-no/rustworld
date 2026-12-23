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
| C6 | example.conf 6-28, 129, 155, 219, 251, 311, 395 | sql_*, the identity keys, `webrelay_interval`, `cache_interval`, `preload_user_days`, `connection_retry_total`, `reject_app_on_userfraud`, prometheus_* refused | R config.rs `REFUSED` | config::tests::unported_keys_are_refused_naming_them | deviation (P1) |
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
| T10 | cs:297-311; 2665, 2796, 2877 | The database server's time offset, measured at load; GNUWorld measures it again at every poll | R store/mod.rs `Store::open`, lib.rs `current_time` | (every DB test opens the store) | later (phase 2's reconcile measures it again) |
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
| F28 | cs:591 (`ipFloodMap` never shrinks) | IP points of an address not charged in `flood_duration` dropped on the expiry timer (any client of it would reset them first) | R flood.rs `prune_ip_points`, lib.rs `on_expire` | flood::tests::stale_ip_points_are_pruned | same (bounded memory, no visible change) |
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

Status tally (C1-C11, T1-T14, F1-F31, H1-H9, G1-G3; 68 rows): same 41 (C2, C3, C8, T2-T7, T9, T13, F1, F4-F9,
F11-F15, F17, F19, F20, F23-F28, F30, H1-H3, H5, H7, H8, G1, G3), new 6 (C9, T1, T12, F29, F31, G2), deviation 12 (C1,
C4-C7, C10, C11, T14, F3, F18, F21, H9; C10 and C11 complete in later phases), fixed 1 (T8), gone 3 (T11, F2, H4),
later 5 (T10, F10, F16, F22, H6). Untested: none.
