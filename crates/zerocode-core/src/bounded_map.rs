//! O(1)-amortized FIFO-bounded map backed by `HashMap` and `VecDeque`.

use std::borrow::Borrow;
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

/// A map with a fixed maximum number of live entries.
///
/// Inserting a new key when `len() >= capacity()` evicts the oldest live key
/// first. Updating an existing key replaces its value in place without changing
/// its eviction position or growing past `capacity()`.
#[derive(Debug, Clone)]
pub struct BoundedMap<K, V> {
    entries: HashMap<K, (V, u64)>,
    order: VecDeque<(K, u64)>,
    capacity: usize,
    next_seq: u64,
}

impl<K, V> BoundedMap<K, V> {
    /// Creates an empty map that holds at most `capacity.max(1)` entries.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            capacity: capacity.max(1),
            next_seq: 0,
        }
    }

    /// Returns the number of live entries in the map.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the map contains no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the maximum number of live entries this map retains.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Iterates over all live `(key, value)` pairs in arbitrary order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.entries.iter().map(|(key, (value, _))| (key, value))
    }

    /// Iterates over all live keys in arbitrary order.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.entries.keys()
    }

    /// Iterates over all live values in arbitrary order.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.values().map(|(value, _)| value)
    }

    /// Removes all entries and queued eviction tombstones.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

impl<K, V> BoundedMap<K, V>
where
    K: Eq + Hash,
{
    /// Returns a reference to the value corresponding to `key`.
    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: ?Sized + Eq + Hash,
    {
        self.entries.get(key).map(|(value, _)| value)
    }

    /// Returns a mutable reference to the value corresponding to `key`.
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
        Q: ?Sized + Eq + Hash,
    {
        self.entries.get_mut(key).map(|(value, _)| value)
    }

    /// Returns `true` if the map contains `key`.
    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: ?Sized + Eq + Hash,
    {
        self.entries.contains_key(key)
    }

    /// Inserts `(key, value)`, returning the previous value if `key` existed.
    ///
    /// Updating an existing key preserves its original position in the eviction
    /// queue. Inserting a new key at capacity evicts the oldest live key first,
    /// and compacts stale queue tombstones once `order` exceeds twice
    /// `capacity`.
    pub fn insert(&mut self, key: K, value: V) -> Option<V>
    where
        K: Clone,
    {
        if let Some((slot, _)) = self.entries.get_mut(&key) {
            return Some(std::mem::replace(slot, value));
        }

        while self.entries.len() >= self.capacity {
            let Some((oldest, seq)) = self.order.pop_front() else {
                break;
            };
            if self
                .entries
                .get(&oldest)
                .is_some_and(|(_, current)| *current == seq)
            {
                self.entries.remove(&oldest);
            }
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.entries.insert(key.clone(), (value, seq));
        self.order.push_back((key, seq));

        if self.order.len() > self.capacity.saturating_mul(2) {
            self.compact_order();
        }
        None
    }

    /// Removes `key` from the map, returning its value if it was present.
    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: ?Sized + Eq + Hash,
    {
        let removed = self.entries.remove(key).map(|(value, _)| value);
        if removed.is_some() {
            self.trim_order_head();
        }
        removed
    }

    /// Retains only the entries specified by `f` and trims stale queue heads.
    pub fn retain<F>(&mut self, mut f: F)
    where
        F: FnMut(&K, &mut V) -> bool,
    {
        self.entries.retain(|key, (value, _)| f(key, value));
        self.trim_order_head();
        if self.order.len() > self.capacity.saturating_mul(2) {
            self.compact_order();
        }
    }

    fn trim_order_head(&mut self) {
        while let Some((front, seq)) = self.order.front() {
            if self
                .entries
                .get(front)
                .is_some_and(|(_, current)| *current == *seq)
            {
                break;
            }
            self.order.pop_front();
        }
    }

    fn compact_order(&mut self) {
        self.order.retain(|(key, seq)| {
            self.entries
                .get(key)
                .is_some_and(|(_, current)| *current == *seq)
        });
    }
}

impl<K: Eq + Hash, V: PartialEq> PartialEq for BoundedMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.capacity == other.capacity
            && self.entries.len() == other.entries.len()
            && self
                .entries
                .iter()
                .all(|(key, (value, _))| other.entries.get(key).is_some_and(|(ov, _)| value == ov))
    }
}

impl<K: Eq + Hash, V: Eq> Eq for BoundedMap<K, V> {}

#[cfg(test)]
mod tests {
    use super::BoundedMap;

    #[test]
    fn capacity_zero_clamps_to_one() {
        let mut map = BoundedMap::new(0);
        assert_eq!(map.capacity(), 1);
        assert!(map.is_empty());

        assert_eq!(map.insert("a", 1), None);
        assert_eq!(map.len(), 1);
        assert_eq!(map.insert("b", 2), None);
        assert_eq!(map.len(), 1);
        assert_eq!(map.get("a"), None);
        assert_eq!(map.get("b"), Some(&2));
    }

    #[test]
    fn evicts_oldest_live_key_at_capacity() {
        let mut map = BoundedMap::new(3);
        map.insert("k1", 10);
        map.insert("k2", 20);
        map.insert("k3", 30);
        assert_eq!(map.len(), 3);

        map.insert("k4", 40);
        assert_eq!(map.len(), 3);
        assert!(!map.contains_key("k1"));
        assert_eq!(map.get("k2"), Some(&20));
        assert_eq!(map.get("k3"), Some(&30));
        assert_eq!(map.get("k4"), Some(&40));
    }

    #[test]
    fn updating_existing_key_does_not_grow_or_over_evict() {
        let mut map = BoundedMap::new(2);
        assert_eq!(map.insert("a", 1), None);
        assert_eq!(map.insert("b", 2), None);
        assert_eq!(map.insert("a", 10), Some(1));
        assert_eq!(map.len(), 2);
        assert_eq!(map.order.len(), 2);

        // "a" was inserted first, so updating it preserved its oldest slot.
        assert_eq!(map.insert("c", 3), None);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get("a"), None);
        assert_eq!(map.get("b"), Some(&2));
        assert_eq!(map.get("c"), Some(&3));
    }

    #[test]
    fn re_inserting_removed_key_does_not_evict_new_entry_early() {
        let mut map = BoundedMap::new(2);
        map.insert("a", 1);
        assert_eq!(map.remove("a"), Some(1));
        map.insert("b", 2);
        map.insert("a", 3);
        map.insert("c", 4);

        assert_eq!(map.len(), 2);
        assert!(!map.contains_key("b"));
        assert_eq!(map.get("a"), Some(&3));
        assert_eq!(map.get("c"), Some(&4));
    }

    #[test]
    fn remove_and_retain_compact_tombstones_over_ten_thousand_cycles() {
        let mut map = BoundedMap::new(8);
        map.insert("pinned".to_string(), 0_usize);

        for i in 1..=10_000_usize {
            let key = if i % 2 == 0 {
                format!("even-{i}")
            } else {
                format!("odd-{i}")
            };
            map.insert(key.clone(), i);
            assert_eq!(map.remove(&key), Some(i));
            assert!(
                map.order.len() <= map.capacity() * 2 + 1,
                "queue grew unbounded at cycle {i}: {}",
                map.order.len()
            );
        }
        assert_eq!(map.len(), 1);
        assert_eq!(map.get("pinned"), Some(&0));

        // Fill to capacity, remove via retain, and verify stale heads trim.
        for i in 1..map.capacity() {
            map.insert(format!("keep-{i}"), i);
        }
        map.retain(|k, _| k.starts_with("keep-"));
        assert!(!map.contains_key("pinned"));
        assert_eq!(map.len(), map.capacity() - 1);
        assert!(map.order.len() <= map.capacity() * 2);

        map.clear();
        assert!(map.is_empty());
        assert_eq!(map.order.len(), 0);
    }
}
