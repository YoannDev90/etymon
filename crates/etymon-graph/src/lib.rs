//! Queries over the commit graph.
//!
//! The graph is built once from a set of tips and stores commit indices, parent
//! ranges in CSR form, and a generation number per commit. The generation is
//! topological: a commit is one greater than its highest parent. A query never
//! reads an object again.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;

use etymon_core::commit::Commit;
use etymon_core::oid::Oid;

/// A source of commit objects.
pub trait CommitSource {
    /// Error returned when a commit cannot be read.
    type Error;

    /// Reads one commit. A missing object or a non-commit is an error.
    fn commit(&self, oid: Oid) -> Result<Commit, Self::Error>;
}

/// An error while building a graph.
#[derive(Debug)]
pub enum Error<S> {
    /// The source failed.
    Source(S),
    /// The commit graph contains a cycle.
    Cycle(Oid),
    /// A parent was not loaded while building the graph.
    MissingParent(Oid),
}

impl<S: fmt::Display> fmt::Display for Error<S> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(error) => write!(formatter, "commit source: {error}"),
            Self::Cycle(oid) => write!(formatter, "cycle in commit graph at {oid}"),
            Self::MissingParent(oid) => write!(formatter, "missing parent {oid}"),
        }
    }
}

impl<S: std::error::Error + 'static> std::error::Error for Error<S> {}

/// A compact commit graph.
#[derive(Clone, Debug)]
pub struct CommitGraph {
    oids: Vec<Oid>,
    index: HashMap<Oid, u32>,
    parent_offsets: Vec<u32>,
    parent_ids: Vec<u32>,
    generation: Vec<u64>,
}

impl CommitGraph {
    /// Builds the graph reachable from `tips`.
    ///
    /// Every commit reachable from a tip is read exactly once. Tips that are
    /// already in the graph are not read again when the caller reuses a graph.
    pub fn build<S: CommitSource>(
        source: &S,
        tips: impl IntoIterator<Item = Oid>,
    ) -> Result<Self, Error<S::Error>> {
        let mut oids = Vec::new();
        let mut index = HashMap::new();
        let mut parents = Vec::new();
        let mut stack: Vec<Oid> = tips.into_iter().collect();

        while let Some(oid) = stack.pop() {
            if index.contains_key(&oid) {
                continue;
            }
            let commit = source.commit(oid).map_err(Error::Source)?;
            for parent in commit.parents.iter().rev() {
                if !index.contains_key(parent) {
                    stack.push(*parent);
                }
            }
            index.insert(oid, oids.len() as u32);
            oids.push(oid);
            parents.push(commit.parents);
        }

        let count = oids.len();
        let mut parent_offsets = Vec::with_capacity(count + 1);
        let mut parent_ids = Vec::new();
        parent_offsets.push(0);
        for parents in &parents {
            for parent in parents {
                let parent = index
                    .get(parent)
                    .copied()
                    .ok_or(Error::MissingParent(*parent))?;
                parent_ids.push(parent);
            }
            parent_offsets.push(parent_ids.len() as u32);
        }

        let mut child_counts = vec![0u32; count];
        for &parent in &parent_ids {
            child_counts[parent as usize] += 1;
        }
        let mut child_offsets = Vec::with_capacity(count + 1);
        child_offsets.push(0);
        for count in child_counts {
            child_offsets.push(child_offsets.last().copied().unwrap_or(0) + count);
        }
        let mut cursor = child_offsets.clone();
        let mut child_ids = vec![0u32; parent_ids.len()];
        for child in 0..count {
            let start = parent_offsets[child] as usize;
            let end = parent_offsets[child + 1] as usize;
            for &parent in &parent_ids[start..end] {
                let slot = &mut cursor[parent as usize];
                child_ids[*slot as usize] = child as u32;
                *slot += 1;
            }
        }

        let mut pending = parent_offsets[..count]
            .iter()
            .zip(&parent_offsets[1..])
            .map(|(start, end)| end - start)
            .collect::<Vec<_>>();
        let mut generation = vec![0u64; count];
        let mut queue: VecDeque<u32> = pending
            .iter()
            .enumerate()
            .filter(|(_, pending)| **pending == 0)
            .map(|(index, _)| index as u32)
            .collect();
        let mut processed = 0;
        while let Some(parent) = queue.pop_front() {
            processed += 1;
            let start = child_offsets[parent as usize] as usize;
            let end = child_offsets[parent as usize + 1] as usize;
            for &child in &child_ids[start..end] {
                generation[child as usize] =
                    generation[child as usize].max(generation[parent as usize] + 1);
                pending[child as usize] -= 1;
                if pending[child as usize] == 0 {
                    queue.push_back(child);
                }
            }
        }
        if processed != count {
            let stuck = pending
                .iter()
                .position(|pending| *pending > 0)
                .map_or(Oid::ZERO, |index| oids[index]);
            return Err(Error::Cycle(stuck));
        }

        Ok(Self {
            oids,
            index,
            parent_offsets,
            parent_ids,
            generation,
        })
    }

    /// Number of commits in the graph.
    #[must_use]
    pub fn len(&self) -> usize {
        self.oids.len()
    }

    /// Returns true when the graph holds no commit.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.oids.is_empty()
    }

    /// Returns true when `oid` is in the graph.
    #[must_use]
    pub fn contains(&self, oid: Oid) -> bool {
        self.index.contains_key(&oid)
    }

    /// Returns the generation number of `oid`.
    #[must_use]
    pub fn generation(&self, oid: Oid) -> Option<u64> {
        self.index
            .get(&oid)
            .map(|index| self.generation[*index as usize])
    }

    /// Returns the closest common ancestor of two commits.
    ///
    /// The walk starts at `b` and stops at the first commit that is also an
    /// ancestor of `a`, so the answer is the nearest common ancestor rather
    /// than an arbitrary one.
    #[must_use]
    pub fn merge_base(&self, a: Oid, b: Oid) -> Option<Oid> {
        let a = *self.index.get(&a)?;
        let b = *self.index.get(&b)?;
        let ancestors = self.ancestors(a);
        let mut queue = VecDeque::from([b]);
        let mut seen = HashSet::new();
        while let Some(commit) = queue.pop_front() {
            if !seen.insert(commit) {
                continue;
            }
            if ancestors.contains(&commit) {
                return Some(self.oids[commit as usize]);
            }
            let start = self.parent_offsets[commit as usize] as usize;
            let end = self.parent_offsets[commit as usize + 1] as usize;
            queue.extend(self.parent_ids[start..end].iter().copied());
        }
        None
    }

    /// Returns true when `ancestor` is reachable from `descendant`.
    #[must_use]
    pub fn is_ancestor(&self, ancestor: Oid, descendant: Oid) -> bool {
        let (Some(ancestor), Some(descendant)) =
            (self.index.get(&ancestor), self.index.get(&descendant))
        else {
            return false;
        };
        if self.generation[*ancestor as usize] > self.generation[*descendant as usize] {
            return false;
        }
        let mut stack = vec![*descendant];
        let mut seen = HashSet::new();
        while let Some(commit) = stack.pop() {
            if commit == *ancestor {
                return true;
            }
            if !seen.insert(commit) {
                continue;
            }
            let start = self.parent_offsets[commit as usize] as usize;
            let end = self.parent_offsets[commit as usize + 1] as usize;
            for &parent in &self.parent_ids[start..end] {
                if self.generation[parent as usize] >= self.generation[*ancestor as usize] {
                    stack.push(parent);
                }
            }
        }
        false
    }

    fn ancestors(&self, start: u32) -> HashSet<u32> {
        let mut seen = HashSet::new();
        let mut stack = vec![start];
        while let Some(commit) = stack.pop() {
            if !seen.insert(commit) {
                continue;
            }
            let start = self.parent_offsets[commit as usize] as usize;
            let end = self.parent_offsets[commit as usize + 1] as usize;
            stack.extend(self.parent_ids[start..end].iter().copied());
        }
        seen
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use etymon_core::commit::{Commit, Identity};

    use super::{CommitGraph, CommitSource, Error};

    #[derive(Default)]
    struct MapSource(BTreeMap<etymon_core::oid::Oid, Commit>);

    impl CommitSource for MapSource {
        type Error = String;

        fn commit(&self, oid: etymon_core::oid::Oid) -> Result<Commit, Self::Error> {
            self.0
                .get(&oid)
                .cloned()
                .ok_or_else(|| format!("missing {oid}"))
        }
    }

    fn add(source: &mut MapSource, id: u8, parents: &[u8]) -> etymon_core::oid::Oid {
        let identity = Identity::new("test", "test@example.com", 0, "+0000").expect("identity");
        let oid = etymon_core::oid::Oid::from_bytes([id; 32]);
        source.0.insert(
            oid,
            Commit {
                tree: etymon_core::oid::Oid::ZERO,
                parents: parents
                    .iter()
                    .map(|parent| etymon_core::oid::Oid::from_bytes([*parent; 32]))
                    .collect(),
                author: identity.clone(),
                committer: identity,
                extra: Vec::new(),
                message: Vec::new(),
            },
        );
        oid
    }

    #[test]
    fn merge_base_generation_and_ancestry() {
        let mut source = MapSource::default();
        let root = add(&mut source, 1, &[]);
        let left = add(&mut source, 2, &[1]);
        let right = add(&mut source, 3, &[1]);
        let merge = add(&mut source, 4, &[2, 3]);
        let tip = add(&mut source, 5, &[4]);

        let graph = CommitGraph::build(&source, [tip]).expect("graph");
        assert_eq!(graph.len(), 5);
        assert_eq!(graph.generation(root), Some(0));
        assert_eq!(graph.generation(left), Some(1));
        assert_eq!(graph.generation(merge), Some(2));
        assert_eq!(graph.generation(tip), Some(3));
        assert_eq!(graph.merge_base(left, right), Some(root));
        assert_eq!(graph.merge_base(merge, left), Some(left));
        assert!(graph.is_ancestor(root, tip));
        assert!(!graph.is_ancestor(tip, root));
        assert!(graph.contains(right));
    }

    #[test]
    fn a_cycle_is_rejected() {
        let mut source = MapSource::default();
        let one = add(&mut source, 1, &[2]);
        add(&mut source, 2, &[1]);
        assert!(matches!(
            CommitGraph::build(&source, [one]),
            Err(Error::Cycle(_))
        ));
    }
}
