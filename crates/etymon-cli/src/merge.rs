//! `merge`, with text conflict markers and a resumable merge state.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_diff::{TextMerge, merge_text};
use etymon_log::Log;
use etymon_refs::Head;
use etymon_repo::worktree::{Files, ObjectStore, diff_with, flatten};
use etymon_repo::{Repo, create_commit, fold, merge_base, sync_tree};

use crate::semantic::{resolve, tree_of};
use crate::stage::Stage;
use crate::switch::move_ref;
use crate::{discover, identity_from_env};

fn state_path(repo: &Repo, name: &str) -> PathBuf {
    Repo::metadata_dir(repo.root()).join(name)
}

fn read_oid(repo: &Repo, name: &str) -> Result<Option<Oid>> {
    match fs::read_to_string(state_path(repo, name)) {
        Ok(text) => Ok(Some(Oid::from_hex(text.trim())?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn write_state(repo: &Repo, name: &str, value: &str) -> Result<()> {
    etymon_storage::atomic_write(&state_path(repo, name), value.as_bytes())?;
    Ok(())
}

fn clear_state(repo: &Repo) {
    for name in ["MERGE_HEAD", "MERGE_MSG", "ORIG_HEAD"] {
        let _ = fs::remove_file(state_path(repo, name));
    }
}

fn head_commit(repo: &Repo, log: &Log) -> Result<Oid> {
    Head::read_or_default(&repo.head_path())?
        .resolve(log)
        .ok_or_else(|| anyhow::anyhow!("HEAD does not point at a commit"))
}

fn require_clean(repo: &Repo, head: Oid) -> Result<()> {
    let changes = diff_with(
        repo.root(),
        Some(tree_of(repo, head)?),
        repo.objects(),
        &repo.ignore()?,
    )?;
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
    Ok(())
}

fn write_worktree(repo: &Repo, path: &[u8], content: &[u8], mode: EntryMode) -> Result<()> {
    let full = repo.root().join(OsStr::from_bytes(path));
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)?;
    }
    if mode == EntryMode::Symlink {
        let _ = fs::remove_file(&full);
        std::os::unix::fs::symlink(OsStr::from_bytes(content), &full)?;
    } else {
        fs::write(&full, content)?;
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

fn markers(ours: &[u8], theirs: &[u8], branch: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"<<<<<<< HEAD\n");
    out.extend_from_slice(ours);
    if !ours.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend_from_slice(b"=======\n");
    out.extend_from_slice(theirs);
    if !theirs.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend_from_slice(format!(">>>>>>> {branch}\n").as_bytes());
    out
}

fn commit_merge(repo: &Repo, ours: Oid, theirs: Oid, message: &str) -> Result<Oid> {
    let changes = diff_with(
        repo.root(),
        Some(tree_of(repo, ours)?),
        repo.objects(),
        &repo.ignore()?,
    )?;
    let tree = fold(Some(tree_of(repo, ours)?), &changes, repo.objects())?;
    let identity = identity_from_env()?;
    Ok(create_commit(
        repo,
        tree,
        &[ours, theirs],
        &identity,
        &identity,
        message.as_bytes(),
        Vec::new(),
    )?)
}

fn sync_merge(
    repo: &Repo,
    ours: Oid,
    theirs: Oid,
    base: Option<Oid>,
    branch: &str,
) -> Result<Vec<Vec<u8>>> {
    let base_files = match base {
        Some(base) => flatten(tree_of(repo, base)?, repo.objects())?,
        None => Files::new(),
    };
    let ours_files = flatten(tree_of(repo, ours)?, repo.objects())?;
    let theirs_files = flatten(tree_of(repo, theirs)?, repo.objects())?;

    let mut paths: Vec<Vec<u8>> = ours_files
        .keys()
        .chain(theirs_files.keys())
        .chain(base_files.keys())
        .cloned()
        .collect();
    paths.sort();
    paths.dedup();

    let mut conflicts = Vec::new();
    for path in paths {
        let ancestor = base_files.get(&path).copied();
        let mine = ours_files.get(&path).copied();
        let other = theirs_files.get(&path).copied();
        let (entry, conflict) = if mine == other {
            (mine, false)
        } else if mine == ancestor {
            (other, false)
        } else if other == ancestor {
            (mine, false)
        } else {
            (mine, true)
        };
        match entry {
            Some((oid, mode)) => {
                let mut content = repo.objects().read_blob(oid)?;
                if conflict {
                    if let (Some(_), Some((other_oid, _))) = (mine, other) {
                        let ancestor_bytes = match ancestor {
                            Some((oid, _)) => repo.objects().read_blob(oid)?,
                            None => Vec::new(),
                        };
                        let theirs_bytes = repo.objects().read_blob(other_oid)?;
                        match merge_text(&ancestor_bytes, &content, &theirs_bytes) {
                            TextMerge::Merged(merged) => {
                                content = merged;
                            }
                            TextMerge::Conflicted(_) => {
                                match settled_by_noise(
                                    &path,
                                    &ancestor_bytes,
                                    &content,
                                    &theirs_bytes,
                                ) {
                                    Some(settled) => content = settled,
                                    None => {
                                        content = markers(&content, &theirs_bytes, branch);
                                        conflicts.push(path.clone());
                                    }
                                }
                            }
                            TextMerge::Binary => {
                                content = markers(&content, &theirs_bytes, branch);
                                conflicts.push(path.clone());
                            }
                        }
                    } else {
                        conflicts.push(path.clone());
                    }
                }
                write_worktree(repo, &path, &content, mode)?;
            }
            None => {
                let full = repo.root().join(OsStr::from_bytes(&path));
                match fs::remove_file(&full) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
    }
    Ok(conflicts)
}

/// The content to keep when one side's change to a file carries no edit.
///
/// A branch that only reordered, reformatted or re-commented a file has not
/// changed what the code means, so it cannot disagree with a branch that did.
/// Keeping the side with the real edit drops a layout nobody will miss; the
/// alternative is a conflict marker in a file both branches agree about, which is
/// what a fleet produces as soon as one agent runs a formatter.
///
/// `None` means both sides edited, or the file is one `noise::classify` cannot
/// judge — binary, unknown language, added or removed — and the caller keeps its
/// usual conflict.
pub(crate) fn settled_by_noise(
    path: &[u8],
    base: &[u8],
    ours: &[u8],
    theirs: &[u8],
) -> Option<Vec<u8>> {
    let name = Path::new(OsStr::from_bytes(path));
    let mine = etymon_semantic::noise::classify(name, base, ours);
    let other = etymon_semantic::noise::classify(name, base, theirs);
    let (kept, noise, side) = match (mine, other) {
        (Some(noise), None) => (theirs, noise, "our"),
        (None, Some(noise)) => (ours, noise, "their"),
        (Some(noise), Some(_)) => (ours, noise, "their"),
        (None, None) => return None,
    };
    eprintln!(
        "note: {}: merged; {side} {} change was dropped",
        String::from_utf8_lossy(path),
        noise.as_str()
    );
    Some(kept.to_vec())
}

/// Merges `branch` into HEAD, or continues/aborts an interrupted merge.
pub fn run(branch: Option<&str>, continue_merge: bool, abort: bool) -> Result<()> {
    let repo = discover()?;
    if abort {
        let Some(original) = read_oid(&repo, "ORIG_HEAD")? else {
            bail!("no merge in progress");
        };
        crate::reset::reset(crate::reset::Mode::Hard, Some(&original.to_hex()), &[])?;
        clear_state(&repo);
        println!("merge aborted");
        return Ok(());
    }
    if continue_merge {
        let Some(theirs) = read_oid(&repo, "MERGE_HEAD")? else {
            bail!("no merge in progress");
        };
        let log = Log::open(repo.log_dir())?;
        let ours = head_commit(&repo, &log)?;
        let message = fs::read_to_string(state_path(&repo, "MERGE_MSG"))
            .unwrap_or_else(|_| "Merge\n".to_string());
        let commit = commit_merge(&repo, ours, theirs, &message)?;
        move_ref(
            &repo,
            Head::read_or_default(&repo.head_path())?
                .ref_name()
                .unwrap_or("HEAD"),
            ours,
            commit,
        )?;
        Stage::clear(&repo)?;
        clear_state(&repo);
        println!("{commit}");
        return Ok(());
    }

    let Some(branch) = branch else {
        bail!("name a branch, or pass --continue/--abort");
    };
    let log = Log::open(repo.log_dir())?;
    let ours = head_commit(&repo, &log)?;
    require_clean(&repo, ours)?;
    let theirs = resolve(&repo, branch)?;
    let base = merge_base(&repo, ours, theirs)?;
    if base == Some(theirs) {
        println!("already up to date");
        return Ok(());
    }
    if base == Some(ours) {
        let target_ref = Head::read_or_default(&repo.head_path())?
            .ref_name()
            .ok_or_else(|| anyhow::anyhow!("HEAD is detached"))?
            .to_string();
        sync_tree(
            tree_of(&repo, theirs)?,
            tree_of(&repo, ours)?,
            repo.root(),
            repo.objects(),
        )?;
        move_ref(&repo, &target_ref, ours, theirs)?;
        Stage::clear(&repo)?;
        println!("fast-forwarded {target_ref} to {theirs}");
        return Ok(());
    }

    let conflicts = sync_merge(&repo, ours, theirs, base, branch)?;
    if conflicts.is_empty() {
        let message = format!("Merge {branch}\n");
        let commit = commit_merge(&repo, ours, theirs, &message)?;
        let target_ref = Head::read_or_default(&repo.head_path())?
            .ref_name()
            .ok_or_else(|| anyhow::anyhow!("HEAD is detached"))?
            .to_string();
        move_ref(&repo, &target_ref, ours, commit)?;
        Stage::clear(&repo)?;
        println!("{commit}");
        return Ok(());
    }

    write_state(&repo, "MERGE_HEAD", &format!("{}\n", theirs.to_hex()))?;
    write_state(&repo, "ORIG_HEAD", &format!("{}\n", ours.to_hex()))?;
    write_state(&repo, "MERGE_MSG", &format!("Merge {branch}\n"))?;
    for path in &conflicts {
        println!("conflict {}", String::from_utf8_lossy(path));
    }
    bail!(
        "merge stopped with {} conflict(s); fix them and run `etymon merge --continue`, or `etymon merge --abort`",
        conflicts.len()
    )
}
