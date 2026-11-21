//! Line-level three-way merge.
//!
//! Path-level merging conflicts whenever both sides touch the same file, which is
//! too coarse for two agents editing different functions of one file. This module
//! refines that case: it diffs each side against the base, merges the resulting
//! line ranges, and only reports a conflict when the two sides changed the same
//! region differently.
//!
//! Lines keep their terminators, so joining the merged lines reproduces the
//! original bytes exactly.
//!
//! Two insertions at the same point are both kept rather than treated as a
//! conflict. Two agents appending a function at the end of a file is the common
//! case in a fleet of agents, and both functions are wanted.

use std::ops::Range;

use similar::{Algorithm, DiffOp, capture_diff_slices};

/// A region of the base replaced by other lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineChange {
    /// Base line range that the change replaces.
    pub base: Range<usize>,
    /// Lines that replace it.
    pub lines: Vec<Vec<u8>>,
}

/// The outcome of merging one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextMerge {
    /// The merged content.
    Merged(Vec<u8>),
    /// Regions of the base that both sides changed differently.
    Conflicted(Vec<Range<usize>>),
    /// One side is binary, so lines are meaningless.
    Binary,
}

/// Splits content into lines, keeping each terminator.
#[must_use]
pub fn split_lines(content: &[u8]) -> Vec<Vec<u8>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (index, byte) in content.iter().enumerate() {
        if *byte == b'\n' {
            lines.push(content[start..=index].to_vec());
            start = index + 1;
        }
    }
    if start < content.len() {
        lines.push(content[start..].to_vec());
    }
    lines
}

/// Returns the changes that turn `base` into `other`.
#[must_use]
pub fn changes(base: &[Vec<u8>], other: &[Vec<u8>]) -> Vec<LineChange> {
    let old: Vec<&[u8]> = base.iter().map(Vec::as_slice).collect();
    let new: Vec<&[u8]> = other.iter().map(Vec::as_slice).collect();

    let mut changes = Vec::new();
    let mut old_cursor = 0;
    let mut new_cursor = 0;

    for operation in capture_diff_slices(Algorithm::Myers, &old, &new) {
        let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = operation
        else {
            continue;
        };
        if old_cursor < old_index || new_cursor < new_index {
            changes.push(LineChange {
                base: old_cursor..old_index,
                lines: other[new_cursor..new_index].to_vec(),
            });
        }
        old_cursor = old_index + len;
        new_cursor = new_index + len;
    }

    if old_cursor < base.len() || new_cursor < other.len() {
        changes.push(LineChange {
            base: old_cursor..base.len(),
            lines: other[new_cursor..].to_vec(),
        });
    }
    changes
}

/// Merges one file from its base and the two sides.
#[must_use]
pub fn merge_text(base: &[u8], ours: &[u8], theirs: &[u8]) -> TextMerge {
    if is_binary(base) || is_binary(ours) || is_binary(theirs) {
        return TextMerge::Binary;
    }

    let base_lines = split_lines(base);

    let mut pending: Vec<(u8, LineChange)> = changes(&base_lines, &split_lines(ours))
        .into_iter()
        .map(|change| (0, change))
        .chain(
            changes(&base_lines, &split_lines(theirs))
                .into_iter()
                .map(|change| (1, change)),
        )
        .collect();
    pending.sort_by_key(|(side, change)| (change.base.start, *side));

    let mut merged = Vec::new();
    let mut conflicts = Vec::new();
    let mut cursor = 0;
    let mut previous: Option<LineChange> = None;

    for (_, change) in pending {
        let identical = previous
            .as_ref()
            .is_some_and(|previous| previous.base == change.base && previous.lines == change.lines);
        if identical {
            continue;
        }

        if change.base.start < cursor {
            conflicts.push(change.base.clone());
            continue;
        }

        merged.extend_from_slice(&base_lines[cursor..change.base.start]);
        merged.extend_from_slice(&change.lines);
        cursor = change.base.end;
        previous = Some(change);
    }

    if !conflicts.is_empty() {
        return TextMerge::Conflicted(conflicts);
    }

    merged.extend_from_slice(&base_lines[cursor..]);
    TextMerge::Merged(merged.concat())
}

fn is_binary(content: &[u8]) -> bool {
    content.contains(&0)
}
