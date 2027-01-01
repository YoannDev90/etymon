//! What two branches did to the same symbols.
//!
//! A line-based merge sees two hunks and calls it a conflict; it cannot see that
//! one branch renamed a function while the other edited its body, because after the
//! rename there is nothing left to line up. Comparing against the common ancestor
//! symbol by symbol does see it.

use std::collections::{BTreeMap, HashMap};

use crate::compare::{Change, Symbols, compare};
use crate::symbol::Symbol;

/// What to make of a symbol both branches touched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Both branches made the same change.
    Agreed,
    /// Both edited the symbol in place. A text merge can usually take it from here.
    BothEdited,
    /// Both changed the declaration prefix to different shapes. A text merge can
    /// combine the bodies but not the callers each side wrote for.
    Signature,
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
    /// Whether this branch changed the declaration prefix.
    signature_changed: bool,
    /// The declaration prefix after this branch, or the removed one.
    signature: String,
}

impl Touch {
    fn same_as(&self, other: &Self) -> bool {
        self.verb == other.verb && self.new == other.new && self.fingerprint == other.fingerprint
    }

    fn verdict_against(&self, other: &Self) -> Verdict {
        if self.same_as(other) {
            Verdict::Agreed
        } else if self.verb == "modified"
            && other.verb == "modified"
            && self.signature_changed
            && other.signature_changed
            && self.signature != other.signature
        {
            Verdict::Signature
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

    // One change can answer for several touches: a split names one per part, and
    // they all share the symbol it came from. Comparing the groups as groups is what
    // keeps "we both split it the same way" apart from "we split it differently",
    // instead of pairing every part on one side with every part on the other.
    let mut ours_by_base: BTreeMap<&(String, String), Vec<&Touch>> = BTreeMap::new();
    for touch in &ours {
        if let Some(base) = touch.base.as_ref() {
            ours_by_base.entry(base).or_default().push(touch);
        }
    }
    let mut theirs_by_base: BTreeMap<&(String, String), Vec<&Touch>> = BTreeMap::new();
    for touch in &theirs {
        if let Some(base) = touch.base.as_ref() {
            theirs_by_base.entry(base).or_default().push(touch);
        }
    }

    for (base, ours_group) in &ours_by_base {
        let Some(theirs_group) = theirs_by_base.get(base) else {
            continue;
        };
        seen.push((*base).clone());
        found.extend(pair(ours_group, theirs_group));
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

/// Pairs the touches of one symbol, pairing what agrees first.
///
/// Identical touches are `Agreed`; touches that land on the same new name are
/// compared as one; whatever is left on both sides is one `Structural` conflict
/// that names every leftover, because "ours reshaped it into three parts, theirs
/// into two" is one disagreement, not five.
fn pair(ours: &[&Touch], theirs: &[&Touch]) -> Vec<Conflict> {
    let mut used = vec![false; theirs.len()];
    let mut left_ours: Vec<&Touch> = Vec::new();
    let mut found: Vec<Conflict> = Vec::new();

    for touch in ours {
        match theirs
            .iter()
            .enumerate()
            .position(|(index, other)| !used[index] && touch.same_as(other))
        {
            Some(index) => {
                used[index] = true;
                found.push(conflict(touch, theirs[index], Verdict::Agreed));
            }
            None => left_ours.push(touch),
        }
    }

    let mut left_theirs: Vec<&Touch> = Vec::new();
    for touch in left_ours {
        match theirs.iter().enumerate().position(|(index, other)| {
            !used[index] && touch.new.is_some() && touch.new == other.new
        }) {
            Some(index) => {
                used[index] = true;
                found.push(conflict(
                    touch,
                    theirs[index],
                    touch.verdict_against(theirs[index]),
                ));
            }
            None => left_theirs.push(touch),
        }
    }

    if !left_theirs.is_empty() {
        let rest: Vec<&Touch> = theirs
            .iter()
            .enumerate()
            .filter(|(index, _)| !used[*index])
            .map(|(_, touch)| *touch)
            .collect();
        if !rest.is_empty() {
            let first = left_theirs[0];
            let verdict = if rest.len() == 1 {
                first.verdict_against(rest[0])
            } else {
                Verdict::Structural
            };
            found.push(Conflict {
                symbol: first.symbol.clone(),
                ours: join(&left_theirs),
                theirs: join(&rest),
                verdict,
            });
        }
    }

    found
}

fn join(touches: &[&Touch]) -> String {
    touches
        .iter()
        .map(|touch| touch.detail.as_str())
        .collect::<Vec<_>>()
        .join("; ")
}

fn conflict(ours: &Touch, theirs: &Touch, verdict: Verdict) -> Conflict {
    Conflict {
        symbol: ours.symbol.clone(),
        ours: ours.detail.clone(),
        theirs: theirs.detail.clone(),
        verdict,
    }
}

/// Everything one branch did, as a list of touches.
fn touches(base: &Symbols, side: &Symbols) -> Vec<Touch> {
    compare(base, side)
        .into_iter()
        .flat_map(|change| match change {
            Change::Added { symbol, path } => vec![Touch {
                base: None,
                new: Some((path.clone(), symbol.name.clone())),
                verb: "added",
                detail: format!("added in {path}"),
                symbol: label(&symbol),
                fingerprint: symbol.fingerprint,
                signature_changed: false,
                signature: symbol.signature.clone(),
            }],
            Change::Removed { symbol, path } => vec![Touch {
                base: Some((path.clone(), symbol.name.clone())),
                new: None,
                verb: "removed",
                detail: format!("removed from {path}"),
                symbol: label(&symbol),
                fingerprint: symbol.fingerprint,
                signature_changed: false,
                signature: symbol.signature.clone(),
            }],
            Change::Modified {
                symbol,
                path,
                signature_changed,
                ..
            } => vec![Touch {
                base: Some((path.clone(), symbol.name.clone())),
                new: Some((path.clone(), symbol.name.clone())),
                verb: "modified",
                detail: if signature_changed {
                    format!("modified in {path} (signature)")
                } else {
                    format!("modified in {path}")
                },
                symbol: label(&symbol),
                fingerprint: symbol.fingerprint,
                signature_changed,
                signature: symbol.signature.clone(),
            }],
            Change::Renamed {
                symbol,
                path,
                from,
                to,
            } => vec![Touch {
                base: Some((path.clone(), from.clone())),
                new: Some((path.clone(), to.clone())),
                verb: "renamed",
                detail: format!("renamed {from} → {to} in {path}"),
                symbol: label(&symbol),
                fingerprint: symbol.fingerprint,
                signature_changed: false,
                signature: symbol.signature.clone(),
            }],
            Change::Moved { symbol, from, to } => vec![Touch {
                base: Some((from.clone(), symbol.name.clone())),
                new: Some((to.clone(), symbol.name.clone())),
                verb: "moved",
                detail: format!("moved {from} → {to}"),
                symbol: label(&symbol),
                fingerprint: symbol.fingerprint,
                signature_changed: false,
                signature: symbol.signature.clone(),
            }],
            Change::Shifted {
                symbol,
                from_path,
                from_name,
                to_path,
                similarity,
                signature_changed,
                ..
            } => vec![Touch {
                base: Some((from_path.clone(), from_name.clone())),
                new: Some((to_path.clone(), symbol.name.clone())),
                verb: "moved",
                detail: format!(
                    "moved {from_path} → {to_path} and rewrote it ({}% similar){}",
                    (similarity * 100.0).round() as u32,
                    if signature_changed { ", signature" } else { "" }
                ),
                symbol: label(&symbol),
                fingerprint: symbol.fingerprint,
                signature_changed,
                signature: symbol.signature.clone(),
            }],
            Change::Split {
                from,
                from_path,
                into,
                ..
            } => into
                .iter()
                .map(|part| Touch {
                    base: Some((from_path.clone(), from.name.clone())),
                    new: Some((part.path.clone(), part.symbol.name.clone())),
                    verb: "split",
                    detail: format!(
                        "split into {} parts ({}) in {from_path}",
                        into.len(),
                        part.symbol.name
                    ),
                    symbol: label(&from),
                    fingerprint: from.fingerprint,
                    signature_changed: false,
                    signature: from.signature.clone(),
                })
                .collect::<Vec<Touch>>(),
            Change::Joined {
                from,
                into,
                into_path,
                ..
            } => from
                .iter()
                .map(|part| Touch {
                    base: Some((part.path.clone(), part.symbol.name.clone())),
                    new: Some((into_path.clone(), into.name.clone())),
                    verb: "joined",
                    detail: format!(
                        "joined {} parts into {} in {into_path}",
                        from.len(),
                        into.name
                    ),
                    symbol: label(part_symbol(part)),
                    fingerprint: part.symbol.fingerprint,
                    signature_changed: false,
                    signature: part.symbol.signature.clone(),
                })
                .collect::<Vec<Touch>>(),
        })
        .collect()
}

fn part_symbol(part: &crate::composition::Part) -> &Symbol {
    &part.symbol
}

fn label(symbol: &Symbol) -> String {
    format!("{} {}", symbol.kind.as_str(), symbol.name)
}
