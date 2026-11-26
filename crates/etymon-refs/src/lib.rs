//! Reference views and reflog over the operation log.
//!
//! A ref is never a file of its own: it is the projection of the `ref.updated`
//! operations in the log. This crate makes that projection explicit and derives
//! the reflog from the same entries. `HEAD` is the one local exception: it says
//! which ref a checkout follows, and is written by the checkout rather than by
//! the log.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use etymon_core::oid::Oid;
use etymon_log::{Entry, Log, Operation, validate_ref_name};
use etymon_storage::atomic_write;

/// The branch `init` checks out.
pub const MAIN: &str = "refs/heads/main";

/// Errors from the ref projection and the local `HEAD` file.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The file could not be read or written.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// `HEAD` does not say `ref: <name>` or a full object id.
    #[error("invalid HEAD: {0}")]
    InvalidHead(String),
    /// A symbolic `HEAD` names a ref the grammar rejects.
    #[error("invalid HEAD ref: {0}")]
    InvalidRef(String),
    /// A ref name is invalid.
    #[error("invalid ref name: {0}")]
    InvalidRefName(String),
}

/// What a checkout follows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Head {
    /// A symbolic ref, normally `refs/heads/<branch>`.
    Symbolic(String),
    /// A raw commit id, when no branch is checked out.
    Detached(Oid),
}

impl Head {
    /// Reads `HEAD`, returning the default symbolic main ref when the file is absent.
    pub fn read_or_default(path: &Path) -> Result<Self, Error> {
        match fs::read(path) {
            Ok(bytes) => Self::decode(&bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(Self::Symbolic(MAIN.to_string()))
            }
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// Parses the single-line `HEAD` file.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let text =
            std::str::from_utf8(bytes).map_err(|_| Error::InvalidHead("not UTF-8".to_string()))?;
        let line = text
            .strip_suffix('\n')
            .ok_or_else(|| Error::InvalidHead("missing final newline".to_string()))?;
        if line.contains('\n') || line.contains('\r') {
            return Err(Error::InvalidHead(line.to_string()));
        }
        if let Some(name) = line.strip_prefix("ref: ") {
            validate_ref_name(name).map_err(|_| Error::InvalidRef(name.to_string()))?;
            return Ok(Self::Symbolic(name.to_string()));
        }
        let oid = Oid::from_hex(line).map_err(|_| Error::InvalidHead(line.to_string()))?;
        if oid.to_hex() != line {
            return Err(Error::InvalidHead(line.to_string()));
        }
        Ok(Self::Detached(oid))
    }

    /// Encodes `HEAD` with one final newline.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let text = match self {
            Self::Symbolic(name) => format!("ref: {name}\n"),
            Self::Detached(oid) => format!("{oid}\n"),
        };
        text.into_bytes()
    }

    /// Writes `HEAD` atomically.
    pub fn write(&self, path: &Path) -> Result<(), Error> {
        atomic_write(path, &self.encode())?;
        Ok(())
    }

    /// Returns the branch name when `HEAD` is symbolic and points into `refs/heads/`.
    #[must_use]
    pub fn branch(&self) -> Option<&str> {
        let Self::Symbolic(name) = self else {
            return None;
        };
        name.strip_prefix("refs/heads/")
    }

    /// Returns the ref name when `HEAD` is symbolic.
    #[must_use]
    pub fn ref_name(&self) -> Option<&str> {
        match self {
            Self::Symbolic(name) => Some(name),
            Self::Detached(_) => None,
        }
    }

    /// Resolves `HEAD` against the log's current ref projection.
    #[must_use]
    pub fn resolve(&self, log: &Log) -> Option<Oid> {
        match self {
            Self::Symbolic(name) => log.state().refs.get(name).copied(),
            Self::Detached(oid) => Some(*oid),
        }
    }
}

/// One ref movement, with the entry that caused it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflogEntry {
    /// Full ref name.
    pub name: String,
    /// Value before the movement; zero means absent.
    pub old: Oid,
    /// Value after the movement.
    pub new: Oid,
    /// Principal that wrote the entry.
    pub actor: String,
    /// Entry time, seconds since the Unix epoch.
    pub time: i64,
    /// Log sequence number.
    pub sequence: u64,
}

/// The current refs, as projected by the log.
#[must_use]
pub fn refs(log: &Log) -> &BTreeMap<String, Oid> {
    &log.state().refs
}

/// Returns the reflog for one ref, or for every ref when `name` is `None`.
///
/// Entries are newest first, which is the order a person reads them in.
#[must_use]
pub fn reflog(log: &Log, name: Option<&str>) -> Vec<ReflogEntry> {
    let mut entries: Vec<ReflogEntry> = log
        .entries()
        .iter()
        .flat_map(|entry| reflog_of_entry(entry, name))
        .collect();
    entries.reverse();
    entries
}

fn reflog_of_entry(entry: &Entry, name: Option<&str>) -> Vec<ReflogEntry> {
    entry
        .operations
        .iter()
        .filter_map(|operation| {
            let Operation::RefUpdated {
                name: updated,
                old,
                new,
            } = operation
            else {
                return None;
            };
            if name.is_some_and(|wanted| wanted != updated) {
                return None;
            }
            Some(ReflogEntry {
                name: updated.clone(),
                old: *old,
                new: *new,
                actor: entry.actor.clone(),
                time: entry.time,
                sequence: entry.sequence,
            })
        })
        .collect()
}

/// Resolves a short branch or tag name, or a full ref name, to a full ref name.
pub fn full_ref_name(name: &str) -> Result<String, Error> {
    if name.starts_with("refs/") {
        validate_ref_name(name).map_err(|_| Error::InvalidRefName(name.to_string()))?;
        return Ok(name.to_string());
    }
    for prefix in ["refs/heads/", "refs/tags/"] {
        let candidate = format!("{prefix}{name}");
        if validate_ref_name(&candidate).is_ok() {
            return Ok(candidate);
        }
    }
    Err(Error::InvalidRefName(name.to_string()))
}
