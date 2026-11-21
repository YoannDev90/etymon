//! Commits, branches and the log.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_log::{ChangeId, Entry, EntryId, Log, Operation};
use etymon_repo::tree_builder::fold;
use etymon_repo::worktree::diff;
use etymon_repo::{Repo, create_commit};
use etymon_workspace::Workspace;

use crate::{actor, discover, identity_from_env, now_seconds, parse_oid};

const MAIN: &str = "refs/heads/main";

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

    let changes = diff(repo.root(), base_tree, repo.objects())?;
    if changes.is_empty() {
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
    log.append(entry)?;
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

    log.append(Entry {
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
    })?;
    Ok(())
}

pub fn log(raw: Option<&str>) -> Result<()> {
    let repo: Repo = discover()?;
    let start = match raw {
        Some(raw) => parse_oid(raw)?,
        None => Log::open(repo.log_dir())?
            .state()
            .refs
            .get(MAIN)
            .copied()
            .ok_or_else(|| anyhow!("{MAIN} does not exist yet"))?,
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
    let status = workspace.record()?;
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
    log.append(Entry {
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
    })?;

    workspace.advance(commit_oid)?;
    println!("{commit_oid}");
    Ok(())
}
