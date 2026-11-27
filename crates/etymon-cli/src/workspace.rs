//! Materialising a commit into a directory, and inspecting a workspace.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_log::Log;
use etymon_refs::Head;
use etymon_repo::materialize;
use etymon_repo::tree_builder::Change;
use etymon_repo::worktree::{diff_reusing, flatten};
use etymon_workspace::{Stats, Status, Workspace};
use serde_json::json;

use crate::json;
use crate::{discover, now_seconds};

pub fn checkout(reference: &str, directory: &Path) -> Result<()> {
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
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

pub fn status(json_output: bool) -> Result<()> {
    let Some(workspace) = Workspace::find(Path::new("."))? else {
        return root_status(json_output);
    };

    let status = workspace.status()?;
    print_status(&status, json_output)?;
    Ok(())
}

/// Reports the repository's own directory against the main branch.
fn root_status(json_output: bool) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let base = Head::read_or_default(&repo.head_path())?.resolve(&log);
    let base_tree = match base {
        Some(commit) => match repo.read_object(commit)? {
            Object::Commit(commit) => Some(commit.tree),
            _ => bail!("{commit} is not a commit"),
        },
        None => None,
    };

    let now = now_seconds();
    let known = Stats::read(&repo.index_path()).trusted_before(now);
    let (changes, _scan) = diff_reusing(repo.root(), base_tree, repo.objects(), &known)?;
    let base_files = match base_tree {
        Some(tree) => flatten(tree, repo.objects())?,
        None => BTreeMap::new(),
    };

    let mut status = Status::default();
    for (path, change) in changes {
        match change {
            Change::Put { .. } if base_files.contains_key(&path) => status.modified.push(path),
            Change::Put { .. } => status.added.push(path),
            Change::Delete => status.deleted.push(path),
        }
    }
    print_status(&status, json_output)?;
    Ok(())
}

fn print_status(status: &Status, json_output: bool) -> Result<()> {
    if json_output {
        let paths = |paths: &[Vec<u8>]| {
            paths
                .iter()
                .map(|path| String::from_utf8_lossy(path).into_owned())
                .collect::<Vec<_>>()
        };
        json::emit(&json::value(
            "status",
            json!({
                "clean": status.is_empty(),
                "added": paths(&status.added),
                "modified": paths(&status.modified),
                "deleted": paths(&status.deleted),
            }),
        ))?;
        return Ok(());
    }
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
    if reference == "HEAD" {
        let head = Head::read_or_default(&repo.head_path())?;
        let oid = head
            .resolve(&log)
            .ok_or_else(|| anyhow!("HEAD does not point at a commit"))?;
        return Ok((oid, head.ref_name().unwrap_or("").to_string()));
    }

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
