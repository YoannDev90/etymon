//! Three-way merge at path granularity.
//!
//! Merging by path rather than by file means two changes that touch different
//! files never conflict, and two changes that touch the same file always do. That
//! is coarser than merging lines inside a file, and it is the honest granularity
//! available before a diff algorithm exists: a conflict here is a real
//! disagreement about one path, never a textual artefact.

pub mod text;

use std::collections::BTreeSet;

use etymon_repo::worktree::Files;

pub use text::{LineChange, TextMerge, counts, merge_text, split_lines, unified};

/// The result of a three-way merge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merge {
    /// Merged files. Conflicting paths keep the "ours" side so the result is
    /// always a complete tree.
    pub files: Files,
    /// Paths changed on both sides in incompatible ways.
    pub conflicts: Vec<Vec<u8>>,
}

impl Merge {
    /// Returns true when every path merged cleanly.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.conflicts.is_empty()
    }
}

/// Merges `ours` and `theirs` relative to their common `base`.
#[must_use]
pub fn merge(base: &Files, ours: &Files, theirs: &Files) -> Merge {
    let mut paths: BTreeSet<&Vec<u8>> = BTreeSet::new();
    paths.extend(base.keys());
    paths.extend(ours.keys());
    paths.extend(theirs.keys());

    let mut files = Files::new();
    let mut conflicts = Vec::new();

    for path in paths {
        let ancestor = base.get(path);
        let mine = ours.get(path);
        let other = theirs.get(path);

        let (kept, conflict) = if mine == other {
            (mine.copied(), false)
        } else if mine == ancestor {
            (other.copied(), false)
        } else if other == ancestor {
            (mine.copied(), false)
        } else {
            (mine.copied(), true)
        };

        if let Some(entry) = kept {
            files.insert(path.clone(), entry);
        }
        if conflict {
            conflicts.push(path.clone());
        }
    }

    Merge { files, conflicts }
}
