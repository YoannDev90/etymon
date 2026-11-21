//! What changed between two revisions, in symbols rather than in lines.

use std::collections::HashMap;

use crate::{Kind, Symbol};

/// One symbol that changed between two revisions.
#[derive(Clone, Debug, PartialEq, Eq)]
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
        /// Name it had.
        from: String,
        /// Name it has.
        to: String,
    },
    /// Same place, same name, different content.
    Modified {
        /// The symbol, as it is now.
        symbol: Symbol,
        /// File holding it.
        path: String,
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

    for (path, symbol) in older {
        let candidate = by_fingerprint
            .get(&symbol.fingerprint)
            .and_then(|indices| indices.iter().copied().find(|index| !used[*index]));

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

    for (path, symbol) in leftover {
        match by_name.remove(&(path.clone(), symbol.name.clone(), symbol.kind)) {
            Some(index) => {
                used[index] = true;
                changes.push(Change::Modified {
                    symbol: newer[index].1.clone(),
                    path,
                });
            }
            None => changes.push(Change::Removed { symbol, path }),
        }
    }

    for (index, (path, symbol)) in newer.into_iter().enumerate() {
        if !used[index] {
            changes.push(Change::Added { symbol, path });
        }
    }

    changes
}
