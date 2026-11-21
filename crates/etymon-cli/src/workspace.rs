//! Materialising a commit into a directory.

use std::fs;
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_log::Log;
use etymon_repo::materialize;

use crate::discover;

pub fn checkout(reference: &str, directory: &Path) -> Result<()> {
    let repo = discover()?;
    let commit_oid = resolve(&repo, reference)?;

    let Object::Commit(commit) = repo.read_object(commit_oid)? else {
        bail!("{commit_oid} is not a commit");
    };

    ensure_empty(directory)?;
    let stats = materialize(commit.tree, directory, repo.objects())?;

    println!(
        "checked out {} into {}: {} files, {} directories, {} symlinks, {} bytes",
        &commit_oid.to_hex()[..16],
        directory.display(),
        stats.files,
        stats.directories,
        stats.symlinks,
        stats.bytes
    );
    Ok(())
}

fn resolve(repo: &etymon_repo::Repo, reference: &str) -> Result<Oid> {
    if let Ok(oid) = Oid::from_hex(reference) {
        return Ok(oid);
    }
    let log = Log::open(repo.log_dir())?;
    let state = log.state();
    state
        .refs
        .get(&format!("refs/heads/{reference}"))
        .or_else(|| state.refs.get(&format!("refs/tags/{reference}")))
        .copied()
        .ok_or_else(|| anyhow!("unknown ref {reference}"))
}

fn ensure_empty(directory: &Path) -> Result<()> {
    if !directory.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_name() == ".etymon" {
            continue;
        }
        bail!("{} is not empty", directory.display());
    }
    Ok(())
}
