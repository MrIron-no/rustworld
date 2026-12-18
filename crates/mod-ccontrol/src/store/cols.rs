//! The SQL column lists shared by the store queries, with every timestamp read as unix ms, and the `ts!` helper
//! that turns a bound unix ms parameter into a `timestamptz`.

// Column lists with every timestamp read as unix ms.
macro_rules! oper_cols {
    () => {
        "id, account, account_id, level, server, need_op, auto_op, get_logs, use_notice, email, \
         (extract(epoch FROM suspended_until) * 1000)::int8 AS suspended_until, suspend_level, suspended_by, \
         suspend_reason, (extract(epoch FROM created_at) * 1000)::int8 AS created_at, \
         (extract(epoch FROM updated_at) * 1000)::int8 AS updated_at, updated_by"
    };
}
macro_rules! command_cols {
    () => {
        "name, alias, disabled, need_op, no_log, min_level"
    };
}
macro_rules! gline_cols {
    () => {
        "id, mask, reason, set_by, (extract(epoch FROM set_at) * 1000)::int8 AS set_at, \
         (extract(epoch FROM expires_at) * 1000)::int8 AS expires_at, tracking_id, \
         (extract(epoch FROM updated_at) * 1000)::int8 AS updated_at"
    };
}
macro_rules! server_cols {
    () => {
        "name, report_missing, (extract(epoch FROM last_linked) * 1000)::int8 AS last_linked, \
         (extract(epoch FROM last_split) * 1000)::int8 AS last_split, \
         (extract(epoch FROM added_at) * 1000)::int8 AS added_at"
    };
}
macro_rules! group_cols {
    () => {
        "id, name, email, clone_cidr_v4, clone_cidr_v6, max_clones, max_ident, force_count, gline_unidented, \
         active, no_gline, is_group, added_by, (extract(epoch FROM added_at) * 1000)::int8 AS added_at, \
         modified_by, (extract(epoch FROM modified_at) * 1000)::int8 AS modified_at"
    };
}
macro_rules! nomode_cols {
    () => {
        "name, reason, added_by, (extract(epoch FROM added_at) * 1000)::int8 AS added_at"
    };
}
// The timestamptz for the unix ms bound as parameter `$n` (NULL stays NULL).
macro_rules! ts {
    ($n:literal) => {
        concat!(
            "('epoch'::timestamptz + $",
            $n,
            "::int8 * interval '1 millisecond')"
        )
    };
}
