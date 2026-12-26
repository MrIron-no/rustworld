# mod.ccontrol parity ledger, part 1: access, opers, servers, misc, oper channels

Independent audit, 2026-12-19, read-only from the GNUWorld source. Format and rules: specs/2026-12-19-dronescan-parity.md (the same process applies to ccontrol). Mismatches stay open until fixed or decided; decisions are added to the rows.


Read-only. The evidence is the GNUWorld source in `/Users/erik/Code/gnuworld/mod.ccontrol`. Port files are under `/Users/erik/Code/rustworld/crates/mod-ccontrol/src`. I read every port file named below and did not run any tests. Test names are taken from the `#[test]` functions I found. Coverage was judged by grepping each reply string in test code, so "none" means no assertion on that behaviour that I could find.

- **Not compared line by line:** the help topic bodies in `help.rs` (GNUWorld keeps them in a DB table), `import/*`, `routes/*`, `auto_op`, and the channel, G-line and limits commands the other reviewer covers.
- **CONFIG:** boundary command, checked once for the gate and the options GNUWorld parses.
- **Notation:** GNUWorld refs are `file:line`. "same" means I compared the reply strings and the behaviour. `ccontrol.cc` is `cc.cc` below.

Agreed deviations (accounts, no passwords/hosts/SSO/GetLag/notes/exceptions, shared audit log, new schema, A for ANNOUNCE, ADDSERVER limited to network-config members, no pings or version polling) are marked "deviation" and not counted as mismatches.

## 1. Gate: `OnPrivateMessage`, `isOper`/`needOp`, flood, ignores, suspension, command table

Port: `access.rs` (`Gate::check`, `COMMANDS`, `has_right`, `resolve`), `commands.rs` (`dispatch`, `record`, `copy_log`), `flood.rs`.

| GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|
| cc.cc:748-754, 758 | Message from itself or an empty line: no reply. | access.rs `check` | `gate_ignores_notices_channel_messages_and_empty_text` | same. Exception: empty text from a non-oper is charged flood points (access.rs `Ignore{flood:!irc_operator}`); GNUWorld returns before charging (cc.cc:758). |
| cc.cc:763-767 | Auto-op user who is no longer +o is de-authed. | `auto_op` (other reviewer) | n/a | out of scope |
| cc.cc:773-779 | Unknown command: `Notice "Unknown command"` to anyone except +k. Nothing is charged. | access.rs `check` | `gate_tells_irc_operators_without_an_oper_record` (IRC op only); none for a non-oper | mismatch (M1) |
| cc.cc:785-790 | No auth, command has flags, sender not +o: add MESSAGE_POINTS, silent. | access.rs `Ignore{flood:true}` | `gate_ignores_non_opers_with_flood_points`, `unknown_senders_get_nothing` | same |
| cc.cc:792-801 | No auth, +o, not +k: `Sorry, you must be authenticated to run this command`. | access.rs `NOT_AN_OPER` = `Sorry, you must be logged in to an oper account to run this command` | `gate_tells_irc_operators_without_an_oper_record`, `irc_operators_without_an_oper_record_are_told` | deviation (account-only) |
| cc.cc:804-807 | Command needOp and sender not +o: charge points, silent. | access.rs | `need_op_commands_from_non_irc_operators_are_charged` | same |
| cc.cc:808-815 | Authed oper whose NeedOp is set and sender not +o: `You must be oper'd to use this command` (not sent to +k). | access.rs | `gate_need_op_from_the_command_or_the_oper` | same |
| cc.cc:816-819 | Missing right: `You don't have access to that command`, sent only if +o and not +k. | access.rs | `gate_refuses_without_the_right` | mismatch (M2): the port also sends it to a non-IRC-op oper. |
| cc.cc:820-823 | Suspended: `Sorry, you are suspended`. The condition is inverted (`getMode(MODE_SERVICES) && isOper`), so an ordinary oper never sees it. | access.rs | `gate_refuses_suspended_opers_until_the_suspension_ends`, `a_suspended_oper_is_refused_everything` (security.rs) | mismatch (M2): the port always sends it. The silence is a GNUWorld bug. |
| cc.cc:824-827 | Disabled: `Sorry, this command is currently disabled`, only if +o and not +k. | access.rs | `gate_refuses_unknown_and_disabled_commands`, `commands_disable_and_enable` | mismatch (M2) for a non-IRC-op oper |
| cc.cc:828-832 | DB down: `Sorry, the database connection is currently down, please try again later.` | store cache; per-command DB errors | none | gone (new schema) |
| cc.cc:850-867 | Command log: skipped when `noLog`; the check order is rights, then suspension, then disabled. | access.rs, `commands.rs::record` | `a_command_is_audited_logged_and_run`, `refusals_are_not_audited_but_usage_errors_are`, `gate_no_log_from_setting`, `commands_no_log_skips_the_audit` | same, plus the message-channel differences in M8 |
| Command.cc:`Usage` | `Usage:  <NAME> <help>`: two spaces, then the syntax and the one-line description. | `usage()`: `Usage:  <syntax>`, no description | `gate_answers_too_few_arguments_with_the_usage`, `per_command_texts_are_gnuworlds` | deviation (syntax is account-based); the description is dropped. |
| cc.cc:224-547, commLevels.h | Per-command access levels (default rights from the OPER/ADMIN/SMT/CODER masks). | access.rs `COMMANDS` | `default_levels_match_gnuworld_masks`, `registration_defaults`, `table_lists_every_ported_command_once` | same. I recomputed every level from the masks: HELP/ANNOUNCE UHS; OPER commands; ADMIN adds JUPE, ADDUSER, REMUSER, ADDCOMMAND, REMCOMMAND, SUSPEND, UNSUSPEND, FORCEGLINE, REMIGNORE, FORCECHANGLINE; SMT adds ADDSERVER, REMSERVER, LEARNNET, NOMODE; CODER adds COMMANDS, GCHAN, REMGCHAN, STATUS, SHUTDOWN, CONFIG, SAY, DO, SGLINE, REMSGLINE, SCHANGLINE, LIMITS. |
| cc.cc:224-547 | needOp/noLog/minLevel registration defaults. | access.rs | `registration_defaults` | same. HELP: needOp off, noLog on. ANNOUNCE: needOp off. SGLINE, REMSGLINE, GCHAN, REMGCHAN, SCHANGLINE, STATUS, SHUTDOWN, CONFIG, SAY and DO have minLevel CODER; NOMODE has SMT. |
| cc.cc:405-411, 481-484; ccUser.cc:281-295 | Shared right bits: LIST and LISTUSERS (both `flg_LIST`, saccess); SAY and DO (`flg_SAY`); TOPIC and CLEARCHAN (0x10000000, access mask); REOP and TRANSLATE (0x400000); LASTCOM and LASTCOMM; GCHAN and REMGCHAN. ADDCOMMAND/REMCOMMAND on one changes the other. | access.rs `SHARED_RIGHTS` has only LASTCOMM | `lastcomm_is_its_own_command_with_lastcom_right`, `lastcomm_shares_the_lastcom_right` | mismatch (M4) |
| cc.cc:2097, 4353 | `findCommandInMem`/`findCommand`. The map key never changes after `-na` (cc.cc:637-651), so in a session both old and new names answer; after a restart only the real name answers, because `loadCommands` renames the object but not its key. | access.rs `resolve`: renamed command answers to its new name only | `gate_follows_renamed_commands`, `commands_rename` | mismatch (M18, a GNUWorld bug the port does not copy; the port's own docs say "as GNUWorld") |
| ccFloodData.cc:44-56, Constants.h:79-85 | 4 points per message, 5 per CTCP, reset after more than 5 s of quiet, ignore above 20 points, ignore for 15 min. | flood.rs | `above_twenty_points_ignores`, `ctcp_points_count_more`, `points_reset_after_five_quiet_seconds` | same |
| cc.cc:4005-4018 | `MsgChanLog "[FLOOD MESSAGE: %s has been ignored"` (the closing bracket is missing). | flood.rs `charge_message`: `[FLOOD MESSAGE: {nick} has been ignored]` | `a_flooder_is_ignored_and_logged`, `a_flooding_sender_is_ignored_silently` | mismatch (M9), trivial |
| cc.cc:4051-4067 | Ignore: `Silence()` sent to the server, mask `*!*user@nick!user@host` (the nick is accidentally part of the mask), 15 min. Opers are told `I don't think I like you anymore, consider yourself ignored!`. Log line `Added %s to my ignore list`. | flood.rs: module-internal ignore by `*!*ident@host`, no SILENCE, opers exempt. Log line `Added nick!ident@host to my ignore list`. | `an_ignore_matches_its_own_ident_and_host_only`, `an_ignored_sender_is_dropped_before_the_gate`, `a_flooder_sharing_ident_and_host_with_an_oper_cannot_get_the_oper_ignored` (security.rs) | mismatch (M11): not agreed. The mask is broader (every client of the ident@host) and the bot still receives the traffic. The oper notice is gone because opers are exempt. |
| cc.cc:4084-4106 | `[Refresh Ignores] - %d expired`, run on the expiry timer. | lib.rs `maintenance` | `maintenance_expires_suspensions_glines_and_ignores_and_rearms` | same |
| LISTIGNORESCommand.cc:36-37; cc.cc:4069-4082 | `-= Listing Ignore List =-`, `Host: %s Expires: %s [%ld]` (asctime), `-= End Of Ignore List =-`. | cmd_misc.rs `listignores_command` | none that asserts the list lines (only via the flood tests) | same, except the time format (see M27) |
| REMOVEIGNORECommand.cc:42-68 | `There is no such user as %s`; `Successfully removed ignore for user|host %s`; `Can't find ignore for user|host %s`; log `Removed ignore for %s by request of %s`. | cmd_misc.rs `remignore` | `remignore_by_nick_or_mask` | same |
| cc.cc:1007-1052 | CTCP from non-oper and non-authed: charge CTCP_POINTS and log `[FLOOD MESSAGE]: %s has been ignored`. From an oper: PING echoes, GENDER (`Thats a question i am still trying to find the answer to`), SEX (`Sorry i am booked till the end of the year`), POLICE (`Oh crap! where would i hide the drugs now?`), VERSION (` CControl version 2.B1 release date: 11th December, 2013`), empty CTCP (`Error Aren't we missing something?`). Matching is case-sensitive, and an unauthed IRC operator is answered too. | access.rs `Gate::ctcp`: PING and VERSION only, case-insensitive, VERSION `RustWorld ccontrol <ver>`. A CTCP from an IRC operator with no oper record gets no answer. | `gate_answers_ctcp_ping_and_version_only`, `ctcp_ping_is_answered`, `ctcp_is_answered_for_logged_in_opers_only` | mismatch (M10); the no-record case is a deviation |
| cc.cc:1019 vs 4017 | Two different flood log texts: `[FLOOD MESSAGE]: %s has been ignored` (CTCP) and `[FLOOD MESSAGE: %s has been ignored` (message). | one text, same for both | none | mismatch (M9) |
| cc.cc:1245-1273 | Oper channels: an oper who joins is opped. | cmd_channel::on_join | other reviewer | out of scope |

## 2. Oper management

Port: `cmd_opers.rs`, `access.rs` (`may_*`), `cmd_commands.rs`.

| GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|
| ADDUSERCommand.cc:45 | `ADDUSER <USER> <OPERTYPE> [SERVER*] <PASS>`; Usage when fewer than 3 arguments after the command. | `ADDUSER <account> <level> [server]`, minimum 2 arguments | `adduser_*` | deviation (no password) |
| :50-55 | `Oper name can't be more than 32 characters in length.` | cmd_opers.rs: `... more than 64 ...` (`ACCOUNT_MAX`); other bad names: `'x' is not a valid account name` | `adduser_refusals` | mismatch (M20): the number differs, and the invalid-name text is new |
| :62-67 | `Oper '%s' already exists in my database, please change the oper handle and try again.` | same | `adduser_refusals` | same |
| :86-89, :102 | `When adding a new admin, you must specify a server.`; `Illegal oper type; types are: uhs, oper, admin, smt and coder` | same | `adduser_refusals` | same |
| :112 | Message-channel log `ADDUSER %s %s`, written before the permission checks. | generic record line (M8) | `a_command_is_audited_logged_and_run` | mismatch (M8) |
| :115 | `NewAccess &= tOper->getAccess()`: the new oper's default rights are cut to the adder's own rights (saccess is not cut). | none: the new oper holds the full level default | none | mismatch (M3) |
| :121-135 | `Sorry, but only admins+ can add new opers`; below SMT `Sorry, but you can't add an oper with a higher or equal access to your own`; from SMT `Sorry, but you can't add an oper with a higher access than your own`. | access.rs `may_adduser` | `adduser_levels`, `an_oper_cannot_add_an_oper_or_admin` (security.rs) | same |
| :142-155 | Server given: `Sorry, only SMT+ can specify a server name`; `I can't find a server that matches '%s' in the database`. No server given: the adder's server. | `pick_server`: `I can't find a server that matches '{p}' in the database (add it with ADDSERVER or LEARNNET)`. New refusal `'{p}' matches several servers: ...`. | `server_changes_need_smt`, `adduser_takes_a_server_from_smt_up` | mismatch (M21) text suffix; the ambiguity refusal is new |
| :164-172 | Defaults: NeedOp on, Notice on, GetLogs off, AutoOp off. SSO and GetLag are not ported. | store `add_oper`; the new oper's account ID comes from an online client or a lookup | `adduser_adds_an_oper_with_the_default_flags`, `adduser_looks_up_an_account_nobody_is_logged_in_to`, `adduser_of_an_unknown_or_unavailable_account_says_why` | deviation (ID is required) |
| :174-177 | `Oper successfully added.` / `Error while adding the new oper.` | same | `adduser_adds_an_oper_with_the_default_flags`; the DB-error text is not asserted | same |
| REMUSERCommand.cc:41-87 | Usage when fewer than 1 argument. `Oper %s does not exist in database, check your handle and try again`. | same | `remuser_refusals` | same |
| :61-63 | `You can't remove an oper who has a higher or equal ` + ` access level to you.` The two string pieces join with two spaces. | access.rs: one space | `remuser_refusals` | mismatch (M19), trivial |
| :66-69 | `You can't remove opers from other servers` (below SMT). A CODER may remove anyone. The check order is level, then server, then the message-channel log `REMUSER %s`, then delete. | access.rs `may_remuser` | `remuser_coders_remove_anyone`, `remuser_refusals` | same |
| :73-92 | `Successfully deleted oper: %s`. Then, if clients are logged in: `Deauthenticated the following online clients:`, `    %s` for each, and to the client `You have been removed from my access list, and have been deauthenticated.` | `Successfully deleted oper: {account}`; `Error while deleting oper: {account}`; no deauth lines or notice | `remuser_removes_access_at_once` | mismatch (M19) |
| MODUSERCommand.cc:43-47 | Usage when no argument. With only the account: loops zero times and returns silently. | cmd_opers.rs: Usage for the one-argument case | none | mismatch (M6) |
| :48-51 | `Oper name can't be more than 64 characters`. | none (the lookup fails with `isn't on my access list`) | none | mismatch (M20) |
| :55-58 | `%s isn't on my access list`. | same | `moduser_permissions` | same |
| :64 | Message-channel log `MODUSER %s` (account only). | generic record line | n/a | M8 |
| :66-84 | Permission checks: `You can't modify a user who has a higher or equal level to your own.` (below SMT, skipped for self); `You can't modify a user who has a higher level than your own.`; below SMT `You can only modify a user who is associated to the same server as you.` | access.rs `may_moduser` | `below_smt_only_lower_levels_on_the_same_server`, `moduser_lets_an_oper_change_itself`, `moduser_permissions`, `an_admin_cannot_manage_an_oper_on_another_server_and_an_smt_not_a_coder` (security.rs) | same |
| :87-118 `-p`, :119-168 `-ah`/`-dh` | Password and host masks. | port reply `Unknown option -p` and so on | `moduser_skips_unknown_options` (generic) | deviation |
| :196-256 `-sso`, `-ssooo`; :303-324 `-glag`; :439-474 `-x` | SSO, SSO-oper-only, GetLag, set own account. | not ported; they fall to `Unknown option %s` | none | deviation (`-x`: the identity is the account) |
| :169-195 `-gl` | `-gl option must get on/off`; on for a target below ADMIN when the actor is below SMT: `-gl can only be set for ADMINS+` (aborts the line); `getLogs have been turned on|off for %s`; bad value: `unknown option %s for -gl must be on/off` (aborts). | same texts | `moduser_applies_several_options`, `moduser_permissions` | same |
| :257-280 `-autoop` | On needs SMT+: `-autoop can only be turned on by SMT+` (aborts). `AutoOp has been turned on|off for %s`. A bad value gives the notice `unknown option %s. -autoop must be on/off` and then continues. | port aborts the whole line on the bad value | `moduser_permissions` | mismatch (M5), minor |
| :281-302 `-mt` | `N`/`NOTICE` or `M`/`MESSAGE`; `%s will now get NOTICES|MESSAGES`; `unknown option %s for -mt must be n/m/notice/message` (aborts). | same, plus `on`/`off` accepted | `moduser_applies_several_options` | same (the extra words are harmless) |
| :325-361 `-s` | `-s option must get a server`; below SMT: `Sorry, only SMT+ users can change an admins' server`; name longer than 63: `Server name can't be more than 128 characters`; not found: `I can't see a server in the database that matches %s` (aborts); already set: `%s already is associated with %s` (prints the server twice, a GNUWorld bug); success `%s has been associated with %s`; failure `Error while associating %s with %s`. | `-s option must get a server`; the same SMT text; not found uses ADDUSER's wording (see above); already set prints `{account} already is associated with {server}`; success text same; no length check | `server_changes_need_smt`, `moduser_applies_several_options` | mismatch (M21) |
| :362-385 `-op` | Below SMT (any ADMIN or lower): `Sorry, the needop flag is required.` and the option is skipped, the line continues. SMT+ may set it; `NeedOp has been turned on|off for %s`; bad value `unknown option %s for -no must be on/off` (the typo is in the original) and the line continues. | an ADMIN may turn it on for opers it manages. The bad-value text says `-op`. Refusals abort the line. | `moduser_admin_may_turn_needop_on` (asserts the extension) | mismatch (M7) |
| :386-402 `-ua` | `You can't update an access for a user who has a higher or equal level to your own.` (the line continues); `Successfully updated access level for %s.` / `Error while updating access level for %s.` The access mask is reset to the level default. | access.rs `may_update_access`; `-ua` clears the rights overrides. Refusals abort the line. | `moduser_ua_resets_the_rights`, `moduser_ua_failure_leaves_the_level`, `access_and_level_updates_below_coder_need_a_lower_level` | mismatch (M5) for the abort; the semantics are the M4 model difference |
| :403-437 `-uf` | `-uf option must get an argument.`; `Bad option for -uf, must be CODER, SMT, ADMIN or OPER` (the line continues); below CODER and `AdFlag <= NewF`: `You can't update the flags to a higher or equal level than your own.`; `Successfully updated flags for %s.` / `Error while updating flags for %s.` Only the type changes; the access bits are untouched until `-ua`. | `may_update_level`; the level change takes effect on the rights at once | `moduser_permissions`, `moduser_from_smt_up` | mismatch (M4/M5) |
| :475-491 `-e` | `-e option requires an e-mail address.`; `Successfully updated e-mail address for %s.` / `Error while updating e-mail address for %s.` | same success text; the failure text is the generic `Error while updating {name}` | `moduser_applies_several_options` | same (generic failure text, M5) |
| :492-494 | `Unknown option %s`, then skip one word. | same | `moduser_skips_unknown_options` | same |
| :87-492 overall | Options are applied one at a time with a DB update per option; earlier options stay applied when a later one errors. | all options are validated first, then written in one update. A refusal returns only the refusal line. | `moduser_is_all_or_nothing` | mismatch (M5): not agreed; a deliberate improvement |
| ADDCOMMANDCommand.cc:40-43 | Usage when fewer than 2 arguments. `-fr` and up to four `-all*` flags; each `-allX` below CODER gives `-allX: This is coder level` (the command ends). | `bulk_flag` | `bulk_forms_need_coder`, `addcommand_takes_several_bulk_flags`, `an_oper_cannot_add_a_command_it_lacks_or_use_the_bulk_forms` (security.rs) | same |
| :121-141 | `Oper name can't be more than 64 characters in length.`; `I can't find oper %s`; `Command name can't be more than 128 characters in length.`; `Command '%s' does not exist!` | `I can't find oper {w}` and `Command '{w}' does not exist!` the same; the two length checks do not exist | `addcommand_refusals_and_force` | mismatch (M20) |
| :151-153 | `You must have access to a command in order to add it.` (a CODER may add anything). | same | `granting_needs_the_right_and_the_floor` | same |
| :156-203 | `No need to specify -alladmins if you specified -allopers` and the other pair texts. | same | `addcommand_takes_several_bulk_flags` | same |
| :213-228 | `You can't modify a user who has an equal or higher access level than you` / `... a higher access level than you`; `You can only modify a user who is associated with the same server as you`. | access.rs `ADDCOMMAND` refusals | `below_smt_only_lower_levels_on_the_same_server` | same |
| :230-248 | `Only SMT+ can force the addition of a command`; `The minimum level required to use this command is higher than the one the oper has` (SMT+ get `, use \002-fr\002 if you still want to add it`), sent once in bulk mode. | `may_grant`, `below_min_level` | `addcommand_refusals_and_force` | same |
| :254-282 | `%s already has access to '%s'` (prints the typed command word); `Successfully added the command for %s`; log `%s is using -fr to add '%s' to %s`; `Error while adding command for %s`; bulk summary `Gave %s access to %d users`. | same texts. `already has access` prints the canonical upper-case name, and the `-fr` log carries the log-target prefix. | `addcommand_and_remcommand_reach_the_gate`, `addcommand_bulk_goes_on_after_a_write_error` | same |
| REMCOMMANDCommand.cc:42-198 | Usage when fewer than 2 arguments; `I can't find oper %s`; `Command %s does not exist!`; `You can't remove your own command access!`; level and server refusals (same wording as ADDCOMMAND but `...equal or higher access level to your own.` and `...a higher access level than you.`); `You can't remove the ADDCOMMAND command from a coder.`; `%s doesn't have access to %s`; `Successfully removed the command from %s`; `Error while removing command from %s`; summary `Removed %s access from %d users`. | cmd_opers.rs `remcommand` | `addcommand_and_remcommand_reach_the_gate`, `coders_and_addcommand`, `bulk_forms_select_by_level` | same. The `-all*` and 64/128 length checks are missing (M20). |
| SUSPENDCommand.cc:43-136 | Usage when fewer than 3 arguments. `%s isn't on my access list`; log `SUSPEND %s`; `You can't suspend a user who has a higher or equal level to your own` / `... higher level than your own` (no server check); `%s is already suspended`; duration with unit d/h/m/s (an unknown suffix gives atoi seconds); `Invalid duration!`; `-l` needs 6 words else Usage; `Invalid suspend level must be OPER, ADMIN, SMT or CODER`; `You can't suspend at a level higher than your own!`; `%s has been suspended` / `Error while suspending %s`. The default suspend level is OPER. | cmd_opers.rs `suspend`. Durations via `parse_duration` (also `w`, compounds, cap 3650 days). No `-l` stores no level. | `suspend_blocks_and_unsuspend_restores`, `suspend_refusals_and_levels` | same, with M34 (duration grammar, default level) |
| UNSUSPENDCommand.cc:41-101 | Usage when fewer than 1 argument; `%s isn't on my access list`; the level checks (`...higher or equal access level than you.`, `...higher level than you.`); `The suspend level is set to a higher level than yours`; `%s is not suspended`; `%s has been unsuspended` / `Error while unsuspending %s`. | cmd_opers.rs `unsuspend` | `suspend_refusals_and_levels`, `suspend_blocks_and_unsuspend_restores` | same |
| cc.cc:3309-3347 | Expiry: `[Refresh Suspend] - %d expired`. | cmd_opers.rs `expire_suspensions` | `expire_suspensions_clears_only_expired_ones` | same |
| COMMANDSCommand.cc:41-43 | Usage when fewer than 2 arguments. | cmd_commands.rs | `commands_errors` | same |
| :45-56 | `Command name can't be more than 128 characters.` (tests the option word `st[1]`, a GNUWorld bug); `Can't find command name '%s'`. | `Can't find command name '{name}'`; no length check | `commands_errors` | same (length check gone, M18) |
| :58-86 | `-ds`: `Command has been disabled` / `Error while disabling command`. `-en`: `Command has been enabled` / `Error while enabling command`. | same texts. New refusals: `The HELP command can't be disabled`, `The COMMANDS command can't be disabled`. | `commands_disable_and_enable`, `commands_refuses_disabling_help_and_commands` | mismatch (M18): extra, not in GNUWorld |
| :87-135 | `-no`/`-nl`: `-no must get a on/off option`, `needop has been enabled|disabled`, `error while setting need op`, `error while removing need op`, `unknown option for -no must be on/off`; the same pattern for `-nl` (`no log`). | same texts. New refusal for `-nl` on COMMANDS: `The COMMANDS command must always be logged`. | `commands_need_op`, `commands_no_log_skips_the_audit` | mismatch (M18) for the extra refusal |
| :138-158 `-na` | `-na must get a new command name`; `Command name can't be more than 128 characters`; `the command is already called like that`; `command name has been changed` / `error while changing command name`. | same texts. A new name must be 1-32 letters/digits (`Command name must be 1 to 32 letters or digits`); a clash gives `There is already a command called X`. | `commands_rename` | mismatch (M18): extra rules |
| :159-186 `-ml` | `-ml must get a new min level`; `Unknown level, must be CODER,SMT,ADMIN,OPER or UHS`; `command min level has been changed` / `error while changing command min level`. | same texts. New refusal `The HELP command's min level can't be changed`. | `commands_min_level` | mismatch (M18): extra |
| :188-190 | `Unknown option for commands, must be -en,-ds,-no,-nl`, checked after the command lookup. | `...-en,-ds,-no,-nl,-na,-ml`, checked before the lookup. | `commands_disable_and_enable` (asserts the new text) | mismatch (M18) |
| LISTUSERSCommand.cc:42-97 | `-l` (case-sensitive), `-l option must get the level of the oper to show`, `invalid oper level %s, valid options are: coder/smt/admin/oper/uhs` (prints the next token; a bug), two per line `User: %s Level: %s`, `Finished listing %d users`. | cmd_opers.rs `listusers` | `listusers_lists_two_per_line` | same. `-l` is case-insensitive, and the invalid-level text prints the value given. |
| LISTHOSTSCommand.cc | LISTHOSTS. | not ported | none | deviation (host masks) |
| LOGIN/DEAUTH/LOGOUT/NEWPASS (cc.cc:328-367) | Auth commands. | not ported | none | deviation |
| cc.cc:1538-1636 `handleAC`/`OkAuthUser`; triggers cc.cc:1236-1240 `OnOper`, 1242 `OnAccount`, 1659-1661 `handleNewClient` (the burst included); `AuthUser`/`deAuthUser` 2108-2160 | SSO login, notices, `(%s) - %s - AUTHENTICATED (%s)` log, `REMOTE OPER (+o)` log. | auth.rs: the same triggers (`UserConnected` logged in, `AccountChange` to an account, `OperChange` to an operator, every client at `Ready`/`Resync`); the oper by account and account ID; SSO counts as on (not ported); only an IRC operator: the non-operator path through the oper's host masks (cc.cc:1553-1558, `UserGotMask`, with SSOOO) is not ported yet (todo: host masks, MODUSER `-ah`/`-dh`, LISTHOSTS, their import, and auto_op through `OkAuthUser`); `IsAuth` as a set of sessions, left on quit, kill, logout or account change, cleared at `LinkLost`, carried by a hot upgrade. `Authentication successful as %s! ` / `..., however you are currently suspended `, `The following clients are already authenticated as %s:`, `    %s (%s.*)`, `New authentification as you (%s) by %s`, the msgchan line, all by the oper's `use_notice` (`ccontrol::Notice`). The `REMOTE OPER (+o)` part is auto_op.rs's (ledger 2), logged once. Not ported: storing a missing account ID with its two notices (cc.cc:1561-1569; IDs are stored when an oper is made, never bound) and `Error in authentication as %s` (cc.cc:1591-1592; no custom data to miss). | `connecting_logged_in_as_an_irc_operator_authenticates`, `a_login_after_connecting_authenticates`, `a_non_operator_is_authenticated_once_opered`, `a_client_auto_op_opers_is_then_authenticated`, `a_second_client_is_told_of_the_first_and_the_first_of_it`, `a_suspended_oper_is_told_it_is_suspended`, `an_oper_without_use_notice_gets_privmsgs`, `an_account_id_mismatch_authenticates_nobody`, `a_session_is_told_once`, `ready_authenticates_everyone_and_again_after_link_lost`, `a_hot_upgrade_does_not_tell_again`, `the_runner_hands_the_set_over`, `quit_and_logout_leave_the_set` | same for IRC operators (2026-12-21); open: the host-mask path for non-operators (todo); not ported: the ID storing and the error branch as noted |

## 3. Servers and jupes

Port: `servers.rs`, `cmd_jupe.rs`.

| GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|
| ADDSERVERCommand.cc:39 | Usage when fewer than 1 argument. | servers.rs | `addserver_refusals` | same |
| :44-49 | `Server name can't be more than 63 characters in length.` | none | none | mismatch (M20) |
| :56-62 | A `*` in the name: `I can't find a linked server that matches %s`; otherwise any name is accepted. | only configured members: `Server '{p}' is not a member of the network`; wildcard miss `I can't find a server that matches {p}`; ambiguity `'{p}' matches several servers: ...`; `That is me, I don't track myself` | `addserver_refusals`, `addserver_tracks_a_member` | deviation (members only); the texts are new (M22) |
| :72-76, :79-80, :101-104 | `Server '%s' is already in my database!`; `-nr`; `Server '%s' has been added successfully\n` / `Database error while adding server '%s'\n` (the newline is in the original). | same texts without the newline | `addserver_tracks_a_member`, `addserver_refusals`; the DB error is not tested | same |
| :70 | Log `ADDSERVER %s` (the resolved name). | generic line (the typed word) | n/a | M8 |
| REMSERVERCommand.cc:39 | Usage; length text `Server name can't be longer than %d characters`; `Server %s is not in my database!`; `There are %d users added to that server, please remove them first`; `Database error, unable to remove the server.`; log `Removing server '%s' from the database at the request of %s`; `Server \002%s\002 has been successfully removed`; `Database error while removing server \002%s\002`. | servers.rs: the same texts. No length check, no `Removing server ...` log. | `remserver_removes_a_server`, `remserver_is_refused_while_opers_belong_to_it` | mismatch (M9/M20) |
| LEARNNETCommand.cc:46-51, 96-100 | Logs `LEARNNET `, `Learning network status at the request of: %s`, `Error while learning server: %s`, `Finished learning the network. Learned a total of %d servers`; the notice is the same last line. | `Finished learning the network. Learned a total of {n} servers` as both notice and log | `learnnet_adds_the_linked_members` | mismatch (M9): the request log line is missing; learning is by network config (deviation) |
| CHECKNETCommand.cc:42 | `Checking network status as at %ld` (unix time). | same | `checknet_lists_the_missing_servers` | same |
| :55-80 | One line per missing server: `Server \002NAME\002 Is missing, Last split: [ts] <ago> ago, Split Reason:<reason> Last connected: [ts] <ago> ago` (`unknown` when 0). | `Server \002NAME\002 is missing, last split <ago> ago` or `last split unknown` | `checknet_lists_the_missing_servers` | mismatch (M22): lower-case `is`, no timestamps, no split reason, no last-connected |
| :125-126 | `Finished checking the status of the network.`, `Found a total of %d missing servers`. | same | same | same |
| cc.cc:1107-1130 | Unknown server joined: log `Unknown server just connected: %s via %s`. | `Unknown server just connected: {name}` | `link_events_update_the_table_and_report` | mismatch (M22), documented in the port (the mesh has no uplink to name) |
| cc.cc:1137-1160 | A split is not logged (only the DB row is updated). | extra log `{name} split from the network` for tracked servers with reports on | `link_events_update_the_table_and_report` | mismatch (M22), extra |
| cc.cc:4203-4241 | LIST servers: `%3s (%4d) Name: %s Version: %s (<lag>)`, with `\002*MISSING*\002`. | `Name: {n} Role: {r} Users: {u} (linked)`; ends with `End of server list` | `list_servers_merges_tracked_and_members` | deviation (no lag/version); the text differs (M22) |
| JUPECommand.cc:46 | Usage (returns false) when fewer than 2 arguments. | cmd_jupe.rs | `jupe_refusals` | same |
| :48-65 | Length over 63: `Bogus server name`; log `JUPE %s` before the wildcard check; `*` gives `Sorry, but you must give a full server name when juping!`; no `.` gives `Bogus server name`. | `check_name` also rejects characters other than alnum . - _ with `Bogus server name`, and `?` with the wildcard text | `server_names`, `jupe_refusals` | same, stricter |
| :67-76 | If the server is linked: `%s is currently linked to the network, it will be automatically squit.` and the jupe proceeds. | `{} is a member of the network, the network does not jupe its members` (refuses) | `jupe_refusals` | deviation (members cannot be juped); the text differs |
| :77-80 | The uplink: `What are you trying to do? kill me?`, log `%s just tried to jupe my uplink!`. | the same texts, tested against the module's own member name | `jupe_refusals` | same |
| :82 | Log `%s is asking me to jupe %s because: %s`. | same | `jupe_sets_a_seven_day_jupe_and_logs_it` | same |
| :92 | A fake server stays until detached. | seven-day network jupe | same | deviation (core API) |
| — | — | extra `{server} is already juped` | `jupe_refusals` | mismatch (M30): extra, minor |
| UNJUPECommand.cc:42-73 | Usage; `Bogus server name`; wildcard text; `Sorry, but i can't find that server!`; `Sorry, but the server is not juped!`; silent on success. | same | `unjupe_refusals`, `unjupe_removes_an_active_jupe` | same |

## 4. Misc commands

| GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|
| HELPCommand.cc:44-90 | Banner `--- Help Menu for <nick> --- (Showing commands which are available for you)`; the commands the oper has the right to, as text lines wrapped when longer than 80 characters (disabled commands are not hidden); `End of command list`; unknown command `Command not found`; a command with no DB help `Couldn't find help for %s`; `$BOT$` replaced. | commands.rs `help_reply`: same banner and end line; commands in 6 columns, sorted, disabled commands left out; both failures give `There is no help for X` | `help_lists_only_allowed_commands`, `help_for_a_command`, `lookup_is_case_insensitive_and_replaces_bot`, `subtopics` | mismatch (M14) |
| ANNOUNCECommand.cc:42-46 | Log `ANNOUNCE %s`, written before the Usage check; Usage when no text. | cmd_misc.rs `announce` | `announce_uses_a_temporary_user_and_falls_back` | same |
| cc.cc:4996-5030 | Temporary client A (ident `announce`, host = bot host, real name `Announcement Service.`), global notice, quit `Did what I had to do! (At <nick>'s request)`. Nick in use: log `Nick %s is already in use for ANNOUNCE. Will use my own` (and the oper is noticed unless GetLogs is on); attach failure: `Error attaching announce client. Using my own nick for the announce.` | temp user with the pseudo-user's ident/host/realname, quit `Announcement sent`; fallback text `Nick {n} is not available for ANNOUNCE ({why}); sending it as {nick}`, always sent to the oper and logged | `announce_uses_a_temporary_user_and_falls_back`, `announce_falls_back_when_the_nick_is_not_allowed_or_in_use`, `a_failed_temporary_user_is_logged` | deviation (A); the texts and identity differ (M17) |
| SAYCommand.cc:39-69 | Usage (SAY and DO, fewer than 3 arguments); log of the whole line; `First argument must be -s for server, or -b for bot`; `Sorry, but i can't find channel %s`; `Sorry, but i can't find nick: %s`; SAY sends the text raw, DO as a CTCP ACTION. | cmd_misc.rs `say`: same texts. The text is sanitised (control characters become spaces); `-b` before the pseudo-user is up gives `I am not on the network yet`; failures: `SAY failed: the network refused it (...)`. | `say_from_the_server_or_the_pseudo_user`, `do_sends_a_ctcp_action`, `say_refusals` | same, hardened (M25) |
| SHUTDOWNCommand.cc:36-42 | Usage; log `SHUTDOWN %s`; `server->Shutdown(reason)`. | cmd_misc.rs `shutdown`: first replies `Shutting down: {reason}`; without core control `This instance may not shut the daemon down` | `shutdown_needs_core_control` | mismatch (M26): extra lines |
| MAXUSERSCommand.cc:36-38 | `Current number of users is: %d`, `Maximum number of users ever recorded is: %d`, `Recorded on <asctime> (<ago> ago)`. | status.rs `maxusers_lines`: same first two lines, third `Recorded on <UTC time> (<ago> ago)`; no record: `No maximum number of users has been recorded yet` | `maxusers_lines_with_and_without_a_record`, `maxusers_and_status_through_dispatch` | same, apart from the time format (M27) |
| STATUSCommand.cc; cc.cc:4466-4481 | `CControl version %s.%s [%s]`, `Service Uptime: %s`, `Monitoring %d different clones hosts`, glines waiting in the queue, allocated structures, `Total of %d users in the map`, `(Gline Burst) - GBCount: %d , GBInterval: %d`, `  (%s between announcements per block)`, `Save gline is: %s`, `Currently Bursting: %s`; log `STATUS`. | status.rs `status_lines`: 6 different lines (`Service uptime:`, users, counts, `(Gline Burst) - GBCount: {}, GBInterval: {}`, audit, core state) | `status_lines_show_the_facts`, `maxusers_and_status_through_dispatch` | mismatch (M27): different content and wording |
| LASTCOMCommand.cc:48-100 | `LASTCOM [n] [days]`: default 20, no cap; more than 365 days: `You can't see the log for more than a year ago`; `Listing last %d messages from day %d`; per entry `[ %s - %s ] %s` (time, oper and host, command); `End of debug log`; log `LASTCOM`. Without days: newest query reversed (oldest shown first). With days: oldest first in the query, shown newest first. | status.rs: cap 100; new refusals `The number of lines must be a number from 1 to 100` and `The number of days must be a number from 0 to 365`; `[time] (account) actor: command args`; `End of command log`; audit-log failure texts | `lastcom_lines_oldest_first`, `lastcom_days_start_the_list_that_many_days_back`, `lastcom_error_texts`, `lastcom_counts_and_days`, `lastcom_without_an_audit_log` | deviation (shared audit log); the line and footer texts and the new limits are mismatches (M12) |
| USERINFOCommand.cc:45-200 | See M15 below. | lookup.rs `userinfo_lines` | `userinfo_of_a_logged_in_oper`, `userinfo_of_a_suspended_oper_with_rights_and_commands`, `userinfo_matches_the_server_too`, `userinfo_hides_the_email_below_admin`, `userinfo_with_a_wildcard_shows_at_most_15_opers` | mismatch (M15) |
| WHOISCommand.cc:40-193 | See M28. | lookup.rs `whois_lines` | `whois_shows_everything`, `whois_of_a_plain_user_and_a_service`, `whois_of_an_unknown_nick`, `whois_hydra_and_unknown_server`, `whois_without_a_readable_fingerprint`, `whois_shows_the_fingerprint_only_with_the_scope`, `whois_shows_numerics_of_p10_users_only` | mismatch (M28), texts; deviations: oper class, numerics for P10 users only (user, 2026-12-26) |
| CHANINFOCommand.cc:44-107 | See M28. | lookup.rs `chaninfo_lines` | `chaninfo_*` | mismatch (M28), texts |
| SCANCommand.cc:46-200 | `-h` is the real host, `-fh` the visible host, `-n` takes one word. | lookup.rs `scan_lines`: `-h` and `-fh` over the one host the state has; `-n` takes the rest of the line; extra `Invalid host mask X` | `scan_option_errors`, `scan_by_host_ip_and_realname`, `scan_shows_at_most_15_and_reports_idents`, `scan_by_realname_takes_the_rest_of_the_line` | same for every reply text (`-h must get a host to scan for`, `You can't specify more than one scanning option`, `SCAN command can only get -h <host>, -fh <host> or -n <real name>`, `You didn't specify a search type (-h/-fh/-n) - please try again`, `There were %d users matching this search[, only 15 will be shown]`, `Ident report: %d unidented clients, %d unique idents`); deviations noted in M28 |
| LISTCommand.cc:56-280 | LIST subcommands and replies. | list.rs | `list_channels_errors`, `list_channels_matches`, `list_channels_shows_15`, `list_through_dispatch`, `list_channels_key_needs_a_coder` | mismatch (M16) |
| TRANSLATECommand.cc:40-70 | `TRANSLATE <numeric>`: `Unable to find numeric %s`, `%s is %s on server %s` (and the `(%s)` variant for +x and +r). | none; the table test asserts it is absent | `table_lists_every_ported_command_once` | missing (M13) |
| cc.cc:228 etc. | REHASH. | not in GNUWorld's command table and not in the port (the port's docs claim it) | none | n/a |
| CONFIGCommand.cc:41-190 | `-CClonesTime`, `-CClonesGTime`, `-IClones`, `-GBCount`, `-GBInterval`, `-GTime`, `-SGline`; texts as listed; unknown option `Sorry, i am not familiar with option %s`. | cmd_limits/config.rs | none in my area | see M32 |

## 5. Oper channels and message channels

| GNUWorld | Behaviour | RustWorld | Test | Status |
|---|---|---|---|---|
| cc.cc:673-684 | Burst join of the oper channels (`operchan`, plus `limitschan` and `msgchan` appended automatically) with `operchanmodes` (`+isn`). | config.rs; the manifest presence (`join.op`, modes) | `oper_channels_are_burst_joined_opped_with_the_oper_channel_modes`, `the_oper_channels_are_the_channels_the_log_and_the_limits_channel` | same. The port requires `msgchan` and `limitschan` to be in `channels` (`msgchan_must_be_in_channels`); GNUWorld adds them (M23). |
| cc.cc:1496-1528 | Non-opers are kicked from an oper channel only inside `addOperChan` (ADDOPERCHAN is commented out in the table, cc.cc:295-318); opers and +k are spared; reason `operchanreason` (example: `This is now an IRC Operator only channel`). A joining non-oper is not kicked. | operchan.rs: kicks any user who joins an oper channel, and everyone on `Ready`/`Resync`/pseudo-user arrival; spares IRC operators, +k and this member's own users; fixed reason; sets `+n` and `+s` when missing | `only_irc_operators_services_and_the_pseudo_user_may_join`, `the_pseudo_user_landing_secures_the_channel_and_clears_it_of_non_operators`, `pool_users_of_this_member_are_kicked`, `nobody_is_kicked_while_this_member_is_unknown` | deviation (agreed kicks), but beyond GNUWorld (M23) |
| cc.cc:150 | `operchanreason` is configurable. | `KICK_REASON` constant | none | mismatch (M24), trivial |
| cc.cc:2639-2666 | `MsgChanLog`: a NOTICE of the raw text to msgchan, copied to every authed oper with GetLogs. | core log channel: the line is `[LEVEL] module::ccontrol: <text>`, truncated, rate limited (default 5 lines per 2 s, burst 10) and level filtered. `copy_log` sends the raw text to opers with get_logs, skipping suspended opers. | `logged_lines_are_copied_to_opers_with_get_logs` | mismatch (M8) |
| cc.cc:2623-2637 | `MsgChanLimits` to limitschan. | log target `...::limits` | other reviewer | out of scope |

## Mismatches, ranked

**Behaviour and security**

- **M3 (Important). ADDUSER does not intersect the new oper's rights with the adder's.**
  - GNUWorld: ADDUSERCommand.cc:115 `NewAccess &= tOper->getAccess()`.
  - Port: cmd_opers.rs `adduser` gives the full level default.
  - Effect: an ADMIN whose own right has been removed can create an oper that holds it (privilege widening). The saccess mask is not cut in GNUWorld either, so only half of the original rule exists.
  - Untested.
- **M4 (Important). The rights model differs.**
  - GNUWorld: rights are bitmasks captured at creation, and `MODUSER -uf` changes only the type, so the access bits stay until `-ua` (MODUSERCommand.cc:403-437, 386-401). Some commands share bits: LIST/LISTUSERS (cc.cc:405-411, 481-484), SAY/DO (cc.cc:535-540), TOPIC/CLEARCHAN (cc.cc:270, 413), REOP/TRANSLATE (cc.cc:275, 541), GCHAN/REMGCHAN (other reviewer). ADDCOMMAND/REMCOMMAND on one changes the other.
  - Port: rights derive from the current level plus per-oper overrides (access.rs `has_right`). A level change applies at once. Only LASTCOMM shares a right.
  - Effect: promotion grants rights immediately and demotion revokes them immediately; neither happens in GNUWorld without `-ua`. Granting LIST does not grant LISTUSERS here.
  - The comment in access.rs saying LISTUSERS is checked against the access mask is wrong; it is checked against saccess and shares LIST's bit.
  - Tests cover only LASTCOMM.
- **M1 (Low-Important). Silence for non-opers.**
  - GNUWorld: a non-oper who sends an unknown command gets `Unknown command` and no flood points (cc.cc:773-779).
  - Port: an unknown command from a non-oper is ignored and charged (access.rs `Gate::check`, `_ => Ignore{flood:!irc_operator}`). It also charges empty text.
  - Effect: the bot's existence is no longer revealed, but messages that GNUWorld would only answer can now get the sender ignored for 15 minutes.
  - Untested for a non-oper with an unknown word.
- **M2 (Low). Refusals sent to the wrong audience.** The port sends `You don't have access...`, `Sorry, you are suspended` and `Sorry, this command is currently disabled` to a non-IRC-op oper (HELP and ANNOUNCE only). GNUWorld sends them only when the sender is +o (cc.cc:817-827), and it sends the suspension text only to +k opers (cc.cc:828, an inverted condition, so ordinary opers get silence). No test covers the non-IRC-op case.
- **M5 (Low-Medium). MODUSER is all-or-nothing.**
  - GNUWorld applies options one by one. These errors do not stop the line: bad `-autoop` value, bad `-op` value, `-op` by an ADMIN, `-ua` refusal, bad or refused `-uf` (MODUSERCommand.cc:275-280, 365-367, 380-384, 388-392, 418-433).
  - Port: the first refusal drops the whole line, with only the refusal as reply (cmd_opers.rs `moduser`).
  - The e-mail failure text is also generic.
  - `moduser_is_all_or_nothing` asserts the design.
- **M6 (Low).** `MODUSER <account>` with no options is silent in GNUWorld (MODUSERCommand.cc:87 loop) and gives Usage in the port.
- **M7 (Low).** `MODUSER -op on` by an ADMIN for an oper it manages is allowed in the port (`moduser_admin_may_turn_needop_on`). GNUWorld refuses every ADMIN with `Sorry, the needop flag is required.` (MODUSERCommand.cc:362-367).
- **M11 (Low-Medium). Flood ignores.**
  - GNUWorld sends `Silence` to the server (cc.cc:4059), so ignored senders never reach the bot, and the mask is accidentally `*!*user@nick!user@host`.
  - Port: module-internal, mask `*!*ident@host`, so every client of the same ident@host is ignored. Opers are exempt. The bot still receives the traffic.
  - There is no oper notice `I don't think I like you anymore, consider yourself ignored!` (cc.cc:4055).
- **M16 (Low-Medium).** `LIST channels key` is CODER-only in the port (`You must be a CODER to list channel keys`); GNUWorld lets every level search (LISTCommand.cc:84-100). `LIST suspended` gives `Unknown list type - see HELP` instead of GNUWorld's silent no-op (LISTCommand.cc:60-62). The `modes` search shows 16 entries in GNUWorld (`count < 16`, a bug) and 15 in the port.
- **M15 (Low-Medium). USERINFO.**
  - The port hides the e-mail below ADMIN (GNUWorld prints `Level: %s   E-mail: %s` to every viewer, USERINFOCommand.cc:154).
  - The port caps a wildcard pattern at 15 opers with `N more opers not shown` (GNUWorld has no cap).
  - The suspension `Level:` line is missing when no `-l` was given (GNUWorld stores OPER and prints it).
  - The flags line is `User Flags: GetLogs  NeedOp  AutoOp  UseNotice` (GNUWorld: `GetLogs ... NeedOp ... GetLag ...` then a separate `Single Sign On ... AutoOp` line).
  - `-cl` leaves out disabled commands; it has no `Password last changed` line. The port adds a `Rights:` line.
- **M18 (Low). COMMANDS.**
  - Texts: `Unknown option for commands, must be -en,-ds,-no,-nl,-na,-ml` (GNUWorld lists four options, and checks after the command lookup).
  - Extra refusals: HELP/COMMANDS cannot be disabled, COMMANDS cannot get `-nl`, HELP's min level is fixed, `-na` names are 1-32 alphanumerics with a clash check (GNUWorld: up to 128 characters, no clash check).
  - Rename: the port answers to the new name only. GNUWorld never re-keys the table (cc.cc:637-651): in a session both names work, and after a restart the real name works and the new one does not. The port's docs say "as GNUWorld" but only the in-session intent matches.
- **M10 (Low). CTCP.** The port answers PING and VERSION only. GNUWorld also answers GENDER, SEX, POLICE and `Error Aren't we missing something?` (cc.cc:1021-1046), and matches case-sensitively. The VERSION text is ` CControl version 2.B1 release date: 11th December, 2013`; the port says `RustWorld ccontrol <crate version>`.
- **M12 (Low). LASTCOM.** The line is `[ %s - %s ] %s` in GNUWorld (LASTCOMCommand.cc:90) and `[time] (account) actor: command args` in the port. The footer is `End of debug log` versus `End of command log`. The port caps at 100 lines and refuses 0 and non-numbers with new texts. The data source is the agreed audit-log deviation.
- **M13 (Low). TRANSLATE is not ported.** It is not on the agreed list. The importer docs list it as "commands RustWorld does not have".
- **M14 (Low). HELP.** `Command not found` and `Couldn't find help for %s` both become `There is no help for X`. The listing is 6 sorted columns instead of unsorted 80-column lines, and it hides disabled commands.
- **M17 (Low). ANNOUNCE.** The fallback and attach-failure texts differ (see section 4). The temporary client's ident, realname and quit text differ from GNUWorld's (`announce`, `Announcement Service.`, `Did what I had to do! (At <nick>'s request)`). The oper is always replied to (GNUWorld notices only when GetLogs is off).
- **M19 (Low). REMUSER.** The first refusal has a single space where GNUWorld has two (`equal  access`). The deauth lines `Deauthenticated the following online clients:`, `    %s` and the notice to the removed oper `You have been removed from my access list, and have been deauthenticated.` are missing.
- **M20 (Low). Length and name checks missing or different.**
  - ADDUSER says 64 where GNUWorld says 32 (ADDUSERCommand.cc:52).
  - Missing: MODUSER `Oper name can't be more than 64 characters` (:49); ADDCOMMAND `Oper name can't be more than 64 characters in length.` (:121) and `Command name can't be more than 128 characters in length.` (:136); REMCOMMAND `Oper name can't be more than 64 characters` (:55) and `Command name can't be more than 128 characters`; ADDSERVER `Server name can't be more than 63 characters in length.` (ADDSERVERCommand.cc:46); REMSERVER `Server name can't be longer than 63 characters` (:53); MODUSER `-s` `Server name can't be more than 128 characters` (:132-...); COMMANDS `Command name can't be more than 128 characters.` (:47).
- **M21 (Low). Server lookup texts.** ADDUSER appends `(add it with ADDSERVER or LEARNNET)` to `I can't find a server that matches '%s' in the database`. MODUSER `-s` uses that ADDUSER wording instead of `I can't see a server in the database that matches %s` (MODUSERCommand.cc:341). `%s already is associated with %s` is GNUWorld's server-twice bug; the port prints account and server.
- **M22 (Low). Servers.**
  - CHECKNET line (see section 3), ADDSERVER and LIST servers texts.
  - `Unknown server just connected` without `via`.
  - The extra `{name} split from the network` log, which GNUWorld does not have.
- **M23 (Low). Oper channels.**
  - The port kicks on every join, on Ready/Resync and when the pseudo-user arrives. GNUWorld kicks only in `addOperChan` (cc.cc:1496-1528), which no registered command reaches, so GNUWorld never kicks on join.
  - The port forces `+n` and `+s` even if `oper_channel_modes` omits them.
  - `msgchan` and `limitschan` must be listed in `channels` (GNUWorld appends them, cc.cc:196-210).
- **M24 (Low).** `operchanreason` is fixed to the example's text.
- **M25 (Low).** SAY/DO text is sanitised and an action failure is reported (`SAY failed: the network refused it (...)`).
- **M26 (Low).** SHUTDOWN adds `Shutting down: {reason}` and the refusal `This instance may not shut the daemon down`.
- **M27 (Low). Text formats.**
  - MAXUSERS/LISTIGNORES time format (UTC date versus asctime).
  - STATUS has different lines (section 4).
  - CHANINFO `Created at time: %d (%s ago)` has no unix number in the port, and `Topic set ... [ts]` is a date in the port.
- **M28 (Low). WHOIS/CHANINFO/SCAN texts.**
  - WHOIS lacks `%s has used its current nickname for ...`, `Numeric: ..., Server Numeric: ...`, the TLS `Fingerprint:` line, `%s is an IRCoperator` (the port prints `is an IRC operator (class X)`), the `* - Channel contains control codes` footer (control codes are stripped), and the real-host variant `(%s)`.
  - WHOIS adds the account ID to `%s is authed as [%s]` as ` (ID <id>)` when the network knows it (deviation, the user's request 2026-12-20; `whois_shows_everything`).
  - WHOIS adds the operator class to `%s is an IRCoperator` as ` (class <class>)` (deviation, the user's request 2026-12-26; `whois_shows_everything`).
  - WHOIS shows `Numeric: ..., Server Numeric: ... (%s)` only for a P10 user (with its P10 server's name); a mesh user's line is `UserModes: %s, Server: %s` (deviation, the user's request 2026-12-26; `whois_shows_numerics_of_p10_users_only`).
  - WHOIS adds `Realname:` and `Hydra:` lines; the connected line is `has been connected since ...` (GNUWorld: `has been connected for %s [since %ld]`).
  - CHANINFO caps members at 50 for CODERs and adds `Topic: (none)`.
  - SCAN's `-h` and `-fh` cannot be told apart (no hidden hosts in the state).
- **M29 (Low).** `copy_log` skips suspended opers; GNUWorld copies to every authed GetLogs oper (cc.cc:2648-2658).
- **M30 (Low).** JUPE adds `{server} is already juped`, and its linked-server text differs (a deviation).
- **M31 (Low).** The message-channel text and coverage (M8). Every command logs `<account> (<nick>) <COMMAND> <args>` at INFO instead of GNUWorld's per-command `MsgChanLog` lines (`ADDUSER %s %s`, `MODUSER %s`, `SUSPEND %s`, `REMUSER %s`, `ADDSERVER %s`, ...). The `-nl on` setting hides the line from msgchan as well as from the audit; in GNUWorld the in-command log lines stay.
- **M32 (Low). CONFIG** (shared with the other reviewer).
  - The port lacks `-CClonesTime` and `-IClones` (CONFIGCommand.cc:49-107).
  - `-GTime` writes the same setting as `-CClonesGTime` (the port documents it). GNUWorld has a separate `GTime` value.
  - `-GBCount` requires at least 1 and `-GBInterval` at least 1 s (GNUWorld allows 0 to 10).
  - Without arguments the port lists the settings; GNUWorld prints Usage when fewer than 2 options are given.
  - `-SGline` needs yes or no.
- **M33 (Low). Config keys.**
  - Gone: `abuse_mail`, `ccemail`, `sendmail`, `mail_report` (mailed daily report, not on the agreed list), `iauthTimeout`, `url_install_identd` (the port's unit test treats it as an unknown key), `max_threads`, `dbinterval`, `check_clones`.
  - Renamed: `Expired_interval` to `maintenance_interval`, `showCGIpsInLogs` to `show_changline_ips`, `glength` to `default_gline`, `AnnounceNick` to `announce_nick`, `operchan` to `channels`, `operchanmodes` to `oper_channel_modes`, `mode` to `umodes`.
  - SQL keys became `[core.database]`.
- **M34 (Low). SUSPEND.** The duration grammar is wider (`w`, compounds, 3650-day cap) and an unknown suffix such as `10x` is refused instead of read as 10 s. No `-l` stores no level where GNUWorld stores OPER, which changes nothing in UNSUSPEND but shows a missing `Level:` line in USERINFO (M15).
- **M35 (Low).** The docs and crate comments claim a REHASH command, but there is none in the table or in GNUWorld.

## Untested

None of these has an assertion I could find:

- **Gate:** an unknown command from a non-oper (M1), and the non-IRC-op oper receiving a disabled, no-access or suspended refusal (M2). `gate_*` covers the account and IRC-op paths only.
- **ADDUSER:** the `Error while adding the new oper.` store-failure path; the cut of new rights to the adder's rights (M3).
- **Rights:** per-command shared bits other than LASTCOMM (M4).
- **MODUSER:**
  - a bare `MODUSER <account>`;
  - `-s` length and not-found wording;
  - the update failure texts, except `-ua`;
  - continuing past a bad `-autoop` or `-op` value.
- **Servers:** ADDSERVER, REMSERVER and CHECKNET database-error texts (`Database error while ...`); the REMSERVER and LEARNNET log lines.
- **Flood and CTCP:** the CTCP flood log text; CTCP from an IRC operator with no oper record.
- **Misc commands:**
  - the LISTIGNORES text lines;
  - HELP when a command has no help;
  - the CHANINFO name-length refusal;
  - LIST `suspended`;
  - STATUS with the audit log unreadable;
  - the SHUTDOWN reply ordering.
- **Oper channels:** the `+ns` forcing when `oper_channel_modes` omits those modes; `operchanreason` configurability (not implemented).
- **Message channel:** the rate limit and truncation of msgchan lines under a burst of commands.

I did not update the agent memory, to keep this audit read-only.
## Decisions (user, 2026-12-19)

Kept as deviations:
- M1: ccontrol stays silent to non-opers for an unknown word and charges flood points. GNUWorld's source sends
  "Unknown command" to any non-+k client (ccontrol.cc:780-786, the guard commented out); the user chose silence.
- M4: rights follow the current level plus per-oper overrides. GNUWorld fixes bitmasks when the oper is added.
- M11: flood ignores are module-internal (GNUWorld sent SILENCE to the server).

Match GNUWorld:
- M3: ADDUSER cuts the new oper's rights to the adder's own (ADDUSERCommand.cc:115).
- M4, in part: GNUWorld's shared rights (LIST/LISTUSERS, SAY/DO, TOPIC/CLEARCHAN, GCHAN/REMGCHAN; REOP/TRANSLATE
  when TRANSLATE is ported).
- M23: no kicks of non-opers joining an oper channel (GNUWorld's addOperChan path is commented out,
  ccontrol.cc:290-300); no forced +ns beyond oper_channel_modes; msgchan and limitschan appended to the oper
  channels as GNUWorld does.
- M24: operchanreason configurable.
- Every other mismatch: GNUWorld's behaviour and texts, including MODUSER applying options one by one, CTCP answers,
  LASTCOM line format, HELP, USERINFO, LIST, COMMANDS, ANNOUNCE, REMUSER deauth lines, length checks, server texts,
  WHOIS, CHANINFO and SCAN texts, the message-channel lines per command, CONFIG and SUSPEND.

Gone:
- mail_report, ccemail, sendmail, abuse_mail, iauthTimeout, max_threads, dbinterval and check_clones (no mail and no
  iauth in RustWorld).
- TRANSLATE is to be ported, being a GNUWorld command.
- M35: the REHASH claim is removed from the docs.

## Resolution (builder, 2026-12-19)

Each row's final status. Line numbers checked against the source: the gate is ccontrol.cc:743-869 (the audit's
773-867 are off by about 8), CTCP is ccontrol.cc:1007-1046, BurstChannels 671-681, the msgchan/limitschan append
196-211. Port files are under `crates/mod-ccontrol/src`.

| # | Status | RustWorld | Tests |
|---|---|---|---|
| M1 | deviation (user): silence and flood points for non-opers. An empty line is no longer charged (ccontrol.cc:755-758). | access.rs `Gate::check` | `gate_refusals_reach_only_whom_gnuworld_tells` |
| M2 | fixed: `You must be oper'd` not to +k; no-access and disabled only to non-+k IRC operators; `Sorry, you are suspended` only to a non-+k IRC operator (GNUWorld's inverted condition fixed as a bug, by the user's decision); a +k sender is never answered. | access.rs `Gate::check` | `gate_refusals_reach_only_whom_gnuworld_tells`, `gate_refuses_suspended_opers_until_the_suspension_ends`, `gate_refuses_without_the_right`, security `a_suspended_oper_is_refused_everything` |
| M3 | fixed: ADDUSER denies the new oper every access-mask right its adder lacks (saccess rights not cut). | cmd_opers.rs `adduser`, `ACCESS_MASK_RIGHTS` | `adduser_cuts_the_new_opers_rights_to_the_adders` |
| M4 | deviation (user) for the level model; fixed: GNUWorld's shared bits (LISTUSERS/LIST, DO/SAY, REMGCHAN/GCHAN, TOPIC/CLEARCHAN, REOP/TRANSLATE, LASTCOMM/LASTCOM). | access.rs `SHARED_RIGHTS`, import/rights.rs `RIGHT_BITS` | `shared_rights_move_together`, `every_right_has_a_bit`, `masks_differing_from_the_level_become_overrides` |
| M5, M6, M7 | fixed: MODUSER applies options one by one with GNUWorld's replies and aborts; `MODUSER <account>` alone is silent; `-op` below SMT is refused and skipped; `-no` typo kept. | cmd_opers.rs `moduser` | `moduser_applies_options_one_by_one`, `moduser_needop_is_smt_only`, `moduser_ua_failure_leaves_the_level`, `moduser_applies_several_options` |
| M8/M31 | fixed: per-command msgchan lines (GNUWorld's `MsgChanLog` texts, at GNUWorld's points); the generic line is gone; the audit stays GNUWorld's command log. The core's log-channel prefix and rate limit are the core's (not this module's). | commands.rs `chan_log`, each handler | `a_command_is_audited_logged_and_run`, `commands_no_log_skips_the_audit`, `refusals_are_not_audited_but_usage_errors_are`, per-command tests |
| M9 | fixed: `[FLOOD MESSAGE: %s has been ignored` for a message, `[FLOOD MESSAGE]: %s has been ignored` for a CTCP; REMSERVER and LEARNNET log lines added. | flood.rs, servers.rs | `a_flooding_sender_is_ignored_silently` |
| M10 | fixed: PING/GENDER/SEX/POLICE/VERSION/empty CTCP, case-sensitive; VERSION is `RustWorld CControl <version>` (GNUWorld's form, naming RustWorld). An IRC operator without an oper record gets no answer (account deviation). | access.rs `ctcp_reply` | `gate_answers_ctcps_as_gnuworld` |
| M11 | deviation (user). | flood.rs | existing |
| M12 | fixed: `[ <asctime> - <oper> (<nick!user@host>) ] <line>`, `End of debug log`, atoi counts, no cap, `LASTCOM` msgchan line. | cmd_info/status.rs | `lastcom_lines_oldest_first`, `lastcom_counts_and_days`, `lastcom_days_start_the_list_that_many_days_back` |
| M13 | fixed: TRANSLATE ported (numnicks with a P10 border; `+x +r` real-host variant impossible: no real hosts in the state). | cmd_info/translate.rs, help.rs | `translate_names_the_user_of_a_numeric`, `translate_of_an_unknown_numeric` |
| M14 | fixed: banner always, `Command not found`, `Couldn't find help for <word>`, GNUWorld's 80-column list in map order, disabled commands listed. Topic bodies stay the port's adaptation (account wording); TRANSLATE's added verbatim. | commands.rs `help_reply` | `help_lists_only_allowed_commands`, `help_for_a_command` |
| M15 | fixed: e-mail to every level, no cap, OPER suspend level by default, asctime, flags line without the unported GetLag/SSO. | cmd_info/lookup.rs `userinfo_lines` | `userinfo_of_a_logged_in_oper`, `userinfo_shows_the_email_to_every_level`, `userinfo_with_a_wildcard_shows_every_oper` |
| M16 | fixed: key search for every level, `LIST suspended` silent, modes search shows 16, nomode list uncapped. | cmd_info/list.rs | `list_channels_key_is_for_every_level`, `list_channels_shows_15_or_16_for_modes`, `list_through_dispatch` |
| M17 | fixed: GNUWorld's ident/realname/quit, `Nick %s is already in use for ANNOUNCE. Will use my own`, `Error attaching announce client...`, told only without GetLogs; `ANNOUNCE` logged before the usage. | cmd_misc.rs `announce`, commands.rs | `announce_uses_a_temporary_user_and_falls_back`, `announce_falls_back_when_the_nick_is_not_allowed_or_in_use` |
| M18 | fixed: GNUWorld's option text and order, no extra refusals, names up to 128; renamed commands answer to both names (GNUWorld's in-session map). Not copied: after a GNUWorld restart only the canonical name answers (a GNUWorld bug). An alias equal to another alias is refused by the table's unique key ("error while changing command name"). | cmd_commands.rs, access.rs `resolve_for_message` | `commands_rename`, `commands_disables_any_command`, `commands_errors`, `gate_follows_renamed_commands` |
| M19 | fixed: two spaces; deauth lines and the notice to the removed oper's clients. | access.rs, cmd_opers.rs `remuser` | `remuser_removes_access_at_once`, `remuser_refusals` |
| M20 | fixed: ADDUSER 32, MODUSER 64, ADDCOMMAND/REMCOMMAND 64/128, ADDSERVER/REMSERVER 63, MODUSER `-s`, COMMANDS option word. | cmd_opers.rs, servers.rs, cmd_commands.rs | `adduser_refusals`, `moduser_applies_options_one_by_one`, `addserver_refusals`, `commands_errors` |
| M21 | fixed: `expandDbServer` takes the first match; GNUWorld's not-found texts; `%s already is associated with %s` prints the server twice. | cmd_opers.rs `pick_server` | `adduser_takes_a_server_from_smt_up`, `moduser_applies_several_options` |
| M22 | fixed where the mesh allows: CHECKNET line, no split log, LIST servers format, ADDSERVER mask texts. Gaps: no uplink in `Unknown server just connected`, no split reason, no version or lag (not ported). | servers.rs, cmd_info/list.rs | `checknet_lists_the_missing_servers`, `link_events_update_the_table_and_report`, `list_servers_merges_tracked_and_members` |
| M23, M24 | fixed: no kicks, no forced modes, msgchan/limitschan appended; `operchanreason` configurable (unused, as GNUWorld). | operchan.rs, config.rs, lib.rs | `the_log_and_limits_channels_are_appended_to_the_oper_channels`, `msgchan_is_added_to_the_channels`, `limitschan_is_added_to_the_channels` |
| M25 | fixed: SAY/DO text as GNUWorld assembles it (single spaces, unsanitised); network failures still reported. | cmd_misc.rs `say` | `say_from_the_server_or_the_pseudo_user` |
| M26 | fixed: no `Shutting down` reply; `SHUTDOWN <reason>` logged. The core-control refusal stays (RustWorld concept). | cmd_misc.rs | `shutdown_needs_core_control` |
| M27 | fixed: asctime (MAXUSERS, LISTIGNORES, USERINFO, LASTCOM), GNUWorld's STATUS lines (`Currently Bursting: NO`, version line `CControl version <major>.<minor> [RustWorld <version>]`), CHANINFO unix times. | gnutime.rs, cmd_info/status.rs | `asc_time_is_cs_asctime`, `status_lines_show_the_facts`, `maxusers_lines_with_and_without_a_record` |
| M28 | fixed where the state allows: WHOIS (typed nick, connected-for, account flag names, numerics, `IRCoperator`, control-code marking, 410 split, both footers), CHANINFO (no cap, empty topic), SCAN (`-n` one word, option rules, services not counted). TLS `   Fingerprint:` line in `compactToCanonical` form, read with `user.tls.fingerprint` (2026-12-26). Gaps: no real host or nick TS distinct from the connect time in the state; no fingerprint without the scope or below rules 2. Deviations (2026-12-26): the oper class, numerics for P10 users only (M28). | cmd_info/lookup.rs | `whois_shows_everything`, `whois_without_a_readable_fingerprint`, `whois_shows_the_fingerprint_only_with_the_scope`, `whois_shows_numerics_of_p10_users_only`, `whois_marks_channels_with_control_codes`, `chaninfo_*`, `scan_by_realname_takes_one_word` |
| M29 | fixed: suspended opers get the copies. | commands.rs `copy_log` | `logged_lines_are_copied_to_opers_with_get_logs` |
| M30 | fixed: no `already juped`; reason single-spaced; length before the msgchan line. Member refusal stays (deviation). | cmd_jupe.rs | `jupe_refusals`, `jupe_sets_a_seven_day_jupe_and_logs_it` |
| M32 | fixed: `-CClonesTime`, `-IClones`, `-GTime` (kept, no effect on the auto G-line), usage below two words, `-SGline` YES/anything. Deviation (core pacing): `-GBCount` and `-GBInterval` refuse 0. | cmd_limits/config.rs, store/settings.rs | `config_sets_settings_in_range`, `config_refuses_out_of_range_values`, `config_without_arguments_gives_the_usage` |
| M33 | gone keys as decided (already absent); renamed keys left as they are (no decision to rename back). | config.rs | — |
| M34 | duration grammar: deviation (ledger 2, M21); default suspend level OPER: fixed; reason single-spaced. | cmd_opers.rs `suspend` | `suspend_blocks_and_unsuspend_restores` |
| M35 | fixed: REHASH claims removed from docs and crate docs. | lib.rs, docs/mod/ccontrol.md | — |
| handleAC/OkAuthUser | fixed for IRC operators (2026-12-21): single sign-on ported, see the row in section 2; was a deviation. Todo: the non-operator path through host masks (not ported yet). | auth.rs, runner.rs (`save_state`) | the `auth::tests` named there |
| LISTUSERS | fixed: `-l` lower case only, the word after a level skipped, the bad-level text prints the next word. | cmd_opers.rs `listusers` | `listusers_lists_two_per_line` |

Open mismatches: none in ledger 1 beyond the gaps named under M22 and M28 (the network state has no such data).
