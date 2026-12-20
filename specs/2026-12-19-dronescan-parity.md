# Keeping mod.dronescan at parity with GNUWorld

Status: plan, 2026-12-19. Applies to every phase of specs/2026-12-18-mod-dronescan-plan.md, retroactively to phases
1–3.

## Why

Two parity misses reached `main`:

- mod.ccontrol shipped without GNUWorld's account-ID check.
- dronescan phase 2 gave GNUWorld's unlisted commands levels that GNUWorld never checks. That came from a survey's
  summary, not from the source.

Both came from trusting a summary, or a builder's reading, instead of the source line. The fix is a process in which
every behaviour is traced to a GNUWorld line, checked by someone other than the builder, and pinned by a test.

## 1. The parity ledger

`specs/dronescan-parity-ledger.md`: one row per GNUWorld behaviour, built from the source, not from memory. Columns:

| GNUWorld (file:line) | Behaviour | RustWorld (file) | Test | Status |
|---|---|---|---|---|

Status is one of:
- **same**: identical behaviour.
- **fixed**: a GNUWorld bug, fixed (with the bug named).
- **deviation**: a different behaviour, with the decision and who made it (the user, or the agreed plan).
- **gone**: not ported, by decision.
- **missing**: not yet ported, with the phase.
- **mismatch**: found different and not decided; a bug until resolved.

Rows cover, for each phase:
- **Commands:** each command, with its syntax, the access check as the code does it (not `levels.h`), every reply
  string word for word, and when it says nothing.
- **Events:** each event handler and what it reads and changes.
- **Timers:** each timer, with its interval and what it does.
- **Console:** each console line, with its format and level.
- **Network acts:** each act, with its source (server, bot or spy) and parameters.
- **Config:** each key, with its default (from the example conf) and the validation done.
- **Persistence:** each table and what is cached or reloaded.
- **Quirks:** uninitialised fields, integer parsing, ordering, unsigned arithmetic.

Rules:
- A claim "GNUWorld does X" in code, docs or a report must cite file:line. The person writing it reads that line.
- No row is **deviation** without a recorded decision. Deviations agreed so far:
  - access by account and account ID only;
  - no HELLO, QUOTE, RELOAD, FAKE, ANALYSE or `fakeOperLevel`;
  - MODUSER only below the caller;
  - periodic recalibration;
  - `fancy-regex`;
  - the lag exclusion dropped;
  - the user's decisions of 2026-12-20 (ledger "User decisions (2026-12-20)"): imported users without an account ID
    are pending, and the module adds each with the ID of a client logged in to the account or from the account
    lookup (the policy backend, then the channel service), or drops it when neither has one (I1, I9; `--account-id`
    kept as a manual override); SPAM EVENT, RULE and ACTION SET name with no value refused (P57); the spy kill
    backoff (Y16, Y44); the fixed GNUWorld bugs kept fixed (P13, P15a, P23, P36, P48, P63, Y12); `points_per`
    limited to CLIENT and IP (P26); the spam scores and repeat tracking carried across a hot upgrade (H4). A rule
    threshold of 0 or less stays as GNUWorld's (S21, P25: same, not a deviation).
  - the user's second round of 2026-12-20 (ledger "User decisions (2026-12-20, second round)"): SPAM names and values
    limited as GNUWorld's `varchar` columns limit them, a longer one refused with GNUWorld's failed-write reply and
    nothing changed (P54: same, aligned with GNUWorld; migration 0004); what SET changed, the join and nick counters
    and windows and the cross-channel tracker carried across a hot upgrade, bounded, in state format 2 with format 1
    still read (H7: new); agreed: SET case_sensitive applying at once (P16), CHAN ADD and SET refusing non-channel
    names (P58), the sweeps pausing while the link is down (Y19), the importer skipping and listing rows the schema
    cannot hold (I5), the phase 1-3 minor ones (the G-line ID counter not shared, missing config keys defaulting,
    extra config validation, exceptional channels by RFC 1459 casefold, the users cache always reloading), the
    orders RustWorld cannot reproduce (S15, S27), spent scores dropped (S17), `last_triggered_*` written off the task
    (S23), sanitising by character (S25), the repeat tracking caps (S46), a lost timer's action dropped (S47), no
    G-line without an address (S53), 400-byte line splits (S55, P53), padding by characters (P59), the spies'
    scheduling at `Ready` and their personal-quit return (Y5, Y15), the `+i` grant (Y36) and the port-only handling of
    refused joins, quits and introduces (Y39, Y43, Y45). No proposed deviation is open.
- A **mismatch** blocks the phase.

## 2. Per phase: build, then an independent audit

1. **Brief.** The builder's brief lists the ledger rows of the phase, each with its GNUWorld file:line.
2. **Build.** The builder fills in the RustWorld and Test columns.
3. **Audit.** A separate read-only reviewer, who never saw the builder's reasoning, gets only the GNUWorld files and the
   port. It walks the GNUWorld code of the phase line by line and fills in or corrects Status. It reports every
   mismatch with both file:line references.
4. **Verify.** I read the GNUWorld lines behind every mismatch and every new deviation before anything is merged. The
   user decides any deviation that is not in the agreed list.
5. **Merge.** Only with no mismatch left.

Phases 1–3 get the audit now, before phase 4 starts.

## 3. Tests that pin parity

- **Reply strings.** Each reply and console line is asserted word for word in a test, with a comment citing its
  GNUWorld file:line.
- **Golden tests from a transcription.** For the arithmetic:
  - drone scoring and the six tests (done in phase 2);
  - the join-flood G-line decision and its listing (phase 3);
  - spam scoring windows and rule thresholds (phase 4).

  A small Python transcription of the GNUWorld C++ produces the expected values. The transcription is kept in
  `tests/parity/` with its source references, so it can be rerun when GNUWorld changes.
- **Access table test.** One test lists every command with its level as GNUWorld's code checks it. It exists now, and
  is re-derived from the source in the audit.
- **Differential live tests (the strongest check).** Run GNUWorld's own mod.dronescan and RustWorld's on the same
  network: the dev network's gateway GNUWorld, or an irc-up stage with GNUWorld behind the P10 gateway. Then drive
  scripted scenarios and compare the two consoles and the network acts:
  - a clone channel of cloner users;
  - a join flood from one IP, with an oper and a logged-in user among the joiners;
  - a nick flood;
  - each command, by a user of each level and by a non-user;
  - from phase 4: spam lines matching TEXT and TEXT_REPEAT rules, exclusions and GATEWAYIP.

  The harness normalises nicks, numerics and timestamps and diffs the rest. Any difference is a ledger row. This needs
  GNUWorld's mod.dronescan loadable on the test network's GNUWorld (a request to the ircu3 session) and both modules
  reading the same network. It is a milestone stage.

## 4. Order

1. Build the ledger for phases 1–3 from the GNUWorld source (reviewer), then fix the mismatches.
2. Ask the ircu3 session for GNUWorld with mod.dronescan on the irc-up gateway; write the differential stage for the
   phase 1–3 features.
3. Phases 4–7 follow section 2, each ending with its ledger rows, its audit, and its differential scenarios.
