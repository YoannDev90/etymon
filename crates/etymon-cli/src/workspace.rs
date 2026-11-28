//! Materialising a commit into a directory, and inspecting a workspace.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_log::Log;
use etymon_refs::Head;
use etymon_repo::materialize_fresh;
use etymon_repo::tree_builder::Change;
use etymon_repo::worktree::diff_reusing;
use etymon_repo::{Repo, TreeCache};
use etymon_workspace::{
    Backend, Stats, Status, Workspace, agent_from_env, enforce_limit, list as list_workspaces,
    max_from_env, prune_lowers, remove as remove_workspace, tokens_of, ttl_from_env,
};
use serde_json::json;

use crate::json;
use crate::{WorkspaceAction, discover, now_seconds};

/// Lists or removes workspaces.
pub fn workspace(action: WorkspaceAction) -> Result<()> {
    match action {
        WorkspaceAction::List => list(),
        WorkspaceAction::Remove { id, force } => remove(&id, force),
        WorkspaceAction::Exec { id, command } => exec(id.as_deref(), &command),
    }
}

fn exec(id: Option<&str>, command: &[String]) -> Result<()> {
    let Some((program, arguments)) = command.split_first() else {
        bail!("name a command after --");
    };

    let workspace = match id {
        Some(raw) => {
            let id = etymon_core::id::Id128::from_hex(raw)
                .with_context(|| format!("{raw} is not a workspace identifier"))?;
            let repo = discover()?;
            let info = list_workspaces(&repo, ttl_from_env())?
                .into_iter()
                .find(|info| info.id == id)
                .ok_or_else(|| anyhow!("unknown workspace {raw}"))?;
            if info.stale {
                bail!("workspace {raw} is stale");
            }
            let root = info
                .root
                .ok_or_else(|| anyhow!("workspace {raw} has no working directory"))?;
            Workspace::find(&root)?.ok_or_else(|| anyhow!("workspace {raw} is no longer there"))?
        }
        None => Workspace::find(Path::new("."))?
            .ok_or_else(|| anyhow!("the current directory is not inside a workspace"))?,
    };

    let status = std::process::Command::new(program)
        .args(arguments)
        .current_dir(workspace.root())
        .env("ETYMON_WORKSPACE", workspace.id().to_hex())
        .env("ETYMON_AGENT", workspace.agent())
        .env("ETYMON_BASE", workspace.base().to_hex())
        .env("ETYMON_BRANCH", workspace.branch())
        .status()
        .with_context(|| format!("run {program}"))?;

    match status.code() {
        Some(0) => Ok(()),
        Some(code) => std::process::exit(code),
        None => bail!("{program} was terminated by a signal"),
    }
}

fn list() -> Result<()> {
    let repo = discover()?;
    let workspaces = list_workspaces(&repo, ttl_from_env())?;
    if workspaces.is_empty() {
        println!("no workspaces");
        return Ok(());
    }
    for info in workspaces {
        let state = if info.stale { "stale" } else { "active" };
        let base = &info.base.to_hex()[..16];
        let root = info
            .root
            .as_ref()
            .map_or_else(|| "-".to_string(), |root| root.display().to_string());
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            info.id, state, base, info.branch, info.last_used, root
        );
    }
    Ok(())
}

fn remove(raw: &str, force: bool) -> Result<()> {
    let id = etymon_core::id::Id128::from_hex(raw)
        .with_context(|| format!("{raw} is not a workspace identifier"))?;
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
    let tokens = tokens_of(&repo, id)?;
    let info = remove_workspace(&repo, id, force, ttl_from_env())?;
    let mut released = 0;
    if let Some(socket) = crate::remote::socket() {
        for (kind, token) in &tokens {
            let request = if kind == "lease" {
                etymon_daemon::Request::Release {
                    token: token.clone(),
                }
            } else {
                etymon_daemon::Request::ReleaseClaim {
                    token: token.clone(),
                }
            };
            if let Ok(etymon_daemon::Response::Released | etymon_daemon::Response::ClaimReleased) =
                etymon_daemon::call(&socket, &request)
            {
                released += 1;
            }
        }
    }
    drop(_gc);
    let _ = prune_lowers(&repo);
    let state = if info.stale { "stale" } else { "active" };
    println!(
        "removed workspace {} ({}), released {} lease/claim token(s)",
        info.id, state, released
    );
    Ok(())
}

pub fn checkout(reference: &str, directory: &Path, backend: Option<&str>) -> Result<()> {
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
    enforce_limit(&repo, &agent_from_env(), ttl_from_env(), max_from_env())
        .context("enforce workspace limit")?;
    let (commit_oid, branch) = resolve(&repo, reference)?;

    let Object::Commit(commit) = repo.read_object(commit_oid)? else {
        bail!("{commit_oid} is not a commit");
    };

    ensure_empty(directory)?;
    let backend = backend.map_or_else(Backend::from_env, Backend::from_name);
    if backend == Backend::Overlay {
        if directory.join(etymon_repo::worktree::MARKER).exists() {
            bail!(
                "{} already holds a workspace marker; overlay needs an empty mount point",
                directory.display()
            );
        }
        Workspace::create_overlay(&repo, directory, commit_oid, &branch)
            .with_context(|| format!("create overlay workspace in {}", directory.display()))?;
        drop(_gc);
        let _ = prune_lowers(&repo);
        println!(
            "checked out {} into {}: overlayfs over a shared lower tree for {}",
            &commit_oid.to_hex()[..16],
            directory.display(),
            &commit_oid.to_hex()[..16]
        );
        return Ok(());
    }
    if backend == Backend::Btrfs {
        if directory.join(etymon_repo::worktree::MARKER).exists() {
            bail!(
                "{} already holds a workspace marker; btrfs needs an empty target",
                directory.display()
            );
        }
        Workspace::create_btrfs(&repo, directory, commit_oid, &branch)
            .with_context(|| format!("create btrfs workspace in {}", directory.display()))?;
        drop(_gc);
        let _ = prune_lowers(&repo);
        let filesystem =
            etymon_storage::filesystem(directory).map_or("unknown", |kind| kind.as_str());
        println!(
            "checked out {} into {}: btrfs snapshot of the shared base tree for {} on {filesystem}",
            &commit_oid.to_hex()[..16],
            directory.display(),
            &commit_oid.to_hex()[..16]
        );
        return Ok(());
    }

    let stats = materialize_fresh(commit.tree, directory, repo.objects())
        .with_context(|| format!("materialize {}", directory.display()))?;
    Workspace::create(&repo, directory, commit_oid, &branch)
        .with_context(|| format!("create workspace in {}", directory.display()))?;
    drop(_gc);
    let _ = prune_lowers(&repo);

    let filesystem = etymon_storage::filesystem(directory).map_or("unknown", |kind| kind.as_str());
    println!(
        "checked out {} into {}: {} files, {} directories, {} symlinks, {} bytes \
         ({} reflink, {} range, {} copy on {filesystem})",
        &commit_oid.to_hex()[..16],
        directory.display(),
        stats.files,
        stats.directories,
        stats.symlinks,
        stats.bytes,
        stats.reflinks,
        stats.range_copies,
        stats.copies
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
        Some(tree) => TreeCache::open(Repo::metadata_dir(repo.root()).join("trees-v1"))?
            .flatten(tree, repo.objects())?,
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
