//! The state machine replayed from the log.
//!
//! Refs and changes are views over the log, never files of their own. Applying
//! an entry is atomic: either every operation in it takes effect, or none does.

use std::collections::BTreeMap;

use etymon_core::oid::Oid;

use crate::{ChangeId, Entry, Error, Operation};

/// What the log says about one change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeState {
    /// Commit the change started from; the zero oid means no base.
    pub base: Oid,
    /// Commit the change was sealed into, if it has been sealed.
    pub sealed: Option<Oid>,
}

/// The state derived from a log prefix.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// Last applied sequence number, zero before the first entry.
    pub sequence: u64,
    /// Current leader epoch.
    pub epoch: u64,
    /// Branch and tag tips.
    pub refs: BTreeMap<String, Oid>,
    /// Known changes.
    pub changes: BTreeMap<ChangeId, ChangeState>,
}

impl State {
    /// Applies an entry, leaving the state untouched if any operation is invalid.
    pub fn apply(&mut self, entry: &Entry) -> Result<(), Error> {
        let mut next = self.clone();
        next.apply_in_place(entry)?;
        *self = next;
        Ok(())
    }

    fn apply_in_place(&mut self, entry: &Entry) -> Result<(), Error> {
        let expected = self.sequence + 1;
        if entry.sequence != expected {
            return Err(Error::SequenceGap {
                expected,
                found: entry.sequence,
            });
        }
        if entry.epoch < self.epoch {
            return Err(Error::EpochRegression {
                previous: self.epoch,
                found: entry.epoch,
            });
        }

        for operation in &entry.operations {
            match operation {
                Operation::ChangeCreated { change, base } => {
                    if self.changes.contains_key(change) {
                        return Err(Error::DuplicateChange(*change));
                    }
                    self.changes.insert(
                        *change,
                        ChangeState {
                            base: *base,
                            sealed: None,
                        },
                    );
                }
                Operation::ChangeSealed { change, commit } => {
                    let state = self
                        .changes
                        .get_mut(change)
                        .ok_or(Error::UnknownChange(*change))?;
                    if state.sealed.is_some() {
                        return Err(Error::AlreadySealed(*change));
                    }
                    state.sealed = Some(*commit);
                }
                Operation::RefUpdated { name, old, new } => {
                    crate::validate_ref_name(name)?;
                    let current = self.refs.get(name).copied().unwrap_or(Oid::ZERO);
                    if current != *old {
                        return Err(Error::RefMismatch {
                            name: name.clone(),
                            expected: *old,
                            found: current,
                        });
                    }
                    if *new == Oid::ZERO {
                        self.refs.remove(name);
                    } else {
                        self.refs.insert(name.clone(), *new);
                    }
                }
            }
        }

        self.sequence = entry.sequence;
        self.epoch = entry.epoch;
        Ok(())
    }
}
