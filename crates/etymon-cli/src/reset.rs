//! `reset` and `restore`.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;

use anyhow::{Result, bail};
use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_log::Log;
use etymon_refs::Head;
use etymon_repo::worktree::ObjectStore;
use etymon_repo::{PathChanges, Repo, fold, sync_tree};

use crate::diff::{files_at, under};
use crate::discover;
use crate::semantic::{resolve, tree_of};
use crate::stage::{Stage, StageEntry};
use crate::switch::move_ref;

/// How much `reset` discards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Move the branch only.
    Soft,
    /// Move the branch and clear the stage.
    Mixed,
    /// Move the branch, clear the stage and rewrite the worktree.
    Hard,
}

fn head_commit(repo: &Repo, log: &Log) -> Result<Option<Oid>> {
    Ok(Head::read_or_default(&repo.head_path())?.resolve(log))
}

/// Moves the current branch (or detached HEAD) and optionally the worktree.
pub fn reset(mode: Mode, target: Option<&str>, paths: &[String]) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let head = Head::read_or_default(&repo.head_path())?;
    let current = head_commit(&repo, &log)?;
    let target_oid = match target {
        Some(target) => resolve(&repo, target)?,
        None => current.ok_or_else(|| anyhow::anyhow!("HEAD does not point at a commit"))?,
    };
    let target_tree = tree_of(&repo, target_oid)?;

    if !paths.is_empty() {
        let mut stage = Stage::read(&repo)?;
        for wanted in paths {
            stage.entries.retain(|path, _| !under(path, wanted));
        }
        stage.write(&repo)?;
        if mode == Mode::Hard {
            restore_paths(&repo, &target_tree, paths)?;
        }
        return Ok(());
    }

    let previous_tree = match current {
        Some(commit) => Some(tree_of(&repo, commit)?),
        None => None,
    };

    match &head {
        Head::Symbolic(name) => {
            let old = log.state().refs.get(name).copied().unwrap_or(Oid::ZERO);
            if old != target_oid {
                move_ref(&repo, name, old, target_oid)?;
            }
        }
        Head::Detached(_) => Head::Detached(target_oid).write(&repo.head_path())?,
    }

    if mode != Mode::Soft {
        Stage::clear(&repo)?;
    }
    if mode == Mode::Hard {
        let previous = previous_tree.unwrap_or(fold(None, &PathChanges::new(), repo.objects())?);
        sync_tree(target_tree, previous, repo.root(), repo.objects())?;
    }
    println!("reset to {target_oid}");
    Ok(())
}

/// Restores paths from the stage (default) or from `source` (HEAD by default).
pub fn restore(staged: bool, source: Option<&str>, paths: &[String]) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let source_oid = match source {
        Some(source) => resolve(&repo, source)?,
        None => head_commit(&repo, &log)?
            .ok_or_else(|| anyhow::anyhow!("HEAD does not point at a commit"))?,
    };
    let files = files_at(&repo, source_oid)?;
    let mut stage = Stage::read(&repo)?;
    for wanted in paths {
        let matches: Vec<Vec<u8>> = files
            .keys()
            .filter(|path| under(path, wanted))
            .cloned()
            .collect();
        if matches.is_empty() {
            bail!("{wanted} is not in the source");
        }
        for path in matches {
            let entry = files.get(&path).map(|(oid, mode)| StageEntry::Put {
                oid: *oid,
                mode: *mode,
            });
            if staged {
                if source.is_some() {
                    match entry {
                        Some(entry) => {
                            stage.entries.insert(path, entry);
                        }
                        None => {
                            stage.entries.remove(&path);
                        }
                    }
                } else {
                    stage.entries.remove(&path);
                }
            } else {
                let chosen = stage.entries.get(&path).cloned().or(entry);
                match chosen {
                    Some(StageEntry::Put { oid, mode }) => {
                        write_worktree(&repo, &path, oid, mode)?;
                    }
                    Some(StageEntry::Delete) | None => remove_worktree(&repo, &path)?,
                }
            }
        }
    }
    if staged {
        stage.write(&repo)?;
    }
    Ok(())
}

fn restore_paths(repo: &Repo, tree: &Oid, paths: &[String]) -> Result<()> {
    let files = crate::diff::files_at_tree(repo, *tree)?;
    for wanted in paths {
        let matches: Vec<Vec<u8>> = files
            .keys()
            .filter(|path| under(path, wanted))
            .cloned()
            .collect();
        for path in matches {
            let (oid, mode) = files[&path];
            write_worktree(repo, &path, oid, mode)?;
        }
    }
    Ok(())
}

fn write_worktree(repo: &Repo, path: &[u8], oid: Oid, mode: EntryMode) -> Result<()> {
    let full = repo.root().join(OsStr::from_bytes(path));
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = repo.objects().read_blob(oid)?;
    if mode == EntryMode::Symlink {
        let _ = fs::remove_file(&full);
        std::os::unix::fs::symlink(OsStr::from_bytes(&bytes), &full)?;
    } else {
        fs::write(&full, &bytes)?;
        let mut permissions = fs::metadata(&full)?.permissions();
        permissions.set_mode(if mode == EntryMode::Executable {
            0o755
        } else {
            0o644
        });
        fs::set_permissions(&full, permissions)?;
    }
    Ok(())
}

fn remove_worktree(repo: &Repo, path: &[u8]) -> Result<()> {
    let full = repo.root().join(OsStr::from_bytes(path));
    match fs::remove_file(&full) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}
