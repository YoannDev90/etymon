//! The per-workspace map of changed paths.
//!
//! The overlay is client state: it records what a working directory changed
//! relative to its base commit, and nothing else. It is folded onto the base at
//! sealing time, so the log never sees a partial tree.

use std::collections::BTreeMap;

use etymon_core::header::HeaderBlock;
use etymon_core::id::Id128;
use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_repo::tree_builder::{Change, PathChanges};

use crate::Error;
use crate::backend::Backend;
use crate::hex;

/// Paths a workspace changed relative to its base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlay {
    /// Workspace identifier.
    pub workspace: Id128,
    /// Branch this workspace advances, empty when detached.
    pub branch: String,
    /// Agent that created the workspace, empty for an older one.
    pub agent: String,
    /// Commit the overlay is relative to; the zero oid means no base.
    pub base: Oid,
    /// Base whose lower tree is mounted; it stays put until the workspace is
    /// recreated, because the upper carries every difference from it.
    pub lower_base: Oid,
    /// Backend that materialises the workspace.
    pub backend: Backend,
    entries: BTreeMap<Vec<u8>, Change>,
}

impl Overlay {
    /// Creates an empty overlay.
    #[must_use]
    pub fn new(workspace: Id128, branch: impl Into<String>, base: Oid) -> Self {
        Self {
            workspace,
            branch: branch.into(),
            agent: String::new(),
            base,
            lower_base: base,
            backend: Backend::Copy,
            entries: BTreeMap::new(),
        }
    }

    /// Returns the recorded entries, sorted by path.
    #[must_use]
    pub fn entries(&self) -> &BTreeMap<Vec<u8>, Change> {
        &self.entries
    }

    /// Returns true when nothing has changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the entries in the form the tree builder consumes.
    #[must_use]
    pub fn changes(&self) -> PathChanges {
        self.entries.clone()
    }

    /// Replaces every entry.
    pub fn replace(&mut self, entries: BTreeMap<Vec<u8>, Change>) {
        self.entries = entries;
    }

    /// Encodes the overlay as a header block followed by one line per path.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut block = HeaderBlock::new();
        block.push("overlay", "1")?;
        block.push("workspace", self.workspace.to_hex())?;
        if !self.branch.is_empty() {
            block.push("branch", self.branch.clone())?;
        }
        if !self.agent.is_empty() {
            block.push("agent", self.agent.clone())?;
        }
        block.push("base", self.base.to_hex())?;
        block.push("lower", self.lower_base.to_hex())?;
        block.push("backend", self.backend.as_str())?;

        let mut out = block.encode();
        out.push(b'\n');
        for (path, change) in &self.entries {
            let line = match change {
                Change::Put { oid, mode } => {
                    format!("put {} {oid} {}\n", mode.as_byte(), hex::encode(path))
                }
                Change::Delete => format!("delete {}\n", hex::encode(path)),
            };
            out.extend_from_slice(line.as_bytes());
        }
        Ok(out)
    }

    /// Decodes an overlay, rejecting anything unknown or malformed.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (block, body) = HeaderBlock::parse(bytes)?;
        if block.get("overlay") != Some("1") {
            return Err(Error::UnsupportedOverlayVersion(
                block.get("overlay").unwrap_or("").to_string(),
            ));
        }

        let workspace = Id128::from_hex(
            block
                .get("workspace")
                .ok_or(Error::MissingField("workspace"))?,
        )?;
        let branch = block.get("branch").unwrap_or("").to_string();
        let agent = block.get("agent").unwrap_or("").to_string();
        let base = Oid::from_hex(block.get("base").ok_or(Error::MissingField("base"))?)?;
        let lower_base = block.get("lower").map_or(Ok(base), Oid::from_hex)?;
        let backend = block
            .get("backend")
            .map_or(Backend::Copy, Backend::from_name);

        let mut entries = BTreeMap::new();
        for line in body.split(|&byte| byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            let text = std::str::from_utf8(line)
                .map_err(|_| Error::MalformedEntry(String::from_utf8_lossy(line).into_owned()))?;
            let mut parts = text.split(' ');
            let (path, change) = match parts.next() {
                Some("put") => {
                    let mode = parts
                        .next()
                        .and_then(|raw| raw.parse::<u8>().ok())
                        .ok_or_else(|| Error::MalformedEntry(text.to_string()))?;
                    let oid = parts
                        .next()
                        .and_then(|raw| Oid::from_hex(raw).ok())
                        .ok_or_else(|| Error::MalformedEntry(text.to_string()))?;
                    let path = parts
                        .next()
                        .and_then(|raw| hex::decode(raw).ok())
                        .ok_or_else(|| Error::MalformedEntry(text.to_string()))?;
                    (
                        path,
                        Change::Put {
                            oid,
                            mode: EntryMode::from_byte(mode)?,
                        },
                    )
                }
                Some("delete") => {
                    let path = parts
                        .next()
                        .and_then(|raw| hex::decode(raw).ok())
                        .ok_or_else(|| Error::MalformedEntry(text.to_string()))?;
                    (path, Change::Delete)
                }
                _ => return Err(Error::MalformedEntry(text.to_string())),
            };
            if parts.next().is_some() {
                return Err(Error::MalformedEntry(text.to_string()));
            }
            entries.insert(path, change);
        }

        Ok(Self {
            workspace,
            branch,
            agent,
            base,
            lower_base,
            backend,
            entries,
        })
    }
}
