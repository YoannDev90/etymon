//! Materialising a commit into a directory, and inspecting a workspace.

use std::fs;
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_log::Log;
use etymon_repo::materialize;
use etymon_workspace::Workspace;

use crate::discover;

pub fn checkout(reference: &str, directory: &Path) -> Result<()> {
    let repo = discover()?;
    let (commit_oid, branch) = resolve(&repo, reference)?;

    let Object::Commit(commit) = repo.read_object(commit_oid)? else {
        bail!("{commit_oid} is not a commit");
    };

    ensure_empty(directory)?;
    let stats = materialize(commit.tree, directory, repo.objects())?;
    Workspace::create(&repo, directory, commit_oid, &branch)?;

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

pub fn status() -> Result<()> {
    let Some(workspace) = Workspace::find(Path::new("."))? else {
        bail!("not inside a workspace");
    };

    let status = workspace.status()?;
    for path in &status.added {
        println!("A {}", String::from_utf8_lossy(path));
    }
    for path in &status.modified {
        println!("M {}", String::from_utf8_lossy(path));
    }
    for path in &status.deleted {
        println!("D {}", String::from_utf8_lossy(path));
    }
    if status.is_empty() {
        println!("clean");
    }
    Ok(())
}

pub fn resolve(repo: &etymon_repo::Repo, reference: &str) -> Result<(Oid, String)> {
    if let Ok(oid) = Oid::from_hex(reference) {
        return Ok((oid, String::new()));
    }

    let log = Log::open(repo.log_dir())?;
    let state = log.state();

    let branch = format!("refs/heads/{reference}");
    if let Some(oid) = state.refs.get(&branch) {
        return Ok((*oid, branch));
    }
    let tag = format!("refs/tags/{reference}");
    if let Some(oid) = state.refs.get(&tag) {
        return Ok((*oid, String::new()));
    }
    Err(anyhow!("unknown ref {reference}"))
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
