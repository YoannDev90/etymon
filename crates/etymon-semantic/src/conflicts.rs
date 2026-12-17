//! What two branches did to the same symbols.
//!
//! A line-based merge sees two hunks and calls it a conflict; it cannot see that
//! one branch renamed a function while the other edited its body, because after the
//! rename there is nothing left to line up. Comparing against the common ancestor
//! symbol by symbol does see it.

use std::collections::HashMap;

use crate::compare::{Change, Symbols, compare};
use crate::symbol::Symbol;

/// What to make of a symbol both branches touched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Both branches made the same change.
    Agreed,
    /// Both edited the symbol in place. A text merge can usually take it from here.
    BothEdited,
    /// The branches disagree about the shape of the symbol: renamed here, edited
    /// there, removed here, added there. No line merge can settle that.
    Structural,
}

impl Verdict {
    /// Whether a text merge can be trusted with this pair.
    #[must_use]
    pub fn text_can_merge(self) -> bool {
        matches!(self, Self::Agreed | Self::BothEdited)
    }
}

/// A symbol both branches touched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// The symbol, as "kind name".
    pub symbol: String,
    /// What the first branch did.
    pub ours: String,
    /// What the second branch did.
    pub theirs: String,
    /// What to make of the pair.
    pub verdict: Verdict,
}

/// One branch's work on one symbol.
#[derive(Clone, Debug)]
struct Touch {
    /// Identity in the common ancestor, when the symbol existed there.
    base: Option<(String, String)>,
    /// Identity after this branch, when the symbol still exists.
    new: Option<(String, String)>,
    /// What kind of thing happened.
    verb: &'static str,
    /// How to say it.
    detail: String,
    /// The symbol as "kind name".
    symbol: String,
    /// Fingerprint of the resulting body, or of the removed one.
    fingerprint: [u8; 32],
}

impl Touch {
    fn same_as(&self, other: &Self) -> bool {
        self.verb == other.verb && self.new == other.new && self.fingerprint == other.fingerprint
    }

    fn verdict_against(&self, other: &Self) -> Verdict {
        if self.same_as(other) {
            Verdict::Agreed
        } else if self.verb == "modified" && other.verb == "modified" {
            Verdict::BothEdited
        } else {
            Verdict::Structural
        }
    }
}

/// Compares what two branches did to the same symbols, against their common ancestor.
///
/// The result is ordered by symbol name, and includes the changes both branches made
/// identically, because a caller showing "3 conflicts" should not count those.
#[must_use]
pub fn conflicts(base: &Symbols, ours: &Symbols, theirs: &Symbols) -> Vec<Conflict> {
    let ours = touches(base, ours);
    let theirs = touches(base, theirs);

    let mut found: Vec<Conflict> = Vec::new();
    let mut seen: Vec<(String, String)> = Vec::new();

    let theirs_by_base: HashMap<&(String, String), &Touch> = theirs
        .iter()
        .filter_map(|touch| touch.base.as_ref().map(|base| (base, touch)))
        .collect();

    for touch in &ours {
        let Some(base) = touch.base.as_ref() else {
            continue;
        };
        let Some(other) = theirs_by_base.get(base) else {
            continue;
        };

        seen.push(base.clone());
        found.push(Conflict {
            symbol: touch.symbol.clone(),
            ours: touch.detail.clone(),
            theirs: other.detail.clone(),
            verdict: touch.verdict_against(other),
        });
    }

    // Two branches can also land on the same identity without sharing a base symbol:
    // both added a function of the same name, or moved two symbols to the same place.
    let theirs_by_new: HashMap<&(String, String), &Touch> = theirs
        .iter()
        .filter_map(|touch| touch.new.as_ref().map(|new| (new, touch)))
        .collect();

    for touch in &ours {
        let Some(new) = touch.new.as_ref() else {
            continue;
        };
        if touch.base.as_ref().is_some_and(|base| seen.contains(base)) {
            continue;
        }
        let Some(other) = theirs_by_new.get(new) else {
            continue;
        };
        if touch.base.is_some() && touch.base == other.base {
            continue;
        }

        found.push(Conflict {
            symbol: touch.symbol.clone(),
            ours: touch.detail.clone(),
            theirs: other.detail.clone(),
            verdict: touch.verdict_against(other),
        });
    }

    found.sort_by(|left, right| (&left.symbol, &left.ours).cmp(&(&right.symbol, &right.ours)));
    found
}

/// Everything one branch did, as a list of touches.
fn touches(base: &Symbols, side: &Symbols) -> Vec<Touch> {
    compare(base, side)
        .into_iter()
        .map(|change| match change {
            Change::Added { symbol, path } => Touch {
                base: None,
                new: Some((path.clone(), symbol.name.clone())),
                verb: "added",
                detail: format!("added in {path}"),
                symbol: label(&symbol),
                fingerprint: symbol.fingerprint,
            },
            Change::Removed { symbol, path } => Touch {
                base: Some((path.clone(), symbol.name.clone())),
                new: None,
                verb: "removed",
                detail: format!("removed from {path}"),
                symbol: label(&symbol),
                fingerprint: symbol.fingerprint,
            },
            Change::Modified { symbol, path, .. } => Touch {
                base: Some((path.clone(), symbol.name.clone())),
                new: Some((path.clone(), symbol.name.clone())),
                verb: "modified",
                detail: format!("modified in {path}"),
                symbol: label(&symbol),
                fingerprint: symbol.fingerprint,
            },
            Change::Renamed {
                symbol,
                path,
                from,
                to,
            } => Touch {
                base: Some((path.clone(), from.clone())),
                new: Some((path.clone(), to.clone())),
                verb: "renamed",
                detail: format!("renamed {from} → {to} in {path}"),
                symbol: label(&symbol),
                fingerprint: symbol.fingerprint,
            },
            Change::Moved { symbol, from, to } => Touch {
                base: Some((from.clone(), symbol.name.clone())),
                new: Some((to.clone(), symbol.name.clone())),
                verb: "moved",
                detail: format!("moved {from} → {to}"),
                symbol: label(&symbol),
                fingerprint: symbol.fingerprint,
            },
            Change::Shifted {
                symbol,
                from_path,
                from_name,
                to_path,
                similarity,
                ..
            } => Touch {
                base: Some((from_path.clone(), from_name.clone())),
                new: Some((to_path.clone(), symbol.name.clone())),
                verb: "moved",
                detail: format!(
                    "moved {from_path} → {to_path} and rewrote it ({}% similar)",
                    (similarity * 100.0).round() as u32
                ),
                symbol: label(&symbol),
                fingerprint: symbol.fingerprint,
            },
        })
        .collect()
}

fn label(symbol: &Symbol) -> String {
    format!("{} {}", symbol.kind.as_str(), symbol.name)
}
