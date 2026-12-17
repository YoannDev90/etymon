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
//!
//! Overlapping changes are not a conflict on their own either. What both sides wrote
//! the same is agreed, and what is left over on one side is an addition, so a line one
//! side rewrote and the other rewrote and appended to merges. Git stops on that case:
//! the closing brace of a function is the last line of many files, and its diff pairs
//! the brace with the one the other side appended, which reads the append as part of
//! the rewritten line.

use std::cmp::Reverse;
use std::ops::Range;

use similar::{Algorithm, DiffOp, TextDiff, capture_diff_slices};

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
///
/// Each side's changes are laid over the base in order. A change only one side made is
/// taken as it is; changes that cover the same base lines are settled together, because
/// the same region being rewritten on both sides is not yet a disagreement.
#[must_use]
pub fn merge_text(base: &[u8], ours: &[u8], theirs: &[u8]) -> TextMerge {
    if is_binary(base) || is_binary(ours) || is_binary(theirs) {
        return TextMerge::Binary;
    }

    let base_lines = split_lines(base);
    let mine = changes(&base_lines, &split_lines(ours));
    let yours = changes(&base_lines, &split_lines(theirs));

    let mut pending: Vec<(u8, &LineChange)> = mine
        .iter()
        .map(|change| (0, change))
        .chain(yours.iter().map(|change| (1, change)))
        .collect();
    // Widest first, so a region and an insertion at its first line land together.
    pending.sort_by_key(|(side, change)| (change.base.start, Reverse(change.base.end), *side));

    let mut merged = Vec::new();
    let mut conflicts = Vec::new();
    let mut base_at = 0;
    let mut index = 0;

    while index < pending.len() {
        let start = pending[index].1.base.start;
        let mut end = pending[index].1.base.end;
        let mut next = index + 1;
        while next < pending.len() && pending[next].1.base.start < end {
            end = end.max(pending[next].1.base.end);
            next += 1;
        }

        merged.extend_from_slice(&base_lines[base_at..start]);
        let sides: Vec<u8> = pending[index..next].iter().map(|(side, _)| *side).collect();
        let mine = settled(&base_lines, &mine, start, end);
        let yours = settled(&base_lines, &yours, start, end);
        if sides.iter().all(|side| *side == sides[0]) {
            merged.extend(if sides[0] == 0 { mine } else { yours });
        } else {
            settle(
                &base_lines[start..end],
                &mine,
                &yours,
                start..end,
                &mut merged,
                &mut conflicts,
            );
        }

        base_at = end;
        index = next;
    }

    merged.extend_from_slice(&base_lines[base_at..]);
    if conflicts.is_empty() {
        TextMerge::Merged(merged.concat())
    } else {
        TextMerge::Conflicted(conflicts)
    }
}

/// What one side holds for `base[start..end]`, changes and kept lines together.
fn settled(base: &[Vec<u8>], changes: &[LineChange], start: usize, end: usize) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = start;
    for change in changes
        .iter()
        .filter(|change| change.base.start >= start && change.base.end <= end)
    {
        out.extend_from_slice(&base[at..change.base.start]);
        out.extend_from_slice(&change.lines);
        at = change.base.end;
    }
    out.extend_from_slice(&base[at..end]);
    out
}

/// Settles one region of the base that both sides changed.
fn settle(
    base: &[Vec<u8>],
    ours: &[Vec<u8>],
    theirs: &[Vec<u8>],
    at: Range<usize>,
    merged: &mut Vec<Vec<u8>>,
    conflicts: &mut Vec<Range<usize>>,
) {
    if ours == theirs || theirs == base {
        merged.extend_from_slice(ours);
        return;
    }
    if ours == base {
        merged.extend_from_slice(theirs);
        return;
    }
    if base.is_empty() {
        // Two insertions at one point are both wanted: a fleet of agents appending to the
        // same file is the case this merge exists for.
        merged.extend_from_slice(ours);
        merged.extend_from_slice(theirs);
        return;
    }

    // Both sides rewrote the region. What they wrote the same is agreed, and what is
    // left over on one side only is an addition: an edit next to an append is not a
    // disagreement, it is the case a line-by-line merge gets wrong.
    let prefix = ours
        .iter()
        .zip(theirs)
        .take_while(|(mine, yours)| mine == yours)
        .count();
    let room = ours.len().min(theirs.len()) - prefix;
    let suffix = ours
        .iter()
        .rev()
        .zip(theirs.iter().rev())
        .take(room)
        .take_while(|(mine, yours)| mine == yours)
        .count();

    merged.extend_from_slice(&ours[..prefix]);
    merged.extend_from_slice(&ours[ours.len() - suffix..]);

    let mine = &ours[prefix..ours.len() - suffix];
    let yours = &theirs[prefix..theirs.len() - suffix];
    // An empty middle is an addition only when that side wrote something of its own
    // around it. Deleting the base lines while the other side edits them disagrees.
    let wrote = prefix + suffix > 0;
    match (mine.is_empty(), yours.is_empty()) {
        (true, true) => {}
        (true, false) if wrote => merged.extend_from_slice(yours),
        (false, true) if wrote => merged.extend_from_slice(mine),
        _ => conflicts.push(at),
    }
}

fn is_binary(content: &[u8]) -> bool {
    content.contains(&0)
}

/// A unified diff between two texts, or `None` when either side is binary.
#[must_use]
pub fn unified(old: &[u8], new: &[u8], from: &str, to: &str) -> Option<String> {
    if is_binary(old) || is_binary(new) {
        return None;
    }
    let old = String::from_utf8_lossy(old);
    let new = String::from_utf8_lossy(new);
    let diff = TextDiff::from_lines(old.as_ref(), new.as_ref());
    Some(
        diff.unified_diff()
            .context_radius(3)
            .header(from, to)
            .to_string(),
    )
}

/// Added and removed line counts.
#[must_use]
pub fn counts(old: &[u8], new: &[u8]) -> (usize, usize) {
    let old_lines = split_lines(old);
    let new_lines = split_lines(new);
    let changes = changes(&old_lines, &new_lines);
    (
        changes.iter().map(|change| change.lines.len()).sum(),
        changes.iter().map(|change| change.base.len()).sum(),
    )
}
