//! What changed between two revisions, in symbols rather than in lines.

use std::collections::HashMap;

use crate::{Kind, Symbol};
use crate::{composition, similarity};

/// One symbol that changed between two revisions.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// Same symbol, other file.
    Moved {
        /// The symbol, as it is now.
        symbol: Symbol,
        /// Where it was.
        from: String,
        /// Where it is.
        to: String,
    },
    /// Same symbol, same file, other name.
    Renamed {
        /// The symbol, as it is now.
        symbol: Symbol,
        /// File holding it.
        path: String,
        /// Name it had.
        from: String,
        /// Name it has.
        to: String,
    },
    /// Same symbol after a move or an edit, recognised by similarity rather than
    /// by equality.
    Shifted {
        /// The symbol, as it is now.
        symbol: Symbol,
        /// Where it was.
        from_path: String,
        /// What it was called.
        from_name: String,
        /// Where it is.
        to_path: String,
        /// Estimated Jaccard similarity of the token sets.
        similarity: f32,
        /// Whether the declaration prefix changed.
        signature_changed: bool,
        /// The declaration prefix before the change.
        from_signature: String,
    },
    /// Same place, same name, different content.
    Modified {
        /// The symbol, as it is now.
        symbol: Symbol,
        /// File holding it.
        path: String,
        /// Whether the declaration prefix changed.
        signature_changed: bool,
        /// The declaration prefix before the change.
        from_signature: String,
    },
    /// One symbol became several, recognised by sketch coverage rather than by a
    /// stable id. The parts are the additions that together explain it.
    Split {
        /// The symbol that went away.
        from: Symbol,
        /// File that held it.
        from_path: String,
        /// What it became, in the order the parts are reported.
        into: Vec<crate::composition::Part>,
        /// How much of the removed symbol's sketch the parts explain together.
        coverage: f32,
    },
    /// Several symbols became one.
    Joined {
        /// What it was made of.
        from: Vec<crate::composition::Part>,
        /// The symbol that is there now.
        into: Symbol,
        /// File holding it.
        into_path: String,
        /// How much of the joined symbol's sketch the parts explain together.
        coverage: f32,
    },
    /// Only in the newer revision.
    Added {
        /// The symbol.
        symbol: Symbol,
        /// File holding it.
        path: String,
    },
    /// Only in the older revision.
    Removed {
        /// The symbol.
        symbol: Symbol,
        /// File that held it.
        path: String,
    },
}

/// Symbols per path.
pub type Symbols = std::collections::BTreeMap<String, Vec<Symbol>>;

/// Compares two revisions.
///
/// Fingerprints are matched first, because that is the only signal that survives
/// a symbol changing file. Whatever is left is matched by name and path, which
/// turns a changed body into a modification rather than a removal and an addition.
#[must_use]
pub fn compare(old: &Symbols, new: &Symbols) -> Vec<Change> {
    let mut newer: Vec<(String, Symbol)> = Vec::new();
    for (path, symbols) in new {
        for symbol in symbols {
            newer.push((path.clone(), symbol.clone()));
        }
    }
    let mut used = vec![false; newer.len()];

    let mut by_fingerprint: HashMap<[u8; 32], Vec<usize>> = HashMap::new();
    for (index, (_, symbol)) in newer.iter().enumerate() {
        by_fingerprint
            .entry(symbol.fingerprint)
            .or_default()
            .push(index);
    }

    let mut changes = Vec::new();
    let mut leftover: Vec<(String, Symbol)> = Vec::new();

    let mut older: Vec<(String, Symbol)> = Vec::new();
    for (path, symbols) in old {
        for symbol in symbols {
            older.push((path.clone(), symbol.clone()));
        }
    }

    // The fingerprint leaves the name out, so three functions with the same body
    // share one. Pairing them by fingerprint alone would rotate the names: editing
    // the first body would look like a chain of renames. A fingerprint that is
    // ambiguous on either side is therefore left to the name pass below, which
    // knows the symbol by where it is and what it is called.
    let mut old_count: HashMap<[u8; 32], usize> = HashMap::new();
    for (_, symbol) in &older {
        *old_count.entry(symbol.fingerprint).or_default() += 1;
    }

    for (path, symbol) in older {
        let available: Vec<usize> = by_fingerprint
            .get(&symbol.fingerprint)
            .map(|indices| {
                indices
                    .iter()
                    .copied()
                    .filter(|index| !used[*index])
                    .collect()
            })
            .unwrap_or_default();

        let unique = old_count.get(&symbol.fingerprint).copied() == Some(1)
            && by_fingerprint
                .get(&symbol.fingerprint)
                .is_some_and(|indices| indices.len() == 1);

        let candidate = available
            .iter()
            .copied()
            .find(|index| newer[*index].0 == path && newer[*index].1.name == symbol.name)
            .or_else(|| {
                available
                    .iter()
                    .copied()
                    .find(|index| newer[*index].1.name == symbol.name)
            })
            .or_else(|| {
                if unique {
                    available.first().copied()
                } else {
                    None
                }
            });

        let Some(index) = candidate else {
            leftover.push((path, symbol));
            continue;
        };
        used[index] = true;
        let (new_path, new_symbol) = &newer[index];

        if new_path == &path && new_symbol.name == symbol.name {
            continue;
        }
        if new_path != &path {
            changes.push(Change::Moved {
                symbol: new_symbol.clone(),
                from: path,
                to: new_path.clone(),
            });
        } else {
            changes.push(Change::Renamed {
                symbol: new_symbol.clone(),
                path,
                from: symbol.name,
                to: new_symbol.name.clone(),
            });
        }
    }

    // Kind is part of the key: `pub mod walk;` and `fn walk` share a name, and
    // pairing them would turn a declaration into a modification of a function.
    let mut by_name: HashMap<(String, String, Kind), usize> = HashMap::new();
    for (index, (path, symbol)) in newer.iter().enumerate() {
        if !used[index] {
            by_name.insert((path.clone(), symbol.name.clone(), symbol.kind), index);
        }
    }

    let mut still_leftover: Vec<(String, Symbol)> = Vec::new();
    for (path, symbol) in leftover {
        match by_name.remove(&(path.clone(), symbol.name.clone(), symbol.kind)) {
            Some(index) => {
                used[index] = true;
                changes.push(Change::Modified {
                    signature_changed: symbol.signature != newer[index].1.signature,
                    from_signature: symbol.signature.clone(),
                    symbol: newer[index].1.clone(),
                    path,
                });
            }
            None => still_leftover.push((path, symbol)),
        }
    }

    // Nothing matched by name: a symbol that moved or was renamed *and* edited is
    // only reachable by similarity. The pairing is computed for every candidate
    // and assigned best first, so that order does not decide the answer.
    let mut paired = vec![false; still_leftover.len()];
    if still_leftover.len() * newer.len() <= 200_000 {
        let mut candidates: Vec<(f32, usize, usize)> = Vec::new();
        for (old_index, (_, symbol)) in still_leftover.iter().enumerate() {
            for (new_index, (_, candidate)) in newer.iter().enumerate() {
                if used[new_index] {
                    continue;
                }
                let score = similarity::jaccard(&symbol.sketch, &candidate.sketch);
                if score >= similarity::THRESHOLD {
                    candidates.push((score, old_index, new_index));
                }
            }
        }
        candidates.sort_by(|a, b| {
            b.0.total_cmp(&a.0).then_with(|| {
                let a_same = still_leftover[a.1].1.kind == newer[a.2].1.kind;
                let b_same = still_leftover[b.1].1.kind == newer[b.2].1.kind;
                b_same.cmp(&a_same)
            })
        });

        for (score, old_index, new_index) in candidates {
            if paired[old_index] || used[new_index] {
                continue;
            }

            // One function that became two looks like a rewrite of one of the
            // halves plus a stray addition, because half of a function can be more
            // than 60% of it. That is only the right answer when the single
            // pairing explains what the halves do together; when the parts explain
            // clearly more, the symbol was split.
            let (path, symbol) = &still_leftover[old_index];
            let pool: Vec<(usize, String, Symbol)> = newer
                .iter()
                .enumerate()
                .filter(|(index, _)| !used[*index])
                .map(|(index, (pool_path, pool_symbol))| {
                    (index, pool_path.clone(), pool_symbol.clone())
                })
                .collect();
            let best = similarity::containment(&symbol.sketch, &newer[new_index].1.sketch);
            // The same question the other way round: several symbols that became
            // this one. The pool is what no one else has claimed.
            let older_pool: Vec<(usize, String, Symbol)> = still_leftover
                .iter()
                .enumerate()
                .filter(|(index, _)| !paired[*index])
                .map(|(index, (pool_path, pool_symbol))| {
                    (index, pool_path.clone(), pool_symbol.clone())
                })
                .collect();
            if let Some((parts, coverage)) =
                composition::explain(&newer[new_index].1.sketch, &older_pool, best)
            {
                paired[old_index] = true;
                used[new_index] = true;
                for part in &parts {
                    paired[*part] = true;
                }
                changes.push(Change::Joined {
                    from: parts
                        .iter()
                        .map(|part| {
                            composition::Part::new(
                                &still_leftover[*part].0,
                                &still_leftover[*part].1,
                            )
                        })
                        .collect(),
                    into: newer[new_index].1.clone(),
                    into_path: newer[new_index].0.clone(),
                    coverage,
                });
                continue;
            }
            if let Some((parts, coverage)) = composition::explain(&symbol.sketch, &pool, best) {
                paired[old_index] = true;
                for part in &parts {
                    used[*part] = true;
                }
                changes.push(Change::Split {
                    from: symbol.clone(),
                    from_path: path.clone(),
                    coverage,
                    into: parts
                        .iter()
                        .map(|part| composition::Part::new(&newer[*part].0, &newer[*part].1))
                        .collect(),
                });
                continue;
            }

            paired[old_index] = true;
            used[new_index] = true;
            changes.push(Change::Shifted {
                signature_changed: symbol.signature != newer[new_index].1.signature,
                from_signature: symbol.signature.clone(),
                symbol: newer[new_index].1.clone(),
                from_path: path.clone(),
                from_name: symbol.name.clone(),
                to_path: newer[new_index].0.clone(),
                similarity: score,
            });
        }
    }

    for (index, (path, symbol)) in still_leftover.into_iter().enumerate() {
        if !paired[index] {
            changes.push(Change::Removed { symbol, path });
        }
    }

    for (index, (path, symbol)) in newer.into_iter().enumerate() {
        if !used[index] {
            changes.push(Change::Added { symbol, path });
        }
    }

    // What is left as a removal and additions may be one symbol that became
    // several, or the reverse. This runs last so that it can only explain what no
    // earlier pass could.
    composition::detect(changes)
}
