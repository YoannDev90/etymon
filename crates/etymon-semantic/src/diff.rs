//! Line differences between two bodies of code.
//!
//! Deliberately dumb: lines are compared as text, because the caller already knows
//! which symbol it is looking at. The semantic work happened before, in choosing the
//! pair; this only says how the two bodies differ.

use crate::symbol::Symbol;

/// Lines of unchanged code kept around a change.
const CONTEXT: usize = 3;

/// Largest table worth building. Beyond this, the middle is reported as replaced.
const MAX_CELLS: usize = 1_000_000;

/// One line of a difference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffLine {
    /// Present in both, and around a change.
    Same(String),
    /// Only in the old body.
    Removed(String),
    /// Only in the new body.
    Added(String),
    /// Lines that did not change and are not near a change.
    Gap(usize),
}

/// The text of a symbol, taken from the source it was extracted from.
#[must_use]
pub fn body_of(source: &str, symbol: &Symbol) -> String {
    if symbol.start_line == 0 || symbol.end_line < symbol.start_line {
        return String::new();
    }

    source
        .lines()
        .skip(symbol.start_line - 1)
        .take(symbol.end_line - symbol.start_line + 1)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Compares two bodies, with three lines of context around each change.
#[must_use]
pub fn body_diff(old: &str, new: &str) -> Vec<DiffLine> {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    condense(diff_lines(&old, &new), CONTEXT)
}

fn diff_lines(old: &[&str], new: &[&str]) -> Vec<DiffLine> {
    let mut prefix = 0;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }

    let mut suffix = 0;
    while suffix < old.len() - prefix
        && suffix < new.len() - prefix
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mut out: Vec<DiffLine> = old[..prefix]
        .iter()
        .map(|line| DiffLine::Same((*line).to_string()))
        .collect();

    out.extend(middle(
        &old[prefix..old.len() - suffix],
        &new[prefix..new.len() - suffix],
    ));

    out.extend(
        old[old.len() - suffix..]
            .iter()
            .map(|line| DiffLine::Same((*line).to_string())),
    );

    out
}

/// The part between the common prefix and the common suffix.
fn middle(old: &[&str], new: &[&str]) -> Vec<DiffLine> {
    if old.is_empty() || new.is_empty() || old.len().saturating_mul(new.len()) > MAX_CELLS {
        let mut out: Vec<DiffLine> = old
            .iter()
            .map(|line| DiffLine::Removed((*line).to_string()))
            .collect();
        out.extend(new.iter().map(|line| DiffLine::Added((*line).to_string())));
        return out;
    }

    let (rows, columns) = (old.len(), new.len());
    let width = columns + 1;
    let mut lengths = vec![0u32; (rows + 1) * width];

    for row in (0..rows).rev() {
        for column in (0..columns).rev() {
            lengths[row * width + column] = if old[row] == new[column] {
                lengths[(row + 1) * width + column + 1] + 1
            } else {
                lengths[(row + 1) * width + column].max(lengths[row * width + column + 1])
            };
        }
    }

    let mut out = Vec::new();
    let (mut row, mut column) = (0, 0);
    while row < rows && column < columns {
        if old[row] == new[column] {
            out.push(DiffLine::Same(old[row].to_string()));
            row += 1;
            column += 1;
        } else if lengths[(row + 1) * width + column] >= lengths[row * width + column + 1] {
            out.push(DiffLine::Removed(old[row].to_string()));
            row += 1;
        } else {
            out.push(DiffLine::Added(new[column].to_string()));
            column += 1;
        }
    }

    out.extend(
        old[row..]
            .iter()
            .map(|line| DiffLine::Removed((*line).to_string())),
    );
    out.extend(
        new[column..]
            .iter()
            .map(|line| DiffLine::Added((*line).to_string())),
    );

    out
}

/// Replaces long runs of unchanged lines with a gap count.
fn condense(lines: Vec<DiffLine>, context: usize) -> Vec<DiffLine> {
    let mut keep = vec![false; lines.len()];
    for (index, line) in lines.iter().enumerate() {
        if matches!(line, DiffLine::Same(_)) {
            continue;
        }
        let start = index.saturating_sub(context);
        let end = (index + context + 1).min(lines.len());
        for flag in &mut keep[start..end] {
            *flag = true;
        }
    }

    let mut out = Vec::new();
    let mut skipped = 0;
    for (index, line) in lines.into_iter().enumerate() {
        if keep[index] {
            if skipped > 0 {
                out.push(DiffLine::Gap(skipped));
                skipped = 0;
            }
            out.push(line);
        } else {
            skipped += 1;
        }
    }
    if skipped > 0 {
        out.push(DiffLine::Gap(skipped));
    }

    out
}
