//! A list that shares its front with others.
//!
//! What a module hands down to each item in it, and what a `use` writes before a `{`, is in the list of every one of them. Here it is
//! there once, and each of those points at it: a [`Trail`] takes memory for what it adds alone.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fmt::{self, Debug};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// How many bytes one of a [`Trail`] has, for what would write it out whole.
pub(crate) trait Weight {
    fn weight(&self) -> usize;
}

impl Weight for String {
    fn weight(&self) -> usize {
        self.len()
    }
}

/// A list whose clone is a pointer. Two with the same in them are equal, however they were put together.
pub(crate) struct Trail<T = String>(Option<Arc<Node<T>>>);

struct Node<T> {
    front: Trail<T>,
    /// Never empty.
    own: Arc<Vec<T>>,
    /// Of the whole list: its length, its [`Weight`], and a hash that says nothing of where the parts begin.
    len: usize,
    weight: usize,
    hash: u64,
}

/// The list with nothing in it, for what asks for one that stays.
pub(crate) static NOTHING: Trail = Trail::new();

/// What the hash of a list is multiplied by for each more in it: odd, so that nothing is lost.
const PER_ONE: u64 = 0x9e37_79b9_7f4a_7c15;

fn per(len: usize) -> u64 {
    PER_ONE.wrapping_pow(u32::try_from(len).unwrap_or(u32::MAX))
}

impl<T> Trail<T> {
    pub(crate) const fn new() -> Trail<T> {
        Trail(None)
    }

    pub(crate) fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |node| node.len)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// The bytes of all in it, those that it shares too.
    pub(crate) fn weight(&self) -> usize {
        self.0.as_ref().map_or(0, |node| node.weight)
    }

    fn hash_so_far(&self) -> u64 {
        self.0.as_ref().map_or(0, |node| node.hash)
    }

    /// A number that is the same for a clone of this, and for no other list that is there at the same time.
    pub(crate) fn address(&self) -> usize {
        self.0.as_ref().map_or(0, |node| Arc::as_ptr(node).addr())
    }

    /// The parts, the last first.
    fn parts(&self) -> impl Iterator<Item = &Arc<Node<T>>> {
        std::iter::successors(self.0.as_ref(), |node| node.front.0.as_ref())
    }

    pub(crate) fn iter(&self) -> Iter<'_, T> {
        let mut all = Iter { few: [&[]; FEW], count: 0, more: Vec::new(), here: [].iter() };
        let mut parts = self.parts();
        let Some(mut first) = parts.next() else { return all };
        for part in parts {
            let after = first.own.as_slice();
            if let Some(place) = all.few.get_mut(all.count) {
                *place = after;
                all.count += 1;
            } else {
                all.more.push(after);
            }
            first = part;
        }
        all.here = first.own.iter();
        all
    }

    pub(crate) fn first(&self) -> Option<&T> {
        self.parts().last().and_then(|node| node.own.first())
    }

    pub(crate) fn last(&self) -> Option<&T> {
        self.0.as_ref().and_then(|node| node.own.last())
    }

    /// Whether `holds` says so of each. `known` has what it said of the lists that this one and others start with, by where they are
    /// in memory: all of them have to be there as long as it is.
    pub(crate) fn all(&self, known: &mut HashMap<usize, bool>, mut holds: impl FnMut(&T) -> bool) -> bool {
        let (mut so_far, mut todo) = (true, Vec::new());
        for node in self.parts() {
            if let Some(had) = known.get(&Arc::as_ptr(node).addr()) {
                so_far = *had;
                break;
            }
            todo.push(node);
        }
        for node in todo.into_iter().rev() {
            so_far = so_far && node.own.iter().all(&mut holds);
            known.insert(Arc::as_ptr(node).addr(), so_far);
        }
        so_far
    }

    /// The one before the last.
    pub(crate) fn before_last(&self) -> Option<&T> {
        let node = self.0.as_ref()?;
        if node.own.len() > 1 { node.own.get(node.own.len() - 2) } else { node.front.last() }
    }
}

impl<T: Hash + Weight> Trail<T> {
    fn with(&self, own: Arc<Vec<T>>, hash: u64, weight: usize) -> Trail<T> {
        if own.is_empty() {
            return self.clone();
        }
        Trail(Some(Arc::new(Node {
            len: self.len() + own.len(),
            weight: self.weight() + weight,
            hash: self.hash_so_far().wrapping_mul(per(own.len())).wrapping_add(hash),
            front: self.clone(),
            own,
        })))
    }

    /// This, then `own`.
    pub(crate) fn then(&self, own: Vec<T>) -> Trail<T> {
        let (mut all, mut weight) = (0_u64, 0);
        for one in &own {
            let mut hasher = DefaultHasher::new();
            one.hash(&mut hasher);
            all = all.wrapping_mul(PER_ONE).wrapping_add(hasher.finish());
            weight += one.weight();
        }
        self.with(Arc::new(own), all, weight)
    }

    /// This, then all of `more`, of which nothing is copied.
    pub(crate) fn join(&self, more: &Trail<T>) -> Trail<T> {
        if self.is_empty() {
            return more.clone();
        }
        let after = |all: Trail<T>, node: &Arc<Node<T>>| {
            let (front, weight) = (node.front.hash_so_far(), node.weight - node.front.weight());
            let hash = node.hash.wrapping_sub(front.wrapping_mul(per(node.own.len())));
            all.with(Arc::clone(&node.own), hash, weight)
        };
        // Most have one part.
        if let Some(only) = more.0.as_ref().filter(|node| node.front.is_empty()) {
            return after(self.clone(), only);
        }
        let mut parts: Vec<&Arc<Node<T>>> = more.parts().collect();
        parts.reverse();
        parts.into_iter().fold(self.clone(), after)
    }

    pub(crate) fn push(&mut self, one: T) {
        *self = self.then(vec![one]);
    }
}

impl<T: Hash + Weight + Clone> Trail<T> {
    /// The first `len` of it.
    pub(crate) fn up_to(&self, len: usize) -> Trail<T> {
        let Some(node) = self.parts().find(|node| node.front.len() < len) else { return Trail::new() };
        if node.len <= len { Trail(Some(Arc::clone(node))) } else { node.front.then(node.own[..len - node.front.len()].to_vec()) }
    }
}

impl Trail {
    /// All of it in a row, for what asks for a slice: a pointer for each, and no text is copied.
    pub(crate) fn names(&self) -> Vec<&str> {
        self.iter().map(String::as_str).collect()
    }
}

/// How many parts a list may have after its first without a `Vec` of them: most have fewer.
const FEW: usize = 4;

/// The list that was kept last: of lists that are made one by one, each as a whole, most are the one before, or start as it does.
#[derive(Default)]
pub(crate) struct Before(Trail);

impl Before {
    /// `list`, as the one before where that is the same.
    pub(crate) fn same(&mut self, list: Vec<String>) -> Trail {
        if !self.0.iter().eq(&list) {
            self.0 = list.into();
        }
        self.0.clone()
    }

    /// `list`, with all but its last as the one before where that is the same.
    pub(crate) fn but_last(&mut self, mut list: Vec<String>) -> Trail {
        let last = list.pop();
        self.same(list).then(last.into_iter().collect())
    }
}

pub(crate) struct Iter<'a, T> {
    /// The parts after the one that `here` is in, the last first: the first `count` of `few`, then `more`.
    few: [&'a [T]; FEW],
    count: usize,
    more: Vec<&'a [T]>,
    here: std::slice::Iter<'a, T>,
}

impl<T> Clone for Iter<'_, T> {
    fn clone(&self) -> Self {
        Iter { few: self.few, count: self.count, more: self.more.clone(), here: self.here.clone() }
    }
}

impl<'a, T> Iterator for Iter<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<&'a T> {
        loop {
            if let Some(one) = self.here.next() {
                return Some(one);
            }
            let next = self.more.pop().or_else(|| {
                self.count = self.count.checked_sub(1)?;
                Some(self.few[self.count])
            });
            self.here = next?.iter();
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let rest = self.few[..self.count].iter().chain(&self.more);
        let len = self.here.len() + rest.map(|part| part.len()).sum::<usize>();
        (len, Some(len))
    }
}

impl<'a, T> IntoIterator for &'a Trail<T> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

impl<T: Hash + Weight> From<Vec<T>> for Trail<T> {
    fn from(all: Vec<T>) -> Trail<T> {
        Trail::new().then(all)
    }
}

impl<T: Hash + Weight> FromIterator<T> for Trail<T> {
    fn from_iter<I: IntoIterator<Item = T>>(all: I) -> Trail<T> {
        Trail::from(all.into_iter().collect::<Vec<T>>())
    }
}

/// A list may have as many parts as a file has attributes: one by one, and not each in the drop of the one after it.
impl<T> Drop for Trail<T> {
    fn drop(&mut self) {
        let mut next = self.0.take();
        while let Some(mut node) = next.and_then(Arc::into_inner) {
            next = node.front.0.take();
        }
    }
}

impl<T> Clone for Trail<T> {
    fn clone(&self) -> Self {
        Trail(self.0.clone())
    }
}

impl<T> Default for Trail<T> {
    fn default() -> Self {
        Trail::new()
    }
}

impl<T: Debug> Debug for Trail<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T: PartialEq> PartialEq for Trail<T> {
    fn eq(&self, other: &Self) -> bool {
        self.address() == other.address()
            || ((self.len(), self.weight(), self.hash_so_far()) == (other.len(), other.weight(), other.hash_so_far())
                && self.iter().eq(other.iter()))
    }
}

impl<T: Eq> Eq for Trail<T> {}

impl<T> Hash for Trail<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.hash_so_far().hash(state);
    }
}

impl<T: Serialize> Serialize for Trail<T> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq(self.iter())
    }
}

impl<'de, T: Deserialize<'de> + Hash + Weight> Deserialize<'de> for Trail<T> {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        Vec::<T>::deserialize(from).map(Trail::from)
    }
}

#[cfg(test)]
mod tests {
    use super::Trail;
    use std::collections::HashSet;

    fn of(all: &[&str]) -> Trail {
        all.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn how_a_list_is_put_together_makes_no_difference() {
        let (a, whole) = (of(&["a", "b"]), of(&["a", "b", "c", "d"]));
        let ways = [
            whole.clone(),
            a.join(&of(&["c", "d"])),
            of(&["a"]).join(&of(&["b"]).join(&of(&["c", "d"]))),
            a.then(vec!["c".into()]).then(Vec::new()).then(vec!["d".into()]),
            whole.then(vec!["e".into()]).up_to(4),
            a.join(&of(&["c", "d", "e"])).up_to(4),
        ];
        assert!(ways.iter().all(|way| *way == whole && way.names() == ["a", "b", "c", "d"] && way.len() == 4 && way.weight() == 4));
        assert_eq!(ways.iter().collect::<HashSet<_>>().len(), 1);
        assert!(ways.iter().all(|way| way.first().is_some_and(|a| a == "a") && way.before_last().is_some_and(|c| c == "c")));
        assert_ne!(whole, of(&["a", "b", "d", "c"]));
        assert_ne!(of(&["ab"]), of(&["a", "b"]));
        assert_eq!((whole.up_to(0), whole.up_to(9)), (Trail::new(), whole.clone()));
        assert_eq!(format!("{whole:?}"), format!("{:?}", ["a", "b", "c", "d"]));
    }

    #[test]
    fn a_list_of_many_parts_is_dropped() {
        let mut long = Trail::new();
        (0..200_000).for_each(|_| long.push("a".to_string()));
        assert_eq!((long.len(), long.iter().size_hint().0, long.iter().count()), (200_000, 200_000, 200_000));
    }

    #[test]
    fn a_list_is_read_in_its_order_whatever_the_number_of_its_parts() {
        let mut list = Trail::new();
        for i in 0..12 {
            assert!(list.iter().map(String::as_str).eq((0..i).map(|i| i.to_string()).collect::<Vec<_>>()), "{list:?}");
            list.push(i.to_string());
        }
    }
}
