//! A map that holds at most a fixed number of entries: inserting past the cap evicts the oldest, the smallest key
//! (the adapter's keys are ids handed out in increasing order).

use std::collections::BTreeMap;

/// At most `cap` entries; see the module doc.
pub(crate) struct BoundedMap<K, V> {
    map: BTreeMap<K, V>,
    cap: usize,
}

impl<K: Ord, V> BoundedMap<K, V> {
    pub(crate) fn new(cap: usize) -> BoundedMap<K, V> {
        BoundedMap {
            map: BTreeMap::new(),
            cap,
        }
    }

    /// Inserts `value` at `key` (replacing any value there) and returns the oldest entry if the map was full.
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<(K, V)> {
        self.map.insert(key, value);
        if self.map.len() > self.cap {
            self.map.pop_first()
        } else {
            None
        }
    }

    /// Removes and returns the value at `key`.
    pub(crate) fn take(&mut self, key: &K) -> Option<V> {
        self.map.remove(key)
    }

    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        self.map.get(key)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }

    #[cfg(test)]
    pub(crate) fn contains_key(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_evicts_the_oldest_past_the_cap() {
        let mut m = BoundedMap::new(2);
        assert_eq!(m.insert(1, "a"), None);
        assert_eq!(m.insert(2, "b"), None);
        assert_eq!(m.insert(3, "c"), Some((1, "a")));
        assert_eq!(m.len(), 2);
        assert!(!m.contains_key(&1));
        assert_eq!(m.get(&2), Some(&"b"));
        assert_eq!(m.get(&3), Some(&"c"));
    }

    #[test]
    fn replacing_a_key_evicts_nothing() {
        let mut m = BoundedMap::new(2);
        m.insert(1, "a");
        m.insert(2, "b");
        assert_eq!(m.insert(2, "B"), None);
        assert_eq!(m.len(), 2);
        assert_eq!(m.get(&2), Some(&"B"));
    }

    #[test]
    fn take_removes_once() {
        let mut m = BoundedMap::new(2);
        m.insert(1, "a");
        assert_eq!(m.take(&1), Some("a"));
        assert_eq!(m.take(&1), None);
        assert_eq!(m.len(), 0);
        // Room again: the next two inserts evict nothing.
        assert_eq!(m.insert(2, "b"), None);
        assert_eq!(m.insert(3, "c"), None);
    }

    #[test]
    fn a_zero_cap_keeps_nothing() {
        let mut m = BoundedMap::new(0);
        assert_eq!(m.insert(1, "a"), Some((1, "a")));
        assert_eq!(m.len(), 0);
    }
}
