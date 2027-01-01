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
    /// Branch and tag tips, including GC epoch refs.
    pub refs: BTreeMap<String, Oid>,
    /// Known changes.
    pub changes: BTreeMap<ChangeId, ChangeState>,
    /// Principal that created each change.
    pub attribution: BTreeMap<ChangeId, String>,
    /// Policy values set by the log.
    pub policy: BTreeMap<String, String>,
    /// Signature of the most recent audit checkpoint, if any.
    pub last_checkpoint: Option<[u8; 64]>,
}

impl State {
    /// Hashes the state canonically, for deterministic replay checks.
    ///
    /// The hash covers the sequence, the leader epoch, the last audit checkpoint,
    /// every ref (including GC epoch refs), every change, each change's creator
    /// and every policy value, in their sorted map order. It is not an object id:
    /// it names a state, not a stored object.
    #[must_use]
    pub fn hash(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"etymon.state.v1");
        hasher.update(&self.sequence.to_le_bytes());
        hasher.update(&self.epoch.to_le_bytes());
        match self.last_checkpoint {
            Some(signature) => {
                hasher.update(&[1]);
                hasher.update(&signature);
            }
            None => {
                hasher.update(&[0]);
            }
        }

        hasher.update(&(self.refs.len() as u64).to_le_bytes());
        for (name, oid) in &self.refs {
            hasher.update(&(name.len() as u64).to_le_bytes());
            hasher.update(name.as_bytes());
            hasher.update(oid.as_bytes());
        }

        hasher.update(&(self.changes.len() as u64).to_le_bytes());
        for (change, state) in &self.changes {
            hasher.update(change.as_bytes());
            hasher.update(state.base.as_bytes());
            match state.sealed {
                Some(commit) => {
                    hasher.update(&[1]);
                    hasher.update(commit.as_bytes());
                }
                None => {
                    hasher.update(&[0]);
                }
            }
        }

        hasher.update(&(self.attribution.len() as u64).to_le_bytes());
        for (change, actor) in &self.attribution {
            hasher.update(change.as_bytes());
            hasher.update(&(actor.len() as u64).to_le_bytes());
            hasher.update(actor.as_bytes());
        }

        hasher.update(&(self.policy.len() as u64).to_le_bytes());
        for (key, value) in &self.policy {
            hasher.update(&(key.len() as u64).to_le_bytes());
            hasher.update(key.as_bytes());
            hasher.update(&(value.len() as u64).to_le_bytes());
            hasher.update(value.as_bytes());
        }

        hasher.finalize().into()
    }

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
                    self.attribution.insert(*change, entry.actor.clone());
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
                Operation::PolicySet { key, value } => {
                    crate::validate_policy(key, value)?;
                    self.policy.insert(key.clone(), value.clone());
                }
                // The move an undo makes is the `ref.updated` beside it; the
                // operation itself changes no state.
                Operation::Undo { .. } => {}
                Operation::AuditCheckpoint {
                    sequence,
                    state: _attested,
                    key: _,
                    previous,
                    signature,
                } => {
                    let expected = entry.sequence.saturating_sub(1);
                    if *sequence != expected {
                        return Err(Error::AuditSequence {
                            expected,
                            found: *sequence,
                        });
                    }
                    let known = self.last_checkpoint.unwrap_or([0; 64]);
                    if previous.0 != known {
                        return Err(Error::AuditChain {
                            sequence: entry.sequence,
                        });
                    }
                    self.last_checkpoint = Some(signature.0);
                }
            }
        }

        self.sequence = entry.sequence;
        self.epoch = entry.epoch;
        Ok(())
    }
}
