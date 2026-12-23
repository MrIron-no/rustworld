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
gone (not ported), later (a later phase's, answered as GNUWorld answers an unknown command until then).

## Phase 1: crate, config, texts and dispatch (2026-12-23)

### Config (task 1)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| C1 | cs:6937-6946, cservice_confvars.h; bin/cservice.example.conf | Every kept key, the example's value as default (GNUWorld `Require`s every key) | R config.rs `RawConfig`, `Config` | config::tests::defaults_are_gnuworlds_example | same |
| C2 | cs:6973-6974 | `min_supporters` at most `required_supporters` | R config.rs `Config::parse` | config::tests::gnuworlds_clamps_apply | same |
| C3 | cs:6987-6988 | `day_seconds` at least 1 | R config.rs `Config::parse` | config::tests::gnuworlds_clamps_apply | same |
| C4 | cs:6979-6985, cservice_config.h | `enable_totp`; the build switches `ALLOW_HELLO`, `USE_SETMAXLOGINS`, SET TOTP as keys, off | R config.rs | config::tests::every_switch_defaults_off | deviation (D12-D15) |
| C5 | example.conf 210-231, 244, 392-393 | Keys of features not ported refused, naming the key | R config.rs `REFUSED`, `check_refused` | config::tests::unported_keys_are_refused_naming_them; cservice_config.rs an_unported_gnuworld_key_is_refused_naming_it | deviation (D3, D5, D7, D17; P1) |
| C6 | example.conf 6-28, 69, 129, 148, 155, 219, 251, 311, 395 | sql_*, the identity keys, the polling, cache and connection keys, `reject_app_on_userfraud`, prometheus_* refused | R config.rs `REFUSED` | config::tests::unported_keys_are_refused_naming_them | deviation (P1) |
| C7 | example.conf 378 | `chanfix_servername` the example's server; `""` for none | R config.rs | config::tests::defaults_are_gnuworlds_example, config::tests::the_example_file_is_the_defaults | same |
| C8 | cs:270-274 | The database is required | R lib.rs `no_database` | tests::init_needs_core_database | same (the pool is `[core.database]`) |
| C9 | - | The module registered as kind `cservice` | crates/rustworld/src/modules.rs | rustworld modules::tests::the_registry_holds_the_built_in_modules | new |

### Schema check and texts (task 3)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| T1 | doc/cservice.sql 91-117, 775-781 | The tables and columns read exist; the first missing named; nothing created or altered | R store/schema.rs | store::tests::the_schema_check_passes_on_gnuworlds_schema_and_names_what_is_missing, store::tests::first_missing_goes_in_order | new (decision 1) |
| T2 | cs:6914-6931, cservice.h 187 | `variables` loaded, names without case; `asInt` is `atoi` | R store/texts.rs `Texts::load`, `variable`, `variable_int`, `atoi` | store::tests::the_texts_load_with_gnuworlds_counts, store::tests::atoi_reads_as_c | same |
| T3 | cs:2106-2115, cservice.h 712 | `languages` by code | R store/texts.rs | store::tests::the_texts_load_with_gnuworlds_counts | same |
| T4 | cs:2117-2132 | `translations` by (language, response), first row wins | R store/texts.rs | store::tests::the_texts_load_with_gnuworlds_counts (4334) | same |
| T5 | cs:2049-2057, cservice.h 727 | `help` by (language, topic), first row wins (998 of 1003 rows) | R store/texts.rs | store::tests::the_texts_load_with_gnuworlds_counts | same |
| T6 | cs:2064-2100 | `getResponse`: the user's language, English, the caller's text, GNUWorld's own | R store/texts.rs `Texts::response` | store::tests::response_falls_back_as_get_response | same |
| T7 | cs:2021-2037 | `getHelpMessage`: topic, `SET <topic>`, in the user's language | R store/texts.rs `Texts::help` | store::tests::help_by_topic_and_language | same |
| T8 | cs:2039-2040 | English fallback of a missing topic | R store/texts.rs `Texts::help` | store::tests::help_by_topic_and_language | fixed (P2) |
| T9 | client.h 759 (`formatMessage`) | A response's `%s`, `%i`, `%d`, `%.2f`, `%%` filled | R store/texts.rs `fill` | store::tests::fill_replaces_conversions_in_order | same |
| T10 | cs:296-311 | The database server's time offset | R store/mod.rs `Store::open`, lib.rs `current_time` | (every DB test opens the store) | same |
| T11 | cs:2137-2160 | `rehashMOTD` | - | - | gone (D19) |
| T12 | - | One function reloads the texts (REHASH, phase 10) | R store/mod.rs `reload_texts` | store::tests::response_falls_back_as_get_response | new |

### Dispatch, flood and ignores (task 5)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| F1 | cs:181-262 | The command table with each kept command's flood points | R dispatch.rs `COMMANDS` | dispatch::tests::each_kept_command_costs_gnuworlds_points | same |
| F2 | cs:189, 192, 195-198, 200-202, 234-235, 256; cs:190 | SEARCH, RANDOM, NOTE, NOTES, W, OPERJOIN, OPERPART, QUOTE; MOTD not registered | R dispatch.rs `COMMANDS` | dispatch::tests::unported_commands_are_not_registered | gone (D5-D10, D19) |
| F3 | cs:263-265 | HELLO only with `allow_hello` | R dispatch.rs `registered`, `lookup` | dispatch::tests::unported_commands_are_not_registered | deviation (D13) |
| F4 | cs:768-769, 560-569 | An ignored client gets nothing | R dispatch.rs `on_message`, flood.rs `is_ignored` | dispatch::tests::a_flooding_client_is_ignored_then_let_through | same |
| F5 | cs:771-775 | An empty line: `Incomplete command`, no points | R dispatch.rs | dispatch::tests::an_empty_line_is_an_incomplete_command | same |
| F6 | cs:781, StringTokenizer | The command word upper-cased | R dispatch.rs | dispatch::tests::secure_only_commands_are_refused_on_a_plain_path | same (P6: whitespace) |
| F7 | cs:783-787 | LOGIN, NEWPASS, SUSPENDME on a plain path refused with GNUWorld's text, before the lookup, no points | R dispatch.rs `SECURE_ONLY` | dispatch::tests::secure_only_commands_are_refused_on_a_plain_path | same |
| F8 | cs:807-827 | An unknown command: flood checks, no answer, 3 points to the client and its IP | R dispatch.rs `UNKNOWN_POINTS` | dispatch::tests::an_unknown_command_is_silent_and_costs_three, commands::tests::motd_gets_no_answer | same |
| F9 | cs:828-844 | A known command: flood checks with the whole line, then its points to the client and its IP | R dispatch.rs `on_message` | commands::tests::help_with_no_texts_and_the_points_of_landed_commands | same |
| F10 | - | A kept command of a later phase answered as an unknown command | R commands/mod.rs `handler` | dispatch::tests::an_unknown_command_is_silent_and_costs_three | later (P5) |
| F11 | cs:579-589 | The flood window: after `flood_duration`, points, output and the IP's points cleared | R flood.rs `has_flooded` | flood::tests::the_window_resets_after_flood_duration | same |
| F12 | cs:591-637 | Above `input_flood`: points cleared, GNUWorld's notice, ignored | R flood.rs `has_flooded` | flood::tests::a_client_over_input_flood_is_ignored_with_gnuworlds_notice, dispatch::tests::a_flooding_client_is_ignored_then_let_through | same |
| F13 | cs:640-672 | The IP above five times `input_flood`: the friends' notice, ignored | R flood.rs `has_flooded` | flood::tests::per_ip_flood_ignores_the_clients_friends, dispatch::tests::per_ip_flood_through_dispatch | same |
| F14 | src/ip.cc 82-87, libgnuworld/misc.cc 413-443 | IP points by address, IPv6 by its /64 | R flood.rs `ip_key` | flood::tests::ipv6_points_are_kept_per_64 | same (P8: IPv6 text) |
| F15 | cs:703-759, 5942-5952 | Output flood by the bytes of every notice; above `output_flood` the notice, ignored | R flood.rs `has_output_flooded`, `sent`; dispatch.rs `notice` | flood::tests::output_flood_by_bytes, dispatch::tests::output_flood_by_bytes_through_dispatch | same |
| F16 | cs:595-598, 707-710 | Admins exempt | R flood.rs (`admin_level`), dispatch.rs `admin_level` (0 until phase 4) | flood::tests::an_admin_is_exempt | later (phase 4 levels) |
| F17 | cs:614-622, libgnuworld/misc.cc 451-469 | The ignore: `createBanMask` of the client, an hour of database time, an existing mask kept | R flood.rs `ignore`, `ban_mask` | flood::tests::ban_masks_are_create_ban_mask, flood::tests::an_existing_ignore_keeps_its_end | same |
| F18 | cs:614-617 (`Silence`) | The mask silenced on the network | R flood.rs `is_ignored` (X drops a matching client's messages) | flood::tests::a_client_over_input_flood_is_ignored_with_gnuworlds_notice | deviation (P3) |
| F19 | cs:2236-2263, 2944-2953 | `expireSilence` on the expiry timer, every `expire_interval`, lifting ignores that ended | R flood.rs `expire`, lib.rs timer | flood::tests::the_ignore_is_lifted_by_the_expiry_after_an_hour, dispatch::tests::a_flooding_client_is_ignored_then_let_through | same |
| F20 | cs:634-637, 3164-3184 | `logAdminMessage` of the flood to `relay_channel` when FLOOD_MESSAGES is 1 | R dispatch.rs `tripped`, `log_admin_message` | dispatch::tests::a_flood_is_relayed_when_flood_messages_is_one | same |
| F21 | cs:883-904 | The command log record when `log_commands` | R dispatch.rs `on_message` (`COMMAND_TARGET`) | - | deviation (P7); untested |
| F22 | cs:848-861 (IPR), 857-877 (adminlog) | IP restriction of admins; the admin log row | - | - | later (phases 3, 4, 10) |
| F23 | cs:1248-1300, src/client.cc 268-286, libircu/msg_P.cc 229-292 | CTCP: ignored clients nothing; flood check; 5 points; GNUWorld's answers, not counted as output | R dispatch.rs `on_ctcp`, `ctcp_reply` | dispatch::tests::ctcps_get_gnuworlds_answers, dispatch::tests::ctcp_replies | same (VERSION: P4) |
| F24 | src/server.cc 2280-2318 | A text sent a line at a time, a long line broken at a space | R dispatch.rs `notice_lines` | dispatch::tests::texts_are_cut_as_send_text | same |
| F25 | src/client.cc OnPrivateMessage, msg_P.cc | Only private messages to X are commands | R dispatch.rs `on_message` | dispatch::tests::only_privmsgs_to_x_are_read | same |
| F26 | networkData (cs:1420) | A client's flood data freed when it leaves | R lib.rs (UserQuit, UserKilled), flood.rs `forget` | tests::a_client_that_quits_is_forgotten | same |

### HELP, SHOWCOMMANDS, SHOWIGNORE (task 7)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| H1 | HELPCommand.cc 37-41 | No topic is HELP; else the rest of the line, upper case | R commands/info.rs `help` | commands::tests::help_without_a_topic_is_help_help, commands::tests::help_by_topic_in_any_case_and_set_options | same |
| H2 | HELPCommand.cc 43-50 | The topic in the client's language, else its INDEX | R commands/info.rs `help` | commands::tests::help_by_topic_in_any_case_and_set_options | same |
| H3 | HELPCommand.cc 51-58 | Else the topic in English, else `There is no help available for that topic.` | R commands/info.rs `help` | commands::tests::help_on_an_unknown_topic, commands::tests::help_with_no_texts_and_the_points_of_landed_commands | same |
| H4 | MOTDCommand.cc | MOTD | - | commands::tests::motd_gets_no_answer | gone (D19) |
| H5 | SHOWCOMMANDSCommand.cc 47-54, 56-62, 70-79 | Level-0 line, the operators' line to an IRC operator; also with a channel from a client not logged in | R commands/info.rs `showcommands`, `LEVEL_0`, `LEVEL_OPER` | commands::tests::showcommands_level_zero_view | same, without `motd*` (D19) |
| H6 | SHOWCOMMANDSCommand.cc 81-148 | The per-channel view by access level | - | - | later (phase 4) |
| H7 | SHOWIGNORECommand.cc 42-46 | No ignores: response 119 | R commands/info.rs `showignore` | commands::tests::showignore_with_no_ignores, commands::tests::help_with_no_texts_and_the_points_of_landed_commands | same |
| H8 | SHOWIGNORECommand.cc 48-63 | The list: responses 118, 170 (`((expires - now) / 60) % 60` minutes), 120 | R commands/info.rs `showignore` | commands::tests::showignore_lists_the_ignored_clients | same |

### Presence, grant, docs (task 9)

| # | GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|---|
| G1 | cs:100-160 (`OnAttach`), example.conf 23-28 | The pseudo-user X, in no channel yet | R config.rs `presence`, lib.rs `manifest` | tests::the_manifest_declares_the_pseudo_user, config::tests::the_presence_is_the_pseudo_user_in_no_channel | same (channels: phase 5) |
| G2 | - | Scopes `pseudo`, `server.notice` with their notes; the grant block | R lib.rs `SCOPE_NOTES` | rustworld grant.rs the_docs_quote_the_commands_output | new |
| G3 | bin/cservice.example.conf | `examples/modules/cservice.toml`: every key at its default; the disabled entry in `examples/rustworld.toml` | examples/ | config::tests::the_example_file_is_the_defaults; cservice_config.rs the_example_is_valid_with_cservice_enabled | same |

### Notes

- GNUWorld's SQL files load into PostgreSQL unchanged (R store/testdb.rs). Some help and translation lines are
  Latin-1, read as such; `cservice.update.sql` is not loaded (`cservice.sql` already has it). The fixture's database is
  `UTF8`.
- `rehashMOTD` (cs:2150-2151) builds `language_id = 1AND response_id = 9999` with no space, which current PostgreSQL
  rejects, after erasing the MOTD from the cache: a GNUWorld bug, moot here since MOTD is not ported (D19).
- GNUWorld does not answer an unknown command (cs:811-813); the spec's "answered with its text" is that silence.

Status tally (C1-C9, T1-T12, F1-F26, H1-H8, G1-G3; 58 rows): same 40 (C1-C3, C7, C8, T2-T7, T9, T10, F1, F4-F9,
F11-F15, F17, F19, F20, F23-F26, H1-H3, H5, H7, H8, G1, G3), new 4 (C9, T1, T12, G2), deviation 6 (C4-C6, F3, F18,
F21), fixed 1 (T8), gone 3 (T11, F2, H4), later 4 (F10, F16, F22, H6). Untested: F21 (the command log record).
