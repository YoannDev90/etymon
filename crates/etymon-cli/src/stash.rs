//! Saving and restoring worktree changes.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use etymon_core::oid::Oid;
use etymon_log::Log;
use etymon_refs::Head;
use etymon_repo::worktree::diff_with;
use etymon_repo::{Repo, create_commit, fold, sync_tree};
use serde_json::{Value, json};

use crate::semantic::tree_of;
use crate::stage::Stage;
use crate::switch::move_ref;
use crate::{StashAction, discover, identity_from_env};

#[derive(Clone, Debug)]
struct Stash {
    oid: Oid,
    base: Oid,
    message: String,
}

#[derive(Clone, Debug, Default)]
struct Stack {
    entries: Vec<Stash>,
}

fn stack_path(repo: &Repo) -> PathBuf {
    Repo::metadata_dir(repo.root()).join("stash")
}

impl Stack {
    fn read(repo: &Repo) -> Result<Self> {
        let path = stack_path(repo);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        let value: Value =
            serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))?;
        let mut entries = Vec::new();
        for entry in value["entries"].as_array().cloned().unwrap_or_default() {
            entries.push(Stash {
                oid: Oid::from_hex(entry["oid"].as_str().context("stash oid")?)?,
                base: Oid::from_hex(entry["base"].as_str().context("stash base")?)?,
                message: entry["message"].as_str().unwrap_or("WIP").to_string(),
            });
        }
        Ok(Self { entries })
    }

    fn write(&self, repo: &Repo) -> Result<()> {
        let path = stack_path(repo);
        if self.entries.is_empty() {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            return Ok(());
        }
        let entries: Vec<Value> = self
            .entries
            .iter()
            .map(|stash| {
                json!({
                    "oid": stash.oid.to_hex(),
                    "base": stash.base.to_hex(),
                    "message": stash.message,
                })
            })
            .collect();
        let bytes = serde_json::to_vec(&json!({"version": 1, "entries": entries}))?;
        etymon_storage::atomic_write(&path, &bytes)?;
        Ok(())
    }
}

fn head_commit(repo: &Repo, log: &Log) -> Result<Oid> {
    Head::read_or_default(&repo.head_path())?
        .resolve(log)
        .ok_or_else(|| anyhow::anyhow!("HEAD does not point at a commit"))
}

/// Saves the worktree and stage changes, then resets the worktree to HEAD.
pub fn push(message: Option<&str>) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let head = head_commit(&repo, &log)?;
    let head_tree = tree_of(&repo, head)?;
    let mut changes = diff_with(
        repo.root(),
        Some(head_tree),
        repo.objects(),
        &repo.ignore()?,
    )?;
    for (path, change) in Stage::read(&repo)?.changes() {
        changes.insert(path, change);
    }
    if changes.is_empty() {
        println!("no local changes to save");
        return Ok(());
    }
    let tree = fold(Some(head_tree), &changes, repo.objects())?;
    let identity = identity_from_env()?;
    let message = message.unwrap_or("WIP");
    let oid = create_commit(
        &repo,
        tree,
        &[head],
        &identity,
        &identity,
        message.as_bytes(),
        Vec::new(),
    )?;
    let old = log
        .state()
        .refs
        .get("refs/stash")
        .copied()
        .unwrap_or(Oid::ZERO);
    let mut stack = Stack::read(&repo)?;
    stack.entries.insert(
        0,
        Stash {
            oid,
            base: head,
            message: message.to_string(),
        },
    );
    stack.write(&repo)?;
    move_ref(&repo, "refs/stash", old, oid)?;
    sync_tree(head_tree, tree, repo.root(), repo.objects())?;
    Stage::clear(&repo)?;
    println!("saved {oid}");
    Ok(())
}

fn apply(index: usize) -> Result<()> {
    let repo = discover()?;
    let stack = Stack::read(&repo)?;
    let stash = stack
        .entries
        .get(index)
        .ok_or_else(|| anyhow::anyhow!("no stash at {index}"))?;
    let log = Log::open(repo.log_dir())?;
    let current = head_commit(&repo, &log)?;
    if current != stash.base {
        bail!(
            "stash was made on {}; check it out before applying",
            stash.base
        );
    }
    let current_tree = tree_of(&repo, current)?;
    let changes = diff_with(
        repo.root(),
        Some(current_tree),
        repo.objects(),
        &repo.ignore()?,
    )?;
    if !changes.is_empty() {
        bail!("local changes would be overwritten; commit or stash them first");
    }
    let stash_tree = tree_of(&repo, stash.oid)?;
    sync_tree(stash_tree, current_tree, repo.root(), repo.objects())?;
    Stage::clear(&repo)?;
    println!("applied stash@{{{index}}}");
    Ok(())
}

fn drop(index: usize) -> Result<()> {
    let repo = discover()?;
    let mut stack = Stack::read(&repo)?;
    if index >= stack.entries.len() {
        bail!("no stash at {index}");
    }
    stack.entries.remove(index);
    let log = Log::open(repo.log_dir())?;
    let old = log
        .state()
        .refs
        .get("refs/stash")
        .copied()
        .unwrap_or(Oid::ZERO);
    let new = stack.entries.first().map_or(Oid::ZERO, |stash| stash.oid);
    stack.write(&repo)?;
    move_ref(&repo, "refs/stash", old, new)?;
    println!("dropped stash@{{{index}}}");
    Ok(())
}

fn clear() -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let old = log
        .state()
        .refs
        .get("refs/stash")
        .copied()
        .unwrap_or(Oid::ZERO);
    Stack::default().write(&repo)?;
    move_ref(&repo, "refs/stash", old, Oid::ZERO)?;
    println!("cleared the stash");
    Ok(())
}

fn list() -> Result<()> {
    let repo = discover()?;
    let stack = Stack::read(&repo)?;
    for (index, stash) in stack.entries.iter().enumerate() {
        println!("stash@{{{index}}}: {} ({})", stash.message, stash.oid);
    }
    Ok(())
}

/// Runs `etymon stash`.
pub fn run(action: Option<StashAction>) -> Result<()> {
    match action {
        None | Some(StashAction::Push { message: None }) => push(None),
        Some(StashAction::Push { message }) => push(message.as_deref()),
        Some(StashAction::List) => list(),
        Some(StashAction::Pop { index }) => {
            apply(index.unwrap_or(0))?;
            drop(index.unwrap_or(0))
        }
        Some(StashAction::Apply { index }) => apply(index.unwrap_or(0)),
        Some(StashAction::Drop { index }) => drop(index.unwrap_or(0)),
        Some(StashAction::Clear) => clear(),
    }
}
