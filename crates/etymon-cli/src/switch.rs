//! Switching branches in place and creating them.

use anyhow::{Result, bail};
use etymon_core::oid::Oid;
use etymon_log::{Entry, EntryId, Log, Operation, validate_ref_name};
use etymon_refs::Head;
use etymon_repo::worktree::diff_with;
use etymon_repo::{PathChanges, Repo, fold, sync_tree};

use crate::semantic::{resolve, tree_of};
use crate::stage::Stage;
use crate::{actor, discover, now_seconds, remote};

/// Appends a `ref.updated` operation.
pub(crate) fn move_ref(repo: &Repo, name: &str, old: Oid, new: Oid) -> Result<()> {
    validate_ref_name(name)?;
    let mut log = Log::open(repo.log_dir())?;
    let state = log.state().clone();
    let entry = Entry {
        previous: None,
        id: EntryId::now(),
        actor: actor(),
        epoch: state.epoch.max(1),
        sequence: state.sequence + 1,
        time: now_seconds(),
        operations: vec![Operation::RefUpdated {
            name: name.to_string(),
            old,
            new,
        }],
    };
    remote::append(&mut log, entry)
}

fn branch_ref(branch: &str) -> String {
    if branch.starts_with("refs/") {
        branch.to_string()
    } else {
        format!("refs/heads/{branch}")
    }
}

/// Creates a branch at `start` (HEAD by default) without switching.
pub fn create_only(branch: &str, start: Option<&str>) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let name = branch_ref(branch);
    validate_ref_name(&name)?;
    if log.state().refs.contains_key(&name) {
        bail!("branch {branch} already exists");
    }
    let start = match start {
        Some(start) => resolve(&repo, start)?,
        None => Head::read_or_default(&repo.head_path())?
            .resolve(&log)
            .ok_or_else(|| anyhow::anyhow!("HEAD does not point at a commit"))?,
    };
    move_ref(&repo, &name, Oid::ZERO, start)?;
    println!("created {name} at {start}");
    Ok(())
}

/// Switches to `branch`, or creates `create` at `start` and switches to it.
pub fn switch(branch: Option<&str>, create: Option<&str>, start: Option<&str>) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let head = Head::read_or_default(&repo.head_path())?;
    let current = head.resolve(&log);
    let stage = Stage::read(&repo)?;
    if !stage.is_empty() {
        bail!("staged changes; commit or reset them first");
    }
    let current_tree = match current {
        Some(commit) => Some(tree_of(&repo, commit)?),
        None => None,
    };
    let changes = diff_with(repo.root(), current_tree, repo.objects(), &repo.ignore()?)?;
    if !changes.is_empty() {
        let paths: Vec<String> = changes
            .keys()
            .take(5)
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect();
        bail!(
            "local changes would be overwritten: {}{}",
            paths.join(", "),
            if changes.len() > paths.len() {
                ", ..."
            } else {
                ""
            }
        );
    }

    let (target_ref, target) = if let Some(create) = create {
        let name = branch_ref(create);
        validate_ref_name(&name)?;
        if log.state().refs.contains_key(&name) {
            bail!("branch {create} already exists");
        }
        let target = match start {
            Some(start) => resolve(&repo, start)?,
            None => current.ok_or_else(|| anyhow::anyhow!("no commit to branch from"))?,
        };
        move_ref(&repo, &name, Oid::ZERO, target)?;
        (name, target)
    } else {
        let Some(branch) = branch else {
            bail!("name a branch, or pass -c <branch>");
        };
        let name = branch_ref(branch);
        validate_ref_name(&name)?;
        let target = log
            .state()
            .refs
            .get(&name)
            .copied()
            .ok_or_else(|| anyhow::anyhow!("no such branch: {branch}"))?;
        (name, target)
    };

    if current != Some(target) {
        let previous = current_tree.unwrap_or(fold(None, &PathChanges::new(), repo.objects())?);
        sync_tree(
            tree_of(&repo, target)?,
            previous,
            repo.root(),
            repo.objects(),
        )?;
    }
    Head::Symbolic(target_ref.clone()).write(&repo.head_path())?;
    Stage::clear(&repo)?;
    println!("switched to {target_ref}");
    Ok(())
}

/// Materialises `oid` and detaches HEAD at it.
pub fn detach(oid: Oid) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let head = Head::read_or_default(&repo.head_path())?;
    let current = head.resolve(&log);
    if current == Some(oid) {
        Head::Detached(oid).write(&repo.head_path())?;
        return Ok(());
    }
    let current_tree = match current {
        Some(commit) => Some(tree_of(&repo, commit)?),
        None => None,
    };
    let changes = diff_with(repo.root(), current_tree, repo.objects(), &repo.ignore()?)?;
    if !changes.is_empty() {
        let paths: Vec<String> = changes
            .keys()
            .take(5)
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect();
        bail!(
            "local changes would be overwritten: {}{}",
            paths.join(", "),
            if changes.len() > paths.len() {
                ", ..."
            } else {
                ""
            }
        );
    }
    let previous = current_tree.unwrap_or(fold(None, &PathChanges::new(), repo.objects())?);
    sync_tree(tree_of(&repo, oid)?, previous, repo.root(), repo.objects())?;
    Head::Detached(oid).write(&repo.head_path())?;
    Stage::clear(&repo)?;
    println!("HEAD is now at {oid}");
    Ok(())
}
