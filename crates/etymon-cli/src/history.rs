//! Commits, branches and the log.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_diff::{TextMerge, merge, merge_text};
use etymon_log::{ChangeId, Entry, EntryId, Log, Operation};
use etymon_repo::tree_builder::{Change, fold};
use etymon_repo::worktree::flatten;
use etymon_repo::worktree::{diff_reusing, diff_watching};
use etymon_repo::{PathChanges, Repo, create_commit, merge_base, sync_tree};
use etymon_workspace::{Stats, Workspace};

use crate::{actor, discover, identity_from_env, now_seconds, parse_oid, remote};

pub(crate) const MAIN: &str = "refs/heads/main";

pub fn commit(message: &str, branch: &str) -> Result<()> {
    match Workspace::find(Path::new("."))? {
        Some(workspace) => commit_workspace(workspace, message),
        None => commit_root(message, branch),
    }
}

fn commit_root(message: &str, branch: &str) -> Result<()> {
    let repo = discover()?;
    let mut log = Log::open(repo.log_dir())?;

    let ref_name = format!("refs/heads/{branch}");
    let head = log.state().refs.get(&ref_name).copied();
    let base_tree = match head {
        Some(commit) => match repo.read_object(commit)? {
            Object::Commit(commit) => Some(commit.tree),
            _ => bail!("{ref_name} points at {commit}, which is not a commit"),
        },
        None => None,
    };

    let index = repo.index_path();
    let now = now_seconds();
    let all = Stats::read(&index);
    let known = all.trusted_before(now);

    // The watcher is asked before the scan, so that anything moving during the
    // scan is reported next time rather than assumed to be in these stamps.
    let watching = remote::watching(None);
    let dirty = match (watching, all.watcher()) {
        (Some((started, _)), Some((known, version))) if started == known => {
            remote::dirty(version, None).filter(|(at, _, _)| *at == started)
        }
        _ => None,
    };

    let (changes, stats, marker) = match dirty {
        Some((started, version, mut paths)) => {
            // A stamp taken in this same second is not trustworthy either way.
            paths.extend(
                all.files()
                    .iter()
                    .filter(|(_, stamp)| stamp.mtime >= now)
                    .map(|(path, _)| path.clone()),
            );
            let (changes, scan) =
                diff_watching(repo.root(), base_tree, repo.objects(), &known, &paths)?;
            (changes, scan.index, Some((started, version)))
        }
        None => {
            let (changes, scan) = diff_reusing(repo.root(), base_tree, repo.objects(), &known)?;
            (changes, scan.index, watching)
        }
    };

    if changes.is_empty() {
        remote::record(&stats, marker)?;
        println!("nothing to commit");
        return Ok(());
    }

    let tree = fold(base_tree, &changes, repo.objects())?;
    let identity = identity_from_env()?;
    let base = head.unwrap_or(Oid::ZERO);
    let parents: Vec<Oid> = head.into_iter().collect();
    let commit_oid = create_commit(
        &repo,
        tree,
        &parents,
        &identity,
        &identity,
        message.as_bytes(),
        Vec::new(),
    )?;

    let change = ChangeId::now();
    let entry = Entry {
        id: EntryId::now(),
        actor: actor(),
        epoch: log.state().epoch.max(1),
        sequence: log.state().sequence + 1,
        time: now_seconds(),
        operations: vec![
            Operation::ChangeCreated { change, base },
            Operation::ChangeSealed {
                change,
                commit: commit_oid,
            },
            Operation::RefUpdated {
                name: ref_name,
                old: base,
                new: commit_oid,
            },
        ],
    };
    remote::append(&mut log, entry)?;
    remote::record(&stats, marker)?;
    println!("{commit_oid}");
    Ok(())
}

pub fn branch(name: Option<&str>, start: Option<&str>) -> Result<()> {
    let repo = discover()?;
    let mut log = Log::open(repo.log_dir())?;

    let Some(name) = name else {
        for (ref_name, oid) in &log.state().refs {
            if let Some(short) = ref_name.strip_prefix("refs/heads/") {
                println!("{short}\t{oid}");
            }
        }
        return Ok(());
    };

    let ref_name = format!("refs/heads/{name}");
    let target = match start {
        Some(raw) => parse_oid(raw)?,
        None => log
            .state()
            .refs
            .get(MAIN)
            .copied()
            .ok_or_else(|| anyhow!("no {MAIN} to branch from"))?,
    };
    match repo.read_object(target)? {
        Object::Commit(_) => {}
        _ => bail!("{target} is not a commit"),
    }

    let old = log
        .state()
        .refs
        .get(&ref_name)
        .copied()
        .unwrap_or(Oid::ZERO);
    if old == target {
        println!("{name} is already at {target}");
        return Ok(());
    }
    if old != Oid::ZERO {
        bail!("branch {name} already exists at {old}");
    }

    let entry = Entry {
        id: EntryId::now(),
        actor: actor(),
        epoch: log.state().epoch.max(1),
        sequence: log.state().sequence + 1,
        time: now_seconds(),
        operations: vec![Operation::RefUpdated {
            name: ref_name,
            old: Oid::ZERO,
            new: target,
        }],
    };
    remote::append(&mut log, entry)?;
    Ok(())
}

pub fn log(raw: Option<&str>) -> Result<()> {
    let repo: Repo = discover()?;
    let start = match raw {
        Some(raw) => parse_oid(raw)?,
        None => {
            let name = Workspace::find(Path::new("."))?
                .map(|workspace| workspace.branch().to_string())
                .filter(|branch| !branch.is_empty())
                .unwrap_or_else(|| MAIN.to_string());
            Log::open(repo.log_dir())?
                .state()
                .refs
                .get(&name)
                .copied()
                .ok_or_else(|| anyhow!("{name} does not exist yet"))?
        }
    };

    let mut stack = vec![start];
    let mut seen = HashSet::new();
    while let Some(oid) = stack.pop() {
        if !seen.insert(oid) {
            continue;
        }
        let Object::Commit(commit) = repo.read_object(oid)? else {
            bail!("{oid} is not a commit");
        };
        println!("commit {oid}");
        println!("Author: {}", commit.author.encode());
        println!();
        for line in String::from_utf8_lossy(&commit.message).lines() {
            println!("    {line}");
        }
        println!();
        for parent in commit.parents.iter().rev() {
            stack.push(*parent);
        }
    }
    Ok(())
}

fn commit_workspace(mut workspace: Workspace, message: &str) -> Result<()> {
    let root = workspace.root().to_path_buf();
    let watching = remote::watching(Some(&root));
    let dirty = match (watching, workspace.watcher()) {
        (Some((started, _)), Some((known, version))) if started == known => {
            remote::dirty(version, Some(&root)).filter(|(at, _, _)| *at == started)
        }
        _ => None,
    };

    let status = match dirty {
        Some((started, version, paths)) => {
            workspace.record_watching(Some(&paths), Some((started, version)))?
        }
        None => workspace.record_watching(None, watching)?,
    };
    if status.is_empty() {
        println!("nothing to commit");
        return Ok(());
    }

    let repo = workspace.repo().clone();
    let mut log = Log::open(repo.log_dir())?;

    let ref_name = workspace.branch().to_string();
    if ref_name.is_empty() {
        bail!("this workspace is detached; check out a branch first");
    }

    let base = workspace.base();
    let tip = log
        .state()
        .refs
        .get(&ref_name)
        .copied()
        .unwrap_or(Oid::ZERO);
    if tip != base {
        bail!(
            "{ref_name} is at {tip} but this workspace is based on {base}; integration is not implemented yet"
        );
    }

    let base_tree = match base {
        Oid::ZERO => None,
        commit => match repo.read_object(commit)? {
            Object::Commit(commit) => Some(commit.tree),
            _ => bail!("{commit} is not a commit"),
        },
    };

    let tree = fold(base_tree, &workspace.changes(), repo.objects())?;
    let identity = identity_from_env()?;
    let parents: Vec<Oid> = if base == Oid::ZERO {
        Vec::new()
    } else {
        vec![base]
    };
    let commit_oid = create_commit(
        &repo,
        tree,
        &parents,
        &identity,
        &identity,
        message.as_bytes(),
        Vec::new(),
    )?;

    let change = ChangeId::now();
    let entry = Entry {
        id: EntryId::now(),
        actor: actor(),
        epoch: log.state().epoch.max(1),
        sequence: log.state().sequence + 1,
        time: now_seconds(),
        operations: vec![
            Operation::ChangeCreated { change, base },
            Operation::ChangeSealed {
                change,
                commit: commit_oid,
            },
            Operation::RefUpdated {
                name: ref_name,
                old: base,
                new: commit_oid,
            },
        ],
    };
    remote::append(&mut log, entry)?;

    workspace.advance(commit_oid)?;
    println!("{commit_oid}");
    Ok(())
}

pub fn integrate(reference: &str, force: bool) -> Result<()> {
    let repo = discover()?;
    let mut log = Log::open(repo.log_dir())?;
    let workspace = Workspace::find(Path::new("."))?;

    let (ref_name, ours) = match &workspace {
        Some(workspace) => {
            if !workspace.status()?.is_empty() {
                bail!("commit your changes first: this workspace is not clean");
            }
            let name = workspace.branch().to_string();
            if name.is_empty() {
                bail!("this workspace is detached");
            }
            let tip = log
                .state()
                .refs
                .get(&name)
                .copied()
                .ok_or_else(|| anyhow!("{name} does not exist"))?;
            (name, tip)
        }
        None => {
            let tip = log
                .state()
                .refs
                .get(MAIN)
                .copied()
                .ok_or_else(|| anyhow!("{MAIN} does not exist"))?;
            (MAIN.to_string(), tip)
        }
    };

    let (theirs, _) = crate::workspace::resolve(&repo, reference)?;
    let base = merge_base(&repo, ours, theirs)?
        .ok_or_else(|| anyhow!("{ours} and {theirs} share no history"))?;

    if base == ours {
        append_ref(&mut log, ref_name.clone(), ours, theirs)?;
        if let Some(workspace) = workspace {
            catch_up(&repo, workspace, ours, theirs)?;
        }
        println!("fast-forwarded {ref_name} to {theirs}");
        return Ok(());
    }
    if base == theirs {
        println!("{ref_name} already contains {reference}");
        return Ok(());
    }

    let semantic = crate::semantic::cache_for(&repo)?;
    let found = etymon_semantic::conflicts(
        &crate::semantic::symbols_at(&repo, &semantic, base)?,
        &crate::semantic::symbols_at(&repo, &semantic, ours)?,
        &crate::semantic::symbols_at(&repo, &semantic, theirs)?,
    );
    let structural: Vec<_> = found
        .iter()
        .filter(|found| !found.verdict.text_can_merge())
        .collect();
    if !structural.is_empty() {
        for conflict in &structural {
            println!("conflict {} (semantic)", conflict.symbol);
            println!("  ours    {}", conflict.ours);
            println!("  theirs  {}", conflict.theirs);
        }
        if !force {
            bail!(
                "{} semantic conflict(s); nothing was written (pass --force to merge anyway)",
                structural.len()
            );
        }
        println!("merging anyway: the tree may not compile");
    }

    let store = repo.objects();
    let base_files = flatten(tree_of(&repo, base)?, store)?;
    let ours_files = flatten(tree_of(&repo, ours)?, store)?;
    let theirs_files = flatten(tree_of(&repo, theirs)?, store)?;
    let mut merged = merge(&base_files, &ours_files, &theirs_files);

    let mut unresolved = Vec::new();
    for path in std::mem::take(&mut merged.conflicts) {
        match refine(store, &base_files, &ours_files, &theirs_files, &path)? {
            Refined::Merged(oid, mode) => {
                merged.files.insert(path, (oid, mode));
            }
            Refined::Lines(ranges) => {
                let lines: Vec<String> = ranges
                    .iter()
                    .map(|range| format!("{}-{}", range.start + 1, range.end))
                    .collect();
                println!(
                    "conflict {} (lines {})",
                    String::from_utf8_lossy(&path),
                    lines.join(", ")
                );
                unresolved.push(path);
            }
            Refined::Binary => {
                println!("conflict {} (binary)", String::from_utf8_lossy(&path));
                unresolved.push(path);
            }
        }
    }
    if !unresolved.is_empty() {
        bail!(
            "{} conflicting path(s); nothing was written",
            unresolved.len()
        );
    }

    let changes: PathChanges = merged
        .files
        .iter()
        .map(|(path, (oid, mode))| {
            (
                path.clone(),
                Change::Put {
                    oid: *oid,
                    mode: *mode,
                },
            )
        })
        .collect();
    let tree = fold(None, &changes, store)?;
    let identity = identity_from_env()?;
    let commit_oid = create_commit(
        &repo,
        tree,
        &[ours, theirs],
        &identity,
        &identity,
        format!("merge {reference}").as_bytes(),
        Vec::new(),
    )?;

    append_ref(&mut log, ref_name.clone(), ours, commit_oid)?;
    if let Some(workspace) = workspace {
        catch_up(&repo, workspace, ours, commit_oid)?;
    }
    println!("{commit_oid}");
    Ok(())
}

fn append_ref(log: &mut Log, name: String, old: Oid, new: Oid) -> Result<()> {
    let sequence = log.state().sequence + 1;
    let epoch = log.state().epoch.max(1);
    let entry = Entry {
        id: EntryId::now(),
        actor: actor(),
        epoch,
        sequence,
        time: now_seconds(),
        operations: vec![Operation::RefUpdated { name, old, new }],
    };
    remote::append(log, entry)?;
    Ok(())
}

fn catch_up(repo: &Repo, mut workspace: Workspace, old: Oid, new: Oid) -> Result<()> {
    let old_tree = tree_of(repo, old)?;
    let new_tree = tree_of(repo, new)?;
    sync_tree(new_tree, old_tree, workspace.root(), repo.objects())?;
    workspace.advance(new)?;
    Ok(())
}

fn tree_of(repo: &Repo, commit: Oid) -> Result<Oid> {
    match repo.read_object(commit)? {
        Object::Commit(commit) => Ok(commit.tree),
        _ => bail!("{commit} is not a commit"),
    }
}

enum Refined {
    Merged(Oid, EntryMode),
    Lines(Vec<std::ops::Range<usize>>),
    Binary,
}

fn refine(
    store: &dyn etymon_repo::ObjectStore,
    base: &etymon_repo::worktree::Files,
    ours: &etymon_repo::worktree::Files,
    theirs: &etymon_repo::worktree::Files,
    path: &[u8],
) -> Result<Refined> {
    let (Some((base_oid, _)), Some((ours_oid, mode)), Some((theirs_oid, _))) =
        (base.get(path), ours.get(path), theirs.get(path))
    else {
        return Ok(Refined::Binary);
    };

    let base_bytes = store.read_blob(*base_oid)?;
    let ours_bytes = store.read_blob(*ours_oid)?;
    let theirs_bytes = store.read_blob(*theirs_oid)?;

    Ok(match merge_text(&base_bytes, &ours_bytes, &theirs_bytes) {
        TextMerge::Merged(content) => Refined::Merged(store.write_blob(&content)?, *mode),
        TextMerge::Conflicted(ranges) => Refined::Lines(ranges),
        TextMerge::Binary => Refined::Binary,
    })
}
