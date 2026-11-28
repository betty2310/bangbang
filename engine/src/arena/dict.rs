//! A map with the order rules of a Python `dict`.
//!
//! Battle code iterates dictionaries such as `BattleArena.active_buffs`, and the order
//! of the iteration is visible in packets. A new key goes to the end, a new value for
//! a key keeps the position of the key, and a removed key that comes back goes to the
//! end. The maps of an arena are small, so a lookup reads the items in order.

#[derive(Clone, Debug)]
pub struct Dict<K, V> {
    items: Vec<(K, V)>,
}

impl<K, V> Default for Dict<K, V> {
    fn default() -> Self {
        Dict { items: Vec::new() }
    }
}

impl<K: PartialEq, V> Dict<K, V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.items.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.items.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn contains(&self, key: &K) -> bool {
        self.get(key).is_some()
    }

    /// `d[key] = value`.
    pub fn insert(&mut self, key: K, value: V) {
        match self.get_mut(&key) {
            Some(current) => *current = value,
            None => self.items.push((key, value)),
        }
    }

    /// `d.pop(key, None)`.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        let position = self.items.iter().position(|(k, _)| k == key)?;
        Some(self.items.remove(position).1)
    }

    /// `d.clear()`.
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// `d.items()`.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.items.iter().map(|(k, v)| (k, v))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&K, &mut V)> {
        self.items.iter_mut().map(|(k, v)| (&*k, v))
    }

    /// `d.values()`.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.items.iter().map(|(_, v)| v)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.items.iter_mut().map(|(_, v)| v)
    }

    /// `d.keys()`.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.items.iter().map(|(k, _)| k)
    }
}

#[cfg(test)]
mod tests {
    use super::Dict;

    #[test]
    fn keeps_the_order_of_a_python_dict() {
        let mut d = Dict::new();
        d.insert("a", 1);
        d.insert("b", 2);
        d.insert("c", 3);
        d.insert("a", 4);
        assert_eq!(d.keys().copied().collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(d.remove(&"a"), Some(4));
        d.insert("a", 5);
        assert_eq!(
            d.iter().map(|(k, v)| (*k, *v)).collect::<Vec<_>>(),
            [("b", 2), ("c", 3), ("a", 5)]
        );
        assert_eq!(d.remove(&"x"), None);
    }
}
