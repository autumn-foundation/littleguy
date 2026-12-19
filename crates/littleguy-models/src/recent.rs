//! A small map that keeps only its newest entries.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::{Arc, Mutex, PoisonError};

/// A map shared by clones that keeps at most `cap` entries. A new key past
/// the cap pushes out the oldest key.
#[derive(Debug, Clone)]
pub struct Recent<K, V> {
    inner: Arc<Mutex<Entries<K, V>>>,
}

#[derive(Debug)]
struct Entries<K, V> {
    cap: usize,
    map: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K: Eq + Hash + Clone, V: Clone> Recent<K, V> {
    /// An empty map that keeps at most `cap` entries.
    pub fn new(cap: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Entries {
                cap,
                map: HashMap::new(),
                order: VecDeque::new(),
            })),
        }
    }

    /// Keep `value` under `key`. A key that is there already keeps its
    /// place in the order.
    pub fn put(&self, key: K, value: V) {
        let mut entries = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if entries.map.insert(key.clone(), value).is_none() {
            entries.order.push_back(key);
        }
        while entries.order.len() > entries.cap {
            if let Some(old) = entries.order.pop_front() {
                entries.map.remove(&old);
            }
        }
        drop(entries);
    }

    /// The value under `key`, if the map still keeps it.
    pub fn get(&self, key: &K) -> Option<V> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .map
            .get(key)
            .cloned()
    }

    /// Drop `key`, if the map keeps it. The OpenAI model and the tests
    /// use it.
    #[cfg(any(test, feature = "openai"))]
    pub fn forget(&self, key: &K) {
        let mut entries = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        entries.map.remove(key);
        entries.order.retain(|kept| kept != key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_key_goes_first_and_clones_share_the_map() {
        let recent = Recent::new(2);
        let clone = recent.clone();
        recent.put("a", 1);
        recent.put("b", 2);
        recent.put("a", 3);
        assert_eq!(clone.get(&"a"), Some(3));
        clone.put("c", 4);
        assert_eq!(recent.get(&"a"), None);
        assert_eq!(recent.get(&"b"), Some(2));
        assert_eq!(recent.get(&"c"), Some(4));
    }
}
