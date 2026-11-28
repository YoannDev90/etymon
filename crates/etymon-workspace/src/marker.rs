//! The marker that ties a directory to its workspace.

use std::fs;
use std::path::{Path, PathBuf};

use etymon_core::header::HeaderBlock;
use etymon_core::id::Id128;
use etymon_core::oid::Oid;
use etymon_storage::atomic_write;

use crate::Error;
use crate::backend::Backend;

/// What a working directory records about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    /// Workspace identifier.
    pub workspace: Id128,
    /// Repository holding the workspace state.
    pub repo: PathBuf,
    /// Branch the workspace advances, empty when detached.
    pub branch: String,
    /// Agent that created the workspace.
    pub agent: String,
    /// Commit the workspace is relative to.
    pub base: Oid,
    /// Materialisation backend.
    pub backend: Backend,
}

impl Marker {
    /// Reads the marker in `directory`, if any.
    pub fn read(directory: &Path) -> Result<Option<Self>, Error> {
        let path = directory.join(etymon_repo::worktree::MARKER);
        match fs::read(&path) {
            Ok(bytes) => {
                let (block, _) = HeaderBlock::parse(&bytes)?;
                let workspace = Id128::from_hex(
                    block
                        .get("workspace")
                        .ok_or(Error::MissingField("workspace"))?,
                )?;
                let repo = block.get("repo").ok_or(Error::MissingField("repo"))?;
                let base = match block.get("base") {
                    Some(base) => Oid::from_hex(base)?,
                    None => Oid::ZERO,
                };
                Ok(Some(Self {
                    workspace,
                    repo: PathBuf::from(repo),
                    branch: block.get("branch").unwrap_or("").to_string(),
                    agent: block.get("agent").unwrap_or("").to_string(),
                    base,
                    backend: block
                        .get("backend")
                        .map_or(Backend::Copy, Backend::from_name),
                }))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// Writes the marker into `directory`.
    pub fn write(&self, directory: &Path) -> Result<(), Error> {
        let mut block = HeaderBlock::new();
        block.push("workspace", self.workspace.to_hex())?;
        block.push("repo", self.repo.to_string_lossy().into_owned())?;
        block.push("base", self.base.to_hex())?;
        if !self.branch.is_empty() {
            block.push("branch", self.branch.clone())?;
        }
        if !self.agent.is_empty() {
            block.push("agent", self.agent.clone())?;
        }
        block.push("backend", self.backend.as_str())?;
        atomic_write(
            &directory.join(etymon_repo::worktree::MARKER),
            &block.encode(),
        )?;
        Ok(())
    }
}
