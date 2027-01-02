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
use etymon_repo::worktree::{diff_against, scan_files_reusing_with};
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
        WorkspaceAction::Exec {
            id,
            sandbox,
            timeout,
            memory_mb,
            procs,
            command,
        } => exec(
            id.as_deref(),
            &command,
            &ExecOptions {
                sandbox,
                timeout,
                memory_mb,
                procs,
            },
        ),
    }
}

struct ExecOptions {
    sandbox: bool,
    timeout: Option<u64>,
    memory_mb: Option<u64>,
    procs: Option<u64>,
}

fn exec(id: Option<&str>, command: &[String], options: &ExecOptions) -> Result<()> {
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

    let mut command_line = Vec::new();
    if let Some(seconds) = options.timeout {
        if seconds == 0 {
            bail!("--timeout must be at least one second");
        }
        command_line.extend([
            "timeout".to_string(),
            "--signal=TERM".to_string(),
            "--kill-after=5s".to_string(),
            format!("{seconds}s"),
        ]);
    }
    if options.memory_mb.is_some() || options.procs.is_some() {
        command_line.push("prlimit".to_string());
        if let Some(megabytes) = options.memory_mb {
            let bytes = megabytes
                .checked_mul(1024 * 1024)
                .ok_or_else(|| anyhow!("--memory-mb is too large"))?;
            command_line.push(format!("--as={bytes}"));
        }
        if let Some(processes) = options.procs {
            command_line.push(format!("--nproc={processes}"));
        }
        command_line.push("--".to_string());
    }

    let root = workspace.root().to_string_lossy().into_owned();
    let environment = [
        ("ETYMON_WORKSPACE", workspace.id().to_hex()),
        ("ETYMON_AGENT", workspace.agent().to_string()),
        ("ETYMON_BASE", workspace.base().to_hex()),
        ("ETYMON_BRANCH", workspace.branch().to_string()),
    ];
    if options.sandbox {
        command_line.extend([
            "bwrap".to_string(),
            "--die-with-parent".to_string(),
            "--unshare-all".to_string(),
            "--new-session".to_string(),
            "--clearenv".to_string(),
            "--setenv".to_string(),
            "PATH".to_string(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".to_string()),
            "--setenv".to_string(),
            "HOME".to_string(),
            "/tmp".to_string(),
            "--setenv".to_string(),
            "TMPDIR".to_string(),
            "/tmp".to_string(),
        ]);
        for (key, value) in &environment {
            command_line.push("--setenv".to_string());
            command_line.push((*key).to_string());
            command_line.push(value.clone());
        }
        command_line.extend([
            "--proc".to_string(),
            "/proc".to_string(),
            "--dev".to_string(),
            "/dev".to_string(),
            "--ro-bind".to_string(),
            "/".to_string(),
            "/".to_string(),
            "--tmpfs".to_string(),
            "/tmp".to_string(),
            "--bind".to_string(),
            root.clone(),
            root.clone(),
            "--chdir".to_string(),
            root,
            "--".to_string(),
            program.clone(),
        ]);
        command_line.extend(arguments.iter().cloned());
    } else {
        command_line.push(program.clone());
        command_line.extend(arguments.iter().cloned());
    }

    let mut process = std::process::Command::new(&command_line[0]);
    process
        .args(&command_line[1..])
        .current_dir(workspace.root())
        .env("ETYMON_WORKSPACE", workspace.id().to_hex())
        .env("ETYMON_AGENT", workspace.agent())
        .env("ETYMON_BASE", workspace.base().to_hex())
        .env("ETYMON_BRANCH", workspace.branch());
    let status = process.status().with_context(|| format!("run {program}"))?;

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
    let config = crate::config::Config::load(Some(workspace.repo().root()))?;
    let color = crate::config::color_enabled(&config);
    print_status(&status, json_output, color)?;
    Ok(())
}

/// Reports the repository's own directory against the main branch.
fn root_status(json_output: bool) -> Result<()> {
    let repo = discover()?;
    let config = crate::config::Config::load(Some(repo.root()))?;
    let color = crate::config::color_enabled(&config);
    let log = Log::open(repo.log_dir())?;
    let base = Head::read_or_default(&repo.head_path())?.resolve(&log);
    let base_tree = match base {
        Some(commit) => match repo.read_object(commit)? {
            Object::Commit(commit) => Some(commit.tree),
            _ => bail!("{commit} is not a commit"),
        },
        None => None,
    };

    let base_files = base_files(&repo, base_tree)?;
    let now = now_seconds();
    let known = Stats::read(&repo.index_path()).trusted_before(now);
    let scan = scan_files_reusing_with(repo.root(), repo.objects(), &known, &repo.ignore()?)?;
    let changes = diff_against(&scan.files, &base_files);
    crate::remote::remember(&scan.index, None, &repo);

    let mut status = Status::default();
    for (path, change) in changes {
        match change {
            Change::Put { .. } if base_files.contains_key(&path) => status.modified.push(path),
            Change::Put { .. } => status.added.push(path),
            Change::Delete => status.deleted.push(path),
        }
    }
    print_status(&status, json_output, color)?;
    Ok(())
}

/// The base tree as a path map, through the tree cache.
///
/// A scan compares itself against this, and flattening a tree walks and decodes
/// every tree object: doing it once, cached, beats `diff_reusing_with` doing it
/// behind the scan.
pub(crate) fn base_files(
    repo: &Repo,
    base_tree: Option<Oid>,
) -> Result<etymon_repo::worktree::Files> {
    match base_tree {
        Some(tree) => Ok(
            TreeCache::open(Repo::metadata_dir(repo.root()).join("trees-v1"))?
                .flatten(tree, repo.objects())?,
        ),
        None => Ok(BTreeMap::new()),
    }
}

fn print_status(status: &Status, json_output: bool, color: bool) -> Result<()> {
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
        println!(
            "{} {}",
            crate::config::paint(color, "32", "A"),
            String::from_utf8_lossy(path)
        );
    }
    for path in &status.modified {
        println!(
            "{} {}",
            crate::config::paint(color, "33", "M"),
            String::from_utf8_lossy(path)
        );
    }
    for path in &status.deleted {
        println!(
            "{} {}",
            crate::config::paint(color, "31", "D"),
            String::from_utf8_lossy(path)
        );
    }
    if status.is_empty() {
        println!("{}", crate::config::paint(color, "32", "clean"));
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
    if let Some(oid) = state.refs.get(reference) {
        return Ok((*oid, reference.to_string()));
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
