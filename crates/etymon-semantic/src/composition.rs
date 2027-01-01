//! One symbol becoming several, and several becoming one.
//!
//! A rename, a move and an edit are already one change. A split is not: a
//! function that became two reads as a removal and two additions, and everything
//! downstream breaks at that seam — the lineage starts again, the tests of the
//! removed symbol are missed, and two branches that split the same function look
//! like unrelated edits.
//!
//! The detection is a heuristic over the sketches the comparator already has,
//! because the alternative — a stable id carried in the extract — would make the
//! extract for one blob depend on another file's symbols, and that per-blob purity
//! is what the cache and every parallel pass rest on.
//!
//! It is deliberately conservative: a wrong split is worse than a missing one, so
//! a split needs the *union* to explain the symbol that went away. Two functions
//! that merely resemble each other do not add up to one, and the single symbol
//! case is already a match, not a split.

use crate::compare::Change;
use crate::similarity::{THRESHOLD, containment};
use crate::symbol::Symbol;

/// At most this many parts are named on one side, so that a large file of similar
/// functions cannot be claimed wholesale as one split.
const MAX_PARTS: usize = 4;

/// One side of a split or a join.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// The symbol.
    pub symbol: Symbol,
    /// File holding it.
    pub path: String,
}

impl Part {
    /// A part of a split or a join.
    #[must_use]
    pub fn new(path: &str, symbol: &Symbol) -> Self {
        Self {
            symbol: symbol.clone(),
            path: path.to_string(),
        }
    }
}

/// Replaces a removal and its additions with one split, and the reverse with one
/// join, wherever the sketches add up.
#[must_use]
pub fn detect(changes: Vec<Change>) -> Vec<Change> {
    let mut removed: Vec<(usize, String, Symbol)> = Vec::new();
    let mut added: Vec<(usize, String, Symbol)> = Vec::new();
    for (index, change) in changes.iter().enumerate() {
        match change {
            Change::Removed { symbol, path } => removed.push((index, path.clone(), symbol.clone())),
            Change::Added { symbol, path } => added.push((index, path.clone(), symbol.clone())),
            _ => {}
        }
    }
    if removed.is_empty() || added.is_empty() {
        return changes;
    }

    let mut claimed_removed = vec![false; removed.len()];
    let mut claimed_added = vec![false; added.len()];
    let mut replacements: std::collections::BTreeMap<usize, Change> =
        std::collections::BTreeMap::new();
    let mut claimed: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();

    // A split keeps the file it happened in: the parts are the additions that
    // together explain one symbol that went away.
    for (index, (at, path, symbol)) in removed.iter().enumerate() {
        let pool: Vec<usize> = added
            .iter()
            .enumerate()
            .filter(|(other, (_, added_path, _))| !claimed_added[*other] && added_path == path)
            .map(|(other, _)| other)
            .collect();
        let best = pool
            .iter()
            .map(|index| containment(&symbol.sketch, &added[*index].2.sketch))
            .fold(0.0_f32, f32::max);
        let Some((parts, explained)) = explain(
            &symbol.sketch,
            &pool
                .iter()
                .map(|index| added[*index].clone())
                .collect::<Vec<_>>(),
            best,
        ) else {
            continue;
        };
        claimed_removed[index] = true;
        claimed.insert(*at);
        for part in &parts {
            claimed_added[*part] = true;
            claimed.insert(added[*part].0);
        }
        replacements.insert(
            *at,
            Change::Split {
                from: symbol.clone(),
                from_path: path.clone(),
                coverage: explained,
                into: parts
                    .iter()
                    .map(|part| Part::new(&added[*part].1, &added[*part].2))
                    .collect(),
            },
        );
    }

    // A join is the same question the other way round: several removals whose
    // union explains one addition. It is reported where the addition is, because
    // that is the symbol the new revision has.
    for (index, (at, path, symbol)) in added.iter().enumerate() {
        if claimed_added[index] {
            continue;
        }
        let pool: Vec<usize> = removed
            .iter()
            .enumerate()
            .filter(|(other, (_, removed_path, _))| {
                !claimed_removed[*other] && removed_path == path
            })
            .map(|(other, _)| other)
            .collect();
        let best = pool
            .iter()
            .map(|index| containment(&symbol.sketch, &removed[*index].2.sketch))
            .fold(0.0_f32, f32::max);
        let Some((parts, explained)) = explain(
            &symbol.sketch,
            &pool
                .iter()
                .map(|index| removed[*index].clone())
                .collect::<Vec<_>>(),
            best,
        ) else {
            continue;
        };
        claimed_added[index] = true;
        claimed.insert(*at);
        for part in &parts {
            claimed_removed[*part] = true;
            claimed.insert(removed[*part].0);
        }
        replacements.insert(
            *at,
            Change::Joined {
                from: parts
                    .iter()
                    .map(|part| Part::new(&removed[*part].1, &removed[*part].2))
                    .collect(),
                into: symbol.clone(),
                into_path: path.clone(),
                coverage: explained,
            },
        );
    }

    let mut result = Vec::with_capacity(changes.len());
    for (index, change) in changes.into_iter().enumerate() {
        if let Some(replacement) = replacements.remove(&index) {
            result.push(replacement);
            continue;
        }
        if claimed.contains(&index) {
            continue;
        }
        result.push(change);
    }
    result
}

/// How much of what the single best match left unexplained the other parts have to
/// explain before a split wins over it. A split leaves two halves that do not
/// overlap, so the second part covers tokens the first cannot; a rewrite does not.
const MARGIN: f32 = 0.5;

/// The smallest set of candidates whose union explains `target` better than its
/// best single match does.
///
/// `best` is the score of the single candidate the caller would otherwise pair
/// `target` with, or the highest score available when nothing was paired. A part
/// that explains almost nothing is not named: the union has to grow, and it has to
/// end above the bar the single match would have failed -- the threshold when
/// there is no single match, and the single match plus [`MARGIN`] when there is.
pub fn explain(
    target: &[u64],
    pool: &[(usize, String, Symbol)],
    best: f32,
) -> Option<(Vec<usize>, f32)> {
    if target.is_empty() || pool.len() < 2 {
        return None;
    }
    let mut scored: Vec<(f32, usize)> = pool
        .iter()
        .map(|(index, _, symbol)| (containment(target, &symbol.sketch), *index))
        .filter(|(score, _)| *score > 0.0)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    if scored.len() < 2 {
        return None;
    }

    let mut chosen: Vec<usize> = Vec::new();
    let mut covered = 0.0_f32;
    for (_, index) in scored {
        if chosen.len() == MAX_PARTS || covered >= best.max(THRESHOLD) + MARGIN {
            break;
        }
        let mut union: Vec<u64> = Vec::new();
        for picked in chosen.iter().copied().chain([index]) {
            for entry in &pool
                .iter()
                .find(|(other, _, _)| *other == picked)
                .expect("picked from the pool")
                .2
                .sketch
            {
                if !union.contains(entry) {
                    union.push(*entry);
                }
            }
        }
        union.sort_unstable();
        let next = containment(target, &union);
        if next <= covered {
            continue;
        }
        chosen.push(index);
        covered = next;
    }
    if chosen.len() < 2 {
        return None;
    }
    let enough = if best < THRESHOLD {
        covered >= THRESHOLD
    } else {
        // A single part already explained most of it, which is what a rewrite
        // looks like. The parts still have to explain at least half of what that
        // single one left over: a split leaves code that nothing else covers, and
        // shared vocabulary does not.
        covered >= best && (covered - best) / (1.0 - best) >= MARGIN
    };
    if !enough {
        return None;
    }
    chosen.sort_unstable();
    Some((chosen, covered))
}
