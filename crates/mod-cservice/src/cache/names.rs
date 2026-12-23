//! The name indexes' bookkeeping: which id holds a name key when two rows share it.

use std::collections::BTreeMap;

use super::{CacheChange, RowChange, Table, name_key};

/// Puts `id` under `key` in `names`, or leaves the lower id there: the clash, if any, as a change.
pub(super) fn claim(
    names: &mut BTreeMap<String, i32>,
    table: Table,
    key: String,
    id: i32,
) -> Option<CacheChange> {
    match names.get(&key).copied() {
        None => {
            names.insert(key, id);
            None
        }
        Some(held) if held == id => None,
        Some(held) => {
            let (kept, other) = if id < held { (id, held) } else { (held, id) };
            names.insert(key.clone(), kept);
            Some(CacheChange::NameClash {
                table,
                name: key,
                kept,
                other,
            })
        }
    }
}

/// Takes `id` from under `key` in `names`; the lowest of `others` (ids whose name has the same key) takes it over.
pub(super) fn release(
    names: &mut BTreeMap<String, i32>,
    key: &str,
    id: i32,
    others: impl Iterator<Item = i32>,
) {
    if names.get(key) != Some(&id) {
        return;
    }
    match others.filter(|o| *o != id).min() {
        Some(next) => {
            names.insert(key.to_owned(), next);
        }
        None => {
            names.remove(key);
        }
    }
}

/// The change of a plain table's row: `old` before, whether there is a new row and whether it differs.
pub(super) fn plain_change(old: bool, new: bool) -> Option<RowChange> {
    match (old, new) {
        (false, true) => Some(RowChange::Added),
        (true, true) => Some(RowChange::Changed),
        (true, false) => Some(RowChange::Removed),
        (false, false) => None,
    }
}

/// The ids of `entries` whose name (by `name`) has the name key `key`.
pub(super) fn same_names<E>(
    entries: &BTreeMap<i32, E>,
    key: &str,
    name: impl Fn(&E) -> &String,
) -> Vec<i32> {
    entries
        .iter()
        .filter(|(_, e)| name_key(name(e)) == key)
        .map(|(id, _)| *id)
        .collect()
}
