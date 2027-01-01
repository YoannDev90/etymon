//! The link between a repository and the Git repository beside it.
//!
//! `etymon init --git` makes one; a commit mirrors into Git by default; and the
//! two commands that repair a half-done job are `etymon git mirror` and
//! `etymon git sync`. Nothing here rewrites Git history: a ref that moved on the
//! Git side is refused, never overwritten.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use etymon_core::oid::Oid;
use etymon_git::{Colocated, GitHead, GitOid};
use etymon_refs::Head;
use etymon_repo::Repo;

use crate::discover;

/// Environment switch that turns the automatic mirror off.
const MIRROR_ENV: &str = "ETYMON_COLOCATED_MIRROR";

/// `etymon init --git`: import the Git repository beside this directory and
/// record the link.
pub fn attach(root: &Path) -> Result<()> {
    if !root.join(".git").exists() {
        bail!(
            "{} is not a Git worktree: there is no .git to attach to",
            root.display()
        );
    }
    let repo = Repo::discover(root)?;
    import(&repo, root)?;
    align_head(&repo, root)?;
    let colocated = Colocated {
        git_dir: PathBuf::from(".git"),
        mirrored: baselines(&repo, root)?,
    };
    colocated
        .write(&repo)
        .context("record the colocated link")?;
    exclude_etymon(root);
    println!(
        "attached {} to the Git repository beside it; `rm -rf .etymon` detaches it",
        repo.root().display()
    );
    Ok(())
}

/// Points `HEAD` at the branch Git has checked out, when this repository has it
/// and `HEAD` names a branch it does not. An import that left `HEAD` on `main`
/// while the work is on `master` reads as an empty repository.
pub fn align_head(repo: &Repo, root: &Path) -> Result<()> {
    let GitHead::Branch(name) = etymon_git::git_head(root).context("read Git's HEAD")? else {
        return Ok(());
    };
    let log = etymon_log::Log::open(repo.log_dir())?;
    if !log.state().refs.contains_key(&name) {
        return Ok(());
    }
    let current = Head::read_or_default(&repo.head_path())?;
    if current.ref_name() == Some(name.as_str()) {
        return Ok(());
    }
    let present = current
        .ref_name()
        .is_some_and(|current| log.state().refs.contains_key(current));
    if present {
        return Ok(());
    }
    Head::Symbolic(name.clone())
        .write(&repo.head_path())
        .context("write HEAD")?;
    println!("HEAD now follows {name}, as Git has it");
    Ok(())
}

/// `etymon git mirror [--branch NAME]`: write this repository's commits into Git.
pub fn mirror(root: &Path, branch: Option<&str>) -> Result<()> {
    let repo = Repo::discover(root)?;
    let Some(mut colocated) = Colocated::read(&repo)? else {
        bail!("this repository is not colocated; `etymon init --git` makes one");
    };
    let name = ref_name(&repo, branch)?;
    let (report, written) = mirror_ref(&repo, &colocated, &name)?;
    let tips = tips(&repo)?;
    for (name, git_oid) in &written {
        let oid = tips
            .get(name)
            .copied()
            .with_context(|| format!("{name} is not in the log"))?;
        colocated.mirrored.insert(name.clone(), (*git_oid, oid));
    }
    colocated.write(&repo)?;
    refresh_index(root)?;
    println!(
        "mirrored {name}: {} commits, {} trees, {} blobs into Git",
        report.commits, report.trees, report.blobs
    );
    Ok(())
}

/// `etymon git sync`: bring commits made by Git into this repository.
pub fn sync(root: &Path) -> Result<()> {
    let repo = Repo::discover(root)?;
    let Some(mut colocated) = Colocated::read(&repo)? else {
        bail!("this repository is not colocated; `etymon init --git` makes one");
    };
    import(&repo, root)?;
    colocated.mirrored = baselines(&repo, root)?;
    colocated.write(&repo)?;
    println!("synced the Git refs into this repository");
    Ok(())
}

/// Mirrors the current branch after a commit, without ever failing the commit.
pub fn after_commit() -> Result<()> {
    if std::env::var(MIRROR_ENV).is_ok_and(|value| value == "0") {
        return Ok(());
    }
    let repo = match discover() {
        Ok(repo) => repo,
        Err(_) => return Ok(()),
    };
    let Some(mut colocated) = Colocated::read(&repo)? else {
        return Ok(());
    };
    let Ok(name) = ref_name(&repo, None) else {
        return Ok(());
    };
    match mirror_ref(&repo, &colocated, &name) {
        Ok((_, written)) => {
            let tips = tips(&repo)?;
            for (name, git_oid) in written {
                if let Some(oid) = tips.get(&name).copied() {
                    colocated.mirrored.insert(name, (git_oid, oid));
                }
            }
            colocated.write(&repo)?;
            refresh_index(repo.root())?;
        }
        Err(error) => {
            eprintln!(
                "warning: the commit is in the log but not in Git: {error}\n\
                 run `etymon git mirror` once the Git side is settled"
            );
        }
    }
    Ok(())
}

/// The ref a mirror acts on: the named branch, or the one HEAD follows.
fn ref_name(repo: &Repo, branch: Option<&str>) -> Result<String> {
    if let Some(branch) = branch {
        return Ok(format!(
            "refs/heads/{}",
            branch.trim_start_matches("refs/heads/")
        ));
    }
    match Head::read_or_default(&repo.head_path())? {
        Head::Symbolic(name) => Ok(name),
        Head::Detached(oid) => bail!(
            "HEAD is detached at {}; name the branch with --branch",
            oid.to_hex()
        ),
    }
}

fn mirror_ref(
    repo: &Repo,
    colocated: &Colocated,
    name: &str,
) -> Result<(etymon_git::Report, BTreeMap<String, GitOid>)> {
    let git_dir = colocated.resolved_git_dir(repo);
    let git_refs = etymon_git::git_refs(repo.root()).context("read the Git refs")?;
    let current = git_refs.get(name).copied();
    let known = match colocated.mirrored.get(name) {
        Some((recorded, oid)) => {
            if current != Some(*recorded) {
                bail!(
                    "the Git branch {name} moved since the last sync; \
                     run `etymon git sync` before mirroring"
                );
            }
            vec![(*oid, *recorded)]
        }
        None => Vec::new(),
    };
    etymon_git::mirror(repo, &git_dir, &[name.to_string()], &known)
        .with_context(|| format!("mirror {name} into {}", git_dir.display()))
}

/// Every ref of this repository, as the log has it.
fn tips(repo: &Repo) -> Result<BTreeMap<String, Oid>> {
    let log = etymon_log::Log::open(repo.log_dir())?;
    Ok(log.state().refs.clone())
}

/// The tip of every ref both sides agree on, as the baseline for the next mirror.
fn baselines(repo: &Repo, root: &Path) -> Result<BTreeMap<String, (GitOid, Oid)>> {
    let git_refs = etymon_git::git_refs(root).context("read the Git refs")?;
    let log = etymon_log::Log::open(repo.log_dir())?;
    let mut mirrored = BTreeMap::new();
    for (name, git_oid) in git_refs {
        if let Some(oid) = log.state().refs.get(&name) {
            mirrored.insert(name, (git_oid, *oid));
        }
    }
    Ok(mirrored)
}

/// `.etymon/` is metadata Git must not see; `info/exclude` says so locally,
/// without touching a tracked file and without touching the Git history.
fn exclude_etymon(root: &Path) {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--git-path", "info/exclude"])
        .output();
    let Ok(output) = output else { return };
    if !output.status.success() {
        return;
    }
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim().to_string());
    let path = if path.is_absolute() {
        path
    } else {
        root.join(path)
    };
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    if text.lines().any(|line| line.trim() == ".etymon/") {
        return;
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(".etymon/\n");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(error) = std::fs::write(&path, text) {
        eprintln!("warning: could not exclude .etymon/ from Git ({error})");
    }
}

fn import(repo: &Repo, root: &Path) -> Result<()> {
    let options = etymon_git::Options::default();
    let mut append = |repo: &Repo, entry: etymon_log::Entry| {
        crate::remote::append_to(repo, entry)
            .map_err(|error| etymon_git::Error::Refused(error.to_string()))
    };
    etymon_git::import_through(repo, root, options, &mut append)
        .with_context(|| format!("import {}", root.display()))?;
    Ok(())
}

/// Git's index is its own cache of the worktree; a mirrored commit leaves it
/// naming the previous tree, which makes `git status` lie. `git reset --mixed`
/// rewrites it from `HEAD` without touching a single file.
fn refresh_index(root: &Path) -> Result<()> {
    let status = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["reset", "-q", "--mixed"])
        .status();
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => {
            eprintln!(
                "warning: `git reset --mixed` exited with {status}; `git status` may be stale"
            );
            Ok(())
        }
        Err(error) => {
            eprintln!(
                "warning: git could not refresh its index ({error}); `git status` may be stale"
            );
            Ok(())
        }
    }
}
