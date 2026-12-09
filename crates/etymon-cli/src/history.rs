//! Commits, branches and the log.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use etymon_client::Outbox;
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_core::tag::Tag;
use etymon_core::tree::EntryMode;
use etymon_diff::{TextMerge, merge, merge_text};
use etymon_log::{ChangeId, Entry, EntryId, Log, Operation, State, validate_ref_name};
use etymon_refs::Head;
use etymon_repo::tree_builder::{Change, fold};
use etymon_repo::worktree::flatten;
use etymon_repo::worktree::{diff_reusing, diff_watching};
use etymon_repo::{PathChanges, Ready, Repo, create_commit, merge_base, sync_tree};
use etymon_workspace::{Stats, Workspace};
use serde_json::{Value, json};

use crate::json;
use crate::{actor, discover, identity_from_env, now_seconds, parse_oid, remote};

pub(crate) const MAIN: &str = etymon_refs::MAIN;

pub fn commit(message: &str, branch: Option<&str>, offline: bool, verify: bool) -> Result<()> {
    match Workspace::find(Path::new("."))? {
        Some(workspace) => commit_workspace(workspace, message, offline, verify),
        None => commit_root(message, branch, offline, verify),
    }
}

/// The state an offline commit builds on: the log plus everything still queued.
///
/// Online commits refuse to run while the outbox is not empty. Otherwise they
/// would build on a tip the daemon has not accepted yet and then race the queued
/// entries, which is exactly the kind of split state the outbox exists to avoid.
fn projected_state(log: &Log, outbox: &Outbox, offline: bool) -> Result<State> {
    if offline {
        return Ok(outbox.replay(log)?);
    }
    let queued = outbox.len()?;
    if queued != 0 {
        bail!("{queued} offline commit(s) are waiting; run `etymon sync` first");
    }
    Ok(log.state().clone())
}

fn commit_root(message: &str, branch: Option<&str>, offline: bool, verify: bool) -> Result<()> {
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
    let mut log = Log::open(repo.log_dir())?;
    let outbox = Outbox::open(repo.outbox_dir())?;
    let state = projected_state(&log, &outbox, offline)?;

    let branch = match branch {
        Some(branch) => branch.to_string(),
        None => Head::read_or_default(&repo.head_path())?
            .branch()
            .ok_or_else(|| anyhow!("HEAD is detached; pass --branch"))?
            .to_string(),
    };
    let ref_name = format!("refs/heads/{branch}");
    validate_ref_name(&ref_name)?;
    let head = state.refs.get(&ref_name).copied();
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
    let watching = if offline {
        None
    } else {
        remote::watching(None)
    };
    // A watcher can only add to what the index already knows. With no trusted
    // file stamps there is nothing to add to, and a directory touched in this
    // second may hold a name the watcher has not reported yet: read the tree.
    let recent_dir = all.dirs().values().any(|stamp| stamp.mtime >= now);
    let dirty = if recent_dir || known.files().is_empty() {
        None
    } else {
        match (watching, all.watcher()) {
            (Some((started, _)), Some((known, version))) if started == known => {
                remote::dirty(version, None).filter(|(at, _, _)| *at == started)
            }
            _ => None,
        }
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
        if !offline {
            remote::record(&stats, marker)?;
        }
        println!("nothing to commit");
        return Ok(());
    }

    let hooks = crate::hooks::runner(&repo);
    let env = [("ETYMON_BRANCH", branch.clone())];
    crate::hooks::aborting(&hooks, "pre-commit", repo.root(), &[], &env, verify)?;
    let message = crate::hooks::commit_msg(
        &hooks,
        repo.root(),
        message,
        &crate::hooks::message_path(&repo),
        &env,
        verify,
    )?;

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
        previous: None,
        id: EntryId::now(),
        actor: actor(),
        epoch: state.epoch.max(1),
        sequence: state.sequence + 1,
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
    if offline {
        etymon_storage::sync_filesystem(repo.objects().root())?;
        outbox.push(&entry)?;
        eprintln!("queued {commit_oid}; run `etymon sync`");
    } else {
        remote::append(&mut log, entry)?;
        remote::record(&stats, marker)?;
    }
    crate::hooks::advisory(
        &hooks,
        "post-commit",
        repo.root(),
        &[commit_oid.to_hex()],
        &env,
    );
    println!("{commit_oid}");
    Ok(())
}

pub fn branch(
    name: Option<&str>,
    start: Option<&str>,
    contains: Option<&str>,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let mut log = Log::open(repo.log_dir())?;

    if let Some(contains) = contains {
        let (target, _) = crate::workspace::resolve(&repo, contains)?;
        let tips: Vec<(String, Oid)> = log
            .state()
            .refs
            .iter()
            .filter_map(|(ref_name, oid)| {
                ref_name
                    .strip_prefix("refs/heads/")
                    .map(|short| (short.to_string(), *oid))
            })
            .collect();
        let mut all = vec![target];
        all.extend(tips.iter().map(|(_, oid)| *oid));
        let graph = repo.commit_graph(&all)?;
        let branches: Vec<Value> = tips
            .iter()
            .filter(|(_, oid)| graph.is_ancestor(target, *oid))
            .map(|(name, oid)| json!({"name": name, "commit": oid.to_hex()}))
            .collect();
        if json_output {
            json::emit(&json::value(
                "branch",
                json!({"branches": branches, "contains": target.to_hex()}),
            ))?;
        } else {
            for branch in &branches {
                println!(
                    "{}\t{}",
                    branch["name"].as_str().unwrap_or(""),
                    branch["commit"].as_str().unwrap_or("")
                );
            }
        }
        return Ok(());
    }

    let Some(name) = name else {
        let branches: Vec<Value> = log
            .state()
            .refs
            .iter()
            .filter_map(|(ref_name, oid)| {
                ref_name
                    .strip_prefix("refs/heads/")
                    .map(|short| json!({"name": short, "commit": oid.to_hex()}))
            })
            .collect();
        if json_output {
            json::emit(&json::value("branch", json!({"branches": branches})))?;
        } else {
            for branch in &branches {
                println!(
                    "{}\t{}",
                    branch["name"].as_str().unwrap_or(""),
                    branch["commit"].as_str().unwrap_or("")
                );
            }
        }
        return Ok(());
    };

    let _gc = repo.lock_gc_shared()?;
    let ref_name = format!("refs/heads/{name}");
    validate_ref_name(&ref_name)?;
    let target = match start {
        Some(raw) => parse_oid(raw)?,
        None => {
            let head = Head::read_or_default(&repo.head_path())?;
            let ref_name = head
                .ref_name()
                .ok_or_else(|| anyhow!("HEAD is detached; give a commit to branch from"))?;
            log.state()
                .refs
                .get(ref_name)
                .copied()
                .ok_or_else(|| anyhow!("{ref_name} does not exist"))?
        }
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
        if json_output {
            json::emit(&json::value(
                "branch",
                json!({"branch": name, "commit": target.to_hex(), "changed": false}),
            ))?;
        } else {
            println!("{name} is already at {target}");
        }
        return Ok(());
    }
    if old != Oid::ZERO {
        bail!("branch {name} already exists at {old}");
    }

    let entry = Entry {
        previous: None,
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
    if json_output {
        json::emit(&json::value(
            "branch",
            json!({"branch": name, "commit": target.to_hex(), "changed": true}),
        ))?;
    }
    Ok(())
}

pub fn tag(
    name: Option<&str>,
    target: Option<&str>,
    message: Option<&str>,
    annotate: bool,
    delete: bool,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let mut log = Log::open(repo.log_dir())?;

    if name.is_none() && (target.is_some() || message.is_some() || annotate || delete) {
        bail!("a tag name is required");
    }
    if name.is_none() {
        let tags: Vec<Value> = log
            .state()
            .refs
            .iter()
            .filter_map(|(ref_name, oid)| {
                let short = ref_name.strip_prefix("refs/tags/")?;
                let object = repo.read_object(*oid).ok()?;
                let (target, target_type, annotated, message) = match object {
                    Object::Tag(tag) => (
                        tag.object.to_hex(),
                        tag.target_type.name().to_string(),
                        true,
                        Some(String::from_utf8_lossy(&tag.message).into_owned()),
                    ),
                    object => (oid.to_hex(), object.kind().name().to_string(), false, None),
                };
                Some(json!({
                    "name": short,
                    "ref": ref_name,
                    "object": oid.to_hex(),
                    "target": target,
                    "type": target_type,
                    "annotated": annotated,
                    "message": message,
                }))
            })
            .collect();
        if json_output {
            json::emit(&json::value("tag", json!({"tags": tags})))?;
        } else {
            for tag in &tags {
                let name = tag["name"].as_str().unwrap_or("");
                let object = tag["object"].as_str().unwrap_or("");
                let target = tag["target"].as_str().unwrap_or("");
                let kind = tag["type"].as_str().unwrap_or("");
                if tag["annotated"].as_bool().unwrap_or(false) {
                    println!("{name}\t{object}\t{kind} -> {target}");
                } else {
                    println!("{name}\t{object}\t{kind}");
                }
            }
        }
        return Ok(());
    }

    let name = name.expect("name checked above");
    let ref_name = format!("refs/tags/{name}");
    validate_ref_name(&ref_name)?;
    let old = log.state().refs.get(&ref_name).copied();

    if delete {
        let Some(old) = old else {
            bail!("tag {name} does not exist");
        };
        append_ref_update(&mut log, ref_name.clone(), old, Oid::ZERO)?;
        if json_output {
            json::emit(&json::value(
                "tag",
                json!({"name": name, "deleted": true, "object": old.to_hex()}),
            ))?;
        } else {
            println!("deleted tag {name}");
        }
        return Ok(());
    }

    if old.is_some() {
        bail!("tag {name} already exists");
    }

    if annotate && message.is_none() {
        bail!("an annotated tag needs a message; pass -m");
    }
    let annotated = annotate || message.is_some();
    let (target_oid, _) = crate::workspace::resolve(&repo, target.unwrap_or("HEAD"))?;
    let target_object = repo.read_object(target_oid)?;
    let new = if annotated {
        let tag = Tag {
            object: target_oid,
            target_type: target_object.kind(),
            name: name.to_string(),
            tagger: Some(identity_from_env()?),
            extra: Vec::new(),
            message: message.unwrap_or("").as_bytes().to_vec(),
        };
        repo.write_object(&Object::Tag(tag))?
    } else {
        target_oid
    };

    append_ref_update(&mut log, ref_name.clone(), Oid::ZERO, new)?;
    if json_output {
        json::emit(&json::value(
            "tag",
            json!({
                "name": name,
                "ref": ref_name,
                "object": new.to_hex(),
                "target": target_oid.to_hex(),
                "type": target_object.kind().name(),
                "annotated": annotated,
            }),
        ))?;
    } else {
        println!("{name}\t{new}");
    }
    Ok(())
}

fn append_ref_update(log: &mut Log, name: String, old: Oid, new: Oid) -> Result<()> {
    validate_ref_name(&name)?;
    let entry = Entry {
        previous: None,
        id: EntryId::now(),
        actor: actor(),
        epoch: log.state().epoch.max(1),
        sequence: log.state().sequence + 1,
        time: now_seconds(),
        operations: vec![Operation::RefUpdated { name, old, new }],
    };
    remote::append(log, entry)
}

pub fn log(raw: Option<&str>, limit: usize, json_output: bool) -> Result<()> {
    let repo: Repo = discover()?;
    let start = match raw {
        Some(raw) => parse_oid(raw)?,
        None => {
            let log = Log::open(repo.log_dir())?;
            let name = Workspace::find(Path::new("."))?
                .map(|workspace| workspace.branch().to_string())
                .filter(|branch| !branch.is_empty());
            match name {
                Some(name) => log
                    .state()
                    .refs
                    .get(&name)
                    .copied()
                    .ok_or_else(|| anyhow!("{name} does not exist yet"))?,
                None => Head::read_or_default(&repo.head_path())?
                    .resolve(&log)
                    .ok_or_else(|| anyhow!("HEAD does not point at a commit"))?,
            }
        }
    };

    let mut stack = vec![start];
    let mut seen = HashSet::new();
    let mut commits = Vec::new();
    let mut truncated = false;
    while let Some(oid) = stack.pop() {
        if !seen.insert(oid) {
            continue;
        }
        if limit > 0 && commits.len() == limit {
            truncated = true;
            break;
        }
        let Object::Commit(commit) = repo.read_object(oid)? else {
            bail!("{oid} is not a commit");
        };
        if json_output {
            commits.push(json!({
                "oid": oid.to_hex(),
                "tree": commit.tree.to_hex(),
                "parents": commit.parents.iter().map(|oid| oid.to_hex()).collect::<Vec<_>>(),
                "author": identity_json(&commit.author),
                "committer": identity_json(&commit.committer),
                "message": String::from_utf8_lossy(&commit.message),
            }));
        } else {
            println!("commit {oid}");
            println!("Author: {}", commit.author.encode());
            println!();
            for line in String::from_utf8_lossy(&commit.message).lines() {
                println!("    {line}");
            }
            println!();
        }
        for parent in commit.parents.iter().rev() {
            stack.push(*parent);
        }
    }
    if json_output {
        json::emit(&json::value(
            "log",
            json!({"commits": commits, "truncated": truncated}),
        ))?;
    }
    Ok(())
}

fn identity_json(identity: &etymon_core::commit::Identity) -> Value {
    json!({
        "name": identity.name,
        "email": identity.email,
        "time": identity.time,
        "tz": identity.tz,
    })
}

/// Shows the ref movements recorded in the log, newest first.
pub fn reflog(reference: Option<&str>) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let head = Head::read_or_default(&repo.head_path())?;

    let name = match reference {
        Some("HEAD") => head
            .ref_name()
            .ok_or_else(|| anyhow!("HEAD is detached"))?
            .to_string(),
        Some(reference) => etymon_refs::full_ref_name(reference)?,
        None => Workspace::find(Path::new("."))?
            .map(|workspace| workspace.branch().to_string())
            .filter(|branch| !branch.is_empty())
            .or_else(|| head.ref_name().map(str::to_string))
            .unwrap_or_else(|| MAIN.to_string()),
    };

    let entries = etymon_refs::reflog(&log, Some(&name));
    if entries.is_empty() {
        println!("no reflog for {name}");
        return Ok(());
    }
    for entry in entries {
        println!(
            "{}\t{}\t{}\t{}..{}",
            entry.sequence,
            entry.time,
            entry.actor,
            short(&entry.old),
            short(&entry.new)
        );
    }
    Ok(())
}

fn short(oid: &Oid) -> String {
    if *oid == Oid::ZERO {
        "0000000000000000".to_string()
    } else {
        oid.to_hex()[..16].to_string()
    }
}

fn commit_workspace(
    mut workspace: Workspace,
    message: &str,
    offline: bool,
    verify: bool,
) -> Result<()> {
    let root = workspace.root().to_path_buf();
    let repo = workspace.repo().clone();
    let mut log = Log::open(repo.log_dir())?;
    let outbox = Outbox::open(repo.outbox_dir())?;
    let state = projected_state(&log, &outbox, offline)?;
    let watching = if offline {
        None
    } else {
        remote::watching(Some(&root))
    };
    let dirty = match (watching, workspace.watcher()) {
        (Some((started, _)), Some((known, version))) if started == known => {
            remote::dirty(version, Some(&root)).filter(|(at, _, _)| *at == started)
        }
        _ => None,
    };

    let _ = match dirty {
        Some((started, version, paths)) => {
            workspace.prepare_watching(Some(&paths), Some((started, version)))?
        }
        None => workspace.prepare_watching(None, watching)?,
    };
    let ref_name = workspace.branch().to_string();
    if ref_name.is_empty() {
        bail!("this workspace is detached; check out a branch first");
    }
    validate_ref_name(&ref_name)?;

    let base = workspace.base();
    let tip = state.refs.get(&ref_name).copied().unwrap_or(Oid::ZERO);

    let base_tree = match base {
        Oid::ZERO => None,
        commit => match repo.read_object(commit)? {
            Object::Commit(commit) => Some(commit.tree),
            _ => bail!("{commit} is not a commit"),
        },
    };

    if workspace.changes().is_empty() {
        if tip != base {
            let tip_tree = tree_of(&repo, tip)?;
            let previous = base_tree.unwrap_or(fold(None, &PathChanges::new(), repo.objects())?);
            sync_tree(tip_tree, previous, workspace.root(), repo.objects())?;
            workspace.advance(tip)?;
            println!("nothing to commit; moved to {tip}");
        } else {
            // The stamps are still worth keeping: the next record can read less.
            workspace.save()?;
            println!("nothing to commit");
        }
        return Ok(());
    }

    let workspace_tree = fold(base_tree, &workspace.changes(), repo.objects())?;
    if Some(workspace_tree) == base_tree {
        // The worktree went back to its base (or the recorded changes cancel
        // out). Drop the overlay rather than sealing an empty commit.
        workspace.advance(base)?;
        println!("nothing to commit");
        return Ok(());
    }

    // The branch moved while this workspace was editing. Rebase the overlay onto
    // the current tip: a non-overlapping change settles cleanly, an overlapping
    // one is a conflict for the person to resolve.
    let (tree, parent, moved) = if tip == base {
        (workspace_tree, base, false)
    } else {
        let tip_tree = tree_of(&repo, tip)?;
        let plan = plan_merge_trees(&repo, base_tree, tip_tree, workspace_tree)?;
        for block in &plan.blocked {
            println!(
                "conflict {} ({})",
                String::from_utf8_lossy(&block.path),
                block.said()
            );
        }
        if !plan.blocked.is_empty() {
            bail!(
                "{} conflicting path(s) between the workspace and {ref_name}; nothing was written",
                plan.blocked.len()
            );
        }

        let changes: PathChanges = plan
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
        let merged = fold(None, &changes, repo.objects())?;
        if merged == tip_tree {
            let previous = base_tree.unwrap_or(fold(None, &PathChanges::new(), repo.objects())?);
            sync_tree(merged, previous, workspace.root(), repo.objects())?;
            workspace.advance(tip)?;
            println!("nothing to commit");
            return Ok(());
        }
        (merged, tip, true)
    };

    let hooks = crate::hooks::runner(&repo);
    let branch = ref_name
        .strip_prefix("refs/heads/")
        .unwrap_or(&ref_name)
        .to_string();
    let env = [("ETYMON_BRANCH", branch)];
    crate::hooks::aborting(&hooks, "pre-commit", &root, &[], &env, verify)?;
    let message = crate::hooks::commit_msg(
        &hooks,
        &root,
        message,
        &crate::hooks::message_path(&repo),
        &env,
        verify,
    )?;

    let identity = identity_from_env()?;
    let parents: Vec<Oid> = if parent == Oid::ZERO {
        Vec::new()
    } else {
        vec![parent]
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
        previous: None,
        id: EntryId::now(),
        actor: actor(),
        epoch: state.epoch.max(1),
        sequence: state.sequence + 1,
        time: now_seconds(),
        operations: vec![
            Operation::ChangeCreated {
                change,
                base: parent,
            },
            Operation::ChangeSealed {
                change,
                commit: commit_oid,
            },
            Operation::RefUpdated {
                name: ref_name,
                old: parent,
                new: commit_oid,
            },
        ],
    };
    if offline {
        etymon_storage::sync_filesystem(repo.objects().root())?;
        outbox.push(&entry)?;
    } else {
        remote::append(&mut log, entry)?;
    }

    if moved {
        let previous = base_tree.unwrap_or(fold(None, &PathChanges::new(), repo.objects())?);
        sync_tree(tree, previous, workspace.root(), repo.objects())?;
    }
    workspace.advance(commit_oid)?;
    if offline {
        eprintln!("queued {commit_oid}; run `etymon sync`");
    }
    crate::hooks::advisory(&hooks, "post-commit", &root, &[commit_oid.to_hex()], &env);
    println!("{commit_oid}");
    Ok(())
}

/// Sends queued offline entries to the daemon, removing each one it accepts.
///
/// A stale entry stops the sync and stays queued. The daemon's ref precondition is
/// what decides; the client never guesses that an old tip is close enough.
pub fn sync() -> Result<()> {
    let repo = discover()?;
    let outbox = Outbox::open(repo.outbox_dir())?;
    if outbox.is_empty()? {
        println!("nothing to sync");
        return Ok(());
    }

    let mut log = Log::open(repo.log_dir())?;
    let entries = outbox.entries()?;
    let total = entries.len();
    let mut synced = 0;
    for entry in entries {
        let id = entry.id;
        remote::append(&mut log, entry).with_context(|| format!("sync entry {id}"))?;
        outbox.remove(id)?;
        synced += 1;
    }
    println!(
        "synced {synced} of {total} queued entr{}",
        if total == 1 { "y" } else { "ies" }
    );
    Ok(())
}

pub fn integrate(reference: &str, force: bool) -> Result<()> {
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
    let mut log = Log::open(repo.log_dir())?;
    let workspace = Workspace::find(Path::new("."))?;

    let (ref_name, ours) = match &workspace {
        Some(workspace) => {
            if !workspace.status()?.is_empty() || !workspace.changes().is_empty() {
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
            let theirs = crate::workspace::resolve(&repo, reference)?.0;
            if !root_matches_any(&repo, &[tip, theirs])? {
                bail!("commit your changes first: the repository is not clean");
            }
            (MAIN.to_string(), tip)
        }
    };

    let cwd = match &workspace {
        Some(workspace) => workspace.root().to_path_buf(),
        None => repo.root().to_path_buf(),
    };
    let tip = merge_into(&repo, &mut log, &ref_name, ours, reference, force, false)?;
    match workspace {
        Some(workspace) if tip != ours => catch_up(&repo, workspace, ours, tip)?,
        None if tip != ours => sync_root(&repo, ours, tip)?,
        _ => {}
    }
    if tip != ours {
        let branch = ref_name
            .strip_prefix("refs/heads/")
            .unwrap_or(&ref_name)
            .to_string();
        crate::hooks::advisory(
            &crate::hooks::runner(&repo),
            "post-merge",
            &cwd,
            &[tip.to_hex()],
            &[("ETYMON_BRANCH", branch)],
        );
    }
    Ok(())
}

/// Marks a branch ready to integrate, or takes the mark back.
///
/// The commit is recorded, not just the name: an approval is about a change, so a
/// branch that moves afterwards is no longer approved.
pub fn approve(reference: &str, drop: bool, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let (tip, name) = crate::workspace::resolve(&repo, reference)?;
    let branch = name
        .strip_prefix("refs/heads/")
        .unwrap_or(reference)
        .to_string();
    validate_ref_name(&format!("refs/heads/{branch}"))?;

    let mut ready = repo.read_ready()?;
    let entry = ready.iter().position(|entry| entry.branch == branch);

    if drop {
        let Some(at) = entry else {
            if json_output {
                json::emit(&json::value(
                    "approve",
                    json!({"branch": branch, "ready": false, "changed": false}),
                ))?;
            } else {
                println!("{branch} was not marked ready");
            }
            return Ok(());
        };
        ready.remove(at);
        repo.write_ready(&ready)?;
        if json_output {
            json::emit(&json::value(
                "approve",
                json!({"branch": branch, "ready": false, "changed": true}),
            ))?;
        } else {
            println!("no longer ready: {branch}");
        }
        return Ok(());
    }

    match repo.read_object(tip)? {
        Object::Commit(_) => {}
        _ => bail!("{reference} is not a commit"),
    }

    // Marking a branch that moved replaces the entry: an approval names a commit, and
    // marking again is also how a branch a merge stopped on is offered another try.
    match entry {
        Some(at) if ready[at].commit == tip && !ready[at].blocked => {
            if json_output {
                json::emit(&json::value(
                    "approve",
                    json!({
                        "branch": branch,
                        "commit": tip.to_hex(),
                        "ready": true,
                        "changed": false,
                    }),
                ))?;
            } else {
                println!("{branch} was already marked ready");
            }
            return Ok(());
        }
        Some(at) => {
            ready[at].commit = tip;
            ready[at].blocked = false;
        }
        None => ready.push(Ready {
            commit: tip,
            branch: branch.clone(),
            blocked: false,
        }),
    }
    repo.write_ready(&ready)?;
    if json_output {
        json::emit(&json::value(
            "approve",
            json!({
                "branch": branch,
                "commit": tip.to_hex(),
                "ready": true,
                "changed": true,
            }),
        ))?;
    } else {
        println!("ready: {branch} at {}", &tip.to_hex()[..16]);
    }
    Ok(())
}

/// Integrates every branch marked ready, in the order they were approved.
///
/// Stops at the first one that cannot be merged and leaves it, and everything after
/// it, ready: a failed merge is a question for a person, not something to skip past.
pub fn integrate_all(force: bool, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let mut log = Log::open(repo.log_dir())?;
    let workspace = Workspace::find(Path::new("."))?;
    if let Some(workspace) = &workspace {
        if workspace.branch() != MAIN {
            bail!(
                "integrate --all merges into main; this workspace is on {}",
                workspace.branch()
            );
        }
        if !workspace.status()?.is_empty() || !workspace.changes().is_empty() {
            bail!("commit your changes first: this workspace is not clean");
        }
    }

    let mut ready = repo.read_ready()?;
    if ready.is_empty() {
        if json_output {
            json::emit(&json::value(
                "integrate",
                json!({"integrated": 0, "remaining": [], "notes": ["nothing is marked ready"]}),
            ))?;
        } else {
            println!("nothing is marked ready");
        }
        return Ok(());
    }

    let before = log
        .state()
        .refs
        .get(MAIN)
        .copied()
        .ok_or_else(|| anyhow!("{MAIN} does not exist"))?;
    if workspace.is_none() {
        let mut bases = vec![before];
        for entry in &ready {
            let ref_name = format!("refs/heads/{}", entry.branch);
            if let Some(tip) = log.state().refs.get(&ref_name) {
                bases.push(*tip);
            }
        }
        if !root_matches_any(&repo, &bases)? {
            bail!("commit your changes first: the repository is not clean");
        }
    }
    let mut ours = before;
    let mut done = 0;
    let mut notes = Vec::new();

    while let Some(entry) = ready.first().cloned() {
        let ref_name = format!("refs/heads/{}", entry.branch);
        if validate_ref_name(&ref_name).is_err() {
            let note = format!("{} is not a branch name; dropping it", entry.branch);
            if json_output {
                notes.push(note);
            } else {
                println!("{note}");
            }
            ready.remove(0);
            repo.write_ready(&ready)?;
            continue;
        }
        let tip = log.state().refs.get(&ref_name).copied();

        let Some(tip) = tip else {
            let note = format!("{} is gone; dropping it from the list", entry.branch);
            if json_output {
                notes.push(note);
            } else {
                println!("{note}");
            }
            ready.remove(0);
            repo.write_ready(&ready)?;
            continue;
        };
        if tip != entry.commit {
            let note = format!(
                "{} moved since it was approved; approve it again",
                entry.branch
            );
            if json_output {
                notes.push(note);
            } else {
                println!("{note}");
            }
            ready.remove(0);
            repo.write_ready(&ready)?;
            continue;
        }

        match merge_into(
            &repo,
            &mut log,
            MAIN,
            ours,
            &entry.branch,
            force,
            json_output,
        ) {
            Ok(merged) => {
                ours = merged;
                done += 1;
                crate::hooks::advisory(
                    &crate::hooks::runner(&repo),
                    "post-merge",
                    repo.root(),
                    &[merged.to_hex()],
                    &[("ETYMON_BRANCH", MAIN.to_string())],
                );
                ready.remove(0);
                repo.write_ready(&ready)?;
            }
            Err(error) => {
                // The branch stays first in the list, marked, so that the screen that
                // shows it also shows what is in the way.
                ready[0].blocked = true;
                repo.write_ready(&ready)?;
                return Err(error.context(format!(
                    "stopped at {} after {done} integrated; it and {} more stay ready",
                    entry.branch,
                    ready.len()
                )));
            }
        }
    }

    match workspace {
        Some(workspace) if done > 0 => catch_up(&repo, workspace, before, ours)?,
        None if done > 0 => sync_root(&repo, before, ours)?,
        _ => {}
    }
    if json_output {
        let remaining: Vec<&str> = ready.iter().map(|entry| entry.branch.as_str()).collect();
        json::emit(&json::value(
            "integrate",
            json!({"integrated": done, "remaining": remaining, "notes": notes}),
        ))?;
    } else {
        println!("{done} integrated");
    }
    Ok(())
}

/// A place where a merge stops: the path, and what is in the way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// The file.
    pub path: Vec<u8>,
    /// One-based line ranges of the merged file that disagree, empty for a binary.
    pub lines: Vec<(usize, usize)>,
    /// Whether the file is binary rather than lines.
    pub binary: bool,
}

impl Block {
    /// How to say what is in the way, in a few words.
    #[must_use]
    pub fn said(&self) -> String {
        if self.binary {
            return "binary".to_string();
        }
        let lines: Vec<String> = self
            .lines
            .iter()
            .map(|(start, end)| format!("{start}-{end}"))
            .collect();
        format!("lines {}", lines.join(", "))
    }
}

/// What merging two commits would write, worked out without writing anything.
struct Plan {
    /// The merged files, when the merge settles every path.
    files: etymon_repo::worktree::Files,
    /// The paths it cannot settle.
    blocked: Vec<Block>,
}

/// Works out a merge of `ours` and `theirs` over `base`.
fn plan_merge(repo: &Repo, base: Oid, ours: Oid, theirs: Oid) -> Result<Plan> {
    plan_merge_trees(
        repo,
        Some(tree_of(repo, base)?),
        tree_of(repo, ours)?,
        tree_of(repo, theirs)?,
    )
}

/// Works out a merge of two trees over an optional base tree.
///
/// A workspace has a tree but no commit, so this is the form used when an overlay
/// has to be rebased onto a branch that moved.
fn plan_merge_trees(repo: &Repo, base: Option<Oid>, ours: Oid, theirs: Oid) -> Result<Plan> {
    let store = repo.objects();
    let base_files = match base {
        Some(tree) => flatten(tree, store)?,
        None => etymon_repo::worktree::Files::new(),
    };
    let ours_files = flatten(ours, store)?;
    let theirs_files = flatten(theirs, store)?;
    let mut merged = merge(&base_files, &ours_files, &theirs_files);

    let mut blocked = Vec::new();
    for path in std::mem::take(&mut merged.conflicts) {
        match refine(store, &base_files, &ours_files, &theirs_files, &path)? {
            Refined::Merged(oid, mode) => {
                merged.files.insert(path, (oid, mode));
            }
            Refined::Lines(ranges) => blocked.push(Block {
                path,
                lines: ranges
                    .iter()
                    .map(|range| (range.start + 1, range.end))
                    .collect(),
                binary: false,
            }),
            Refined::Binary => blocked.push(Block {
                path,
                lines: Vec::new(),
                binary: true,
            }),
        }
    }

    Ok(Plan {
        files: merged.files,
        blocked,
    })
}

/// The paths where merging `theirs` into `ours` would stop, without merging.
pub fn blockers(repo: &Repo, ours: Oid, theirs: Oid) -> Result<Vec<Block>> {
    let Some(base) = merge_base(repo, ours, theirs)? else {
        return Ok(Vec::new());
    };
    if base == ours || base == theirs {
        // A fast-forward or a branch already contained: nothing to settle.
        return Ok(Vec::new());
    }
    Ok(plan_merge(repo, base, ours, theirs)?.blocked)
}

/// Merges `reference` into `ours`, moving `ref_name`, and returns the new tip.
///
/// The workspace, if there is one, is left to the caller: a run that integrates
/// several branches wants to write the files once, at the end.
fn merge_into(
    repo: &Repo,
    log: &mut Log,
    ref_name: &str,
    ours: Oid,
    reference: &str,
    force: bool,
    quiet: bool,
) -> Result<Oid> {
    let (theirs, _) = crate::workspace::resolve(repo, reference)?;
    let base = merge_base(repo, ours, theirs)?
        .ok_or_else(|| anyhow!("{ours} and {theirs} share no history"))?;

    if base == ours {
        append_ref(log, ref_name.to_string(), ours, theirs)?;
        if !quiet {
            println!("fast-forwarded {ref_name} to {theirs}");
        }
        return Ok(theirs);
    }
    if base == theirs {
        if !quiet {
            println!("{ref_name} already contains {reference}");
        }
        return Ok(ours);
    }

    let semantic = crate::semantic::cache_for(repo)?;
    let found = etymon_semantic::conflicts(
        &crate::semantic::symbols_at(repo, &semantic, base)?,
        &crate::semantic::symbols_at(repo, &semantic, ours)?,
        &crate::semantic::symbols_at(repo, &semantic, theirs)?,
    );
    let structural: Vec<_> = found
        .iter()
        .filter(|found| !found.verdict.text_can_merge())
        .collect();
    if !structural.is_empty() {
        if !quiet {
            for conflict in &structural {
                println!("conflict {} (semantic)", conflict.symbol);
                println!("  ours    {}", conflict.ours);
                println!("  theirs  {}", conflict.theirs);
            }
        }
        if !force {
            bail!(
                "{} semantic conflict(s); nothing was written (pass --force to merge anyway)",
                structural.len()
            );
        }
        if !quiet {
            println!("merging anyway: the tree may not compile");
        }
    }

    let plan = plan_merge(repo, base, ours, theirs)?;
    if !quiet {
        for block in &plan.blocked {
            println!(
                "conflict {} ({})",
                String::from_utf8_lossy(&block.path),
                block.said()
            );
        }
    }
    if !plan.blocked.is_empty() {
        bail!(
            "{} conflicting path(s); nothing was written",
            plan.blocked.len()
        );
    }

    let store = repo.objects();
    let changes: PathChanges = plan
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
        repo,
        tree,
        &[ours, theirs],
        &identity,
        &identity,
        format!("merge {reference}").as_bytes(),
        Vec::new(),
    )?;

    append_ref(log, ref_name.to_string(), ours, commit_oid)?;
    if !quiet {
        println!("{commit_oid}");
    }
    Ok(commit_oid)
}

fn append_ref(log: &mut Log, name: String, old: Oid, new: Oid) -> Result<()> {
    validate_ref_name(&name)?;
    let sequence = log.state().sequence + 1;
    let epoch = log.state().epoch.max(1);
    let entry = Entry {
        previous: None,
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

/// Whether the repository's own directory matches `base`.
///
/// The root has no workspace state, so it is read with the same stat cache as a
/// workspace scan.
fn root_matches(repo: &Repo, base: Oid) -> Result<bool> {
    let base_tree = Some(tree_of(repo, base)?);
    let now = now_seconds();
    let known = Stats::read(&repo.index_path()).trusted_before(now);
    let (changes, _scan) = diff_reusing(repo.root(), base_tree, repo.objects(), &known)?;
    Ok(changes.is_empty())
}

/// Whether the repository's own directory matches any of `bases`.
///
/// A root used to prepare branches on is not "dirty" when it matches one of the
/// commits about to be merged: that content is already saved, so replacing the
/// root with the merge result loses nothing.
fn root_matches_any(repo: &Repo, bases: &[Oid]) -> Result<bool> {
    for base in bases {
        if root_matches(repo, *base)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Writes a merge result into the repository's own directory.
fn sync_root(repo: &Repo, old: Oid, new: Oid) -> Result<()> {
    if old == new {
        return Ok(());
    }
    let old_tree = tree_of(repo, old)?;
    let new_tree = tree_of(repo, new)?;
    sync_tree(new_tree, old_tree, repo.root(), repo.objects())?;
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
    let (Some((base_oid, base_mode)), Some((ours_oid, ours_mode)), Some((theirs_oid, theirs_mode))) =
        (base.get(path), ours.get(path), theirs.get(path))
    else {
        return Ok(Refined::Binary);
    };

    if ours_mode != base_mode && theirs_mode != base_mode && ours_mode != theirs_mode {
        return Ok(Refined::Binary);
    }
    let mode = if ours_mode == base_mode {
        *theirs_mode
    } else {
        *ours_mode
    };

    let base_bytes = store.read_blob(*base_oid)?;
    let ours_bytes = store.read_blob(*ours_oid)?;
    let theirs_bytes = store.read_blob(*theirs_oid)?;

    Ok(match merge_text(&base_bytes, &ours_bytes, &theirs_bytes) {
        TextMerge::Merged(content) => Refined::Merged(store.write_blob(&content)?, mode),
        TextMerge::Conflicted(ranges) => Refined::Lines(ranges),
        TextMerge::Binary => Refined::Binary,
    })
}
