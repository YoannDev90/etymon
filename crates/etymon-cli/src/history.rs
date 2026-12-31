//! Commits, branches and the log.

use std::collections::{BTreeMap, HashSet};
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
use etymon_repo::worktree::{diff_reusing_with, diff_watching_with};
use etymon_repo::{PathChanges, Ready, Repo, create_commit, merge_base, sync_tree};
use etymon_workspace::{Stats, Workspace};
use serde_json::{Value, json};

use crate::json;
use crate::{actor, discover, identity_from_env, now_seconds, remote};

pub(crate) const MAIN: &str = etymon_refs::MAIN;

pub fn commit(
    message: Option<&str>,
    branch: Option<&str>,
    offline: bool,
    verify: bool,
    amend: bool,
) -> Result<()> {
    match Workspace::find(Path::new("."))? {
        Some(workspace) => commit_workspace(workspace, message, offline, verify, amend),
        None => commit_root(message, branch, offline, verify, amend),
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

fn commit_root(
    message: Option<&str>,
    branch: Option<&str>,
    offline: bool,
    verify: bool,
    amend: bool,
) -> Result<()> {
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
    let old = if amend {
        let Some(commit) = head else {
            bail!("nothing to amend");
        };
        match repo.read_object(commit)? {
            Object::Commit(commit) => Some(commit),
            _ => bail!("{ref_name} points at {commit}, which is not a commit"),
        }
    } else {
        None
    };
    let config = crate::config::Config::load(Some(repo.root()))?;
    let initial = old
        .as_ref()
        .map(|commit| String::from_utf8_lossy(&commit.message).into_owned())
        .unwrap_or_default();
    let message = if amend {
        Some(crate::config::resolve_message(
            message,
            &initial,
            &crate::hooks::message_path(&repo),
            &config,
        )?)
    } else {
        message.map(str::to_string)
    };
    let base_tree = match head {
        Some(commit) => match repo.read_object(commit)? {
            Object::Commit(commit) => Some(commit.tree),
            _ => bail!("{ref_name} points at {commit}, which is not a commit"),
        },
        None => None,
    };

    let ignore = repo.ignore()?;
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

    let stage = crate::stage::Stage::read(&repo)?;
    let (changes, stats, marker) = if !stage.is_empty() {
        (stage.changes(), None, None)
    } else {
        match dirty {
            Some((started, version, mut paths)) => {
                // A stamp taken in this same second is not trustworthy either way.
                paths.extend(
                    all.files()
                        .iter()
                        .filter(|(_, stamp)| stamp.mtime >= now)
                        .map(|(path, _)| path.clone()),
                );
                let (changes, scan) = diff_watching_with(
                    repo.root(),
                    base_tree,
                    repo.objects(),
                    &known,
                    &paths,
                    &ignore,
                )?;
                (changes, Some(scan.index), Some((started, version)))
            }
            None => {
                let (changes, scan) =
                    diff_reusing_with(repo.root(), base_tree, repo.objects(), &known, &ignore)?;
                (changes, Some(scan.index), watching)
            }
        }
    };

    let message_changed = amend && message.as_deref() != Some(initial.as_str());
    if changes.is_empty() && !message_changed {
        if !offline && let Some(stats) = &stats {
            remote::record(stats, marker)?;
        }
        println!(
            "{}",
            if amend {
                "nothing to amend"
            } else {
                "nothing to commit"
            }
        );
        return Ok(());
    }

    let hooks = crate::hooks::runner(&repo);
    let env = [("ETYMON_BRANCH", branch.clone())];
    crate::hooks::aborting(&hooks, "pre-commit", repo.root(), &[], &env, verify)?;
    let message = match message {
        Some(message) => message,
        None => {
            crate::config::resolve_message(None, "", &crate::hooks::message_path(&repo), &config)?
        }
    };
    let message = crate::hooks::commit_msg(
        &hooks,
        repo.root(),
        &message,
        &crate::hooks::message_path(&repo),
        &env,
        verify,
    )?;

    let tree = fold(base_tree, &changes, repo.objects())?;
    if verify {
        let actor = actor();
        let found = crate::owners::evaluate_trees(
            &repo,
            base_tree,
            tree,
            &crate::owners::Subjects {
                actor: &actor,
                approvers: &[],
                authors: &[],
            },
        )?;
        crate::owners::refuse_forbidden(&found, "commit")?;
    }
    let identity = identity_from_env()?;
    let base = match &old {
        Some(commit) => commit.parents.first().copied().unwrap_or(Oid::ZERO),
        None => head.unwrap_or(Oid::ZERO),
    };
    let parents: Vec<Oid> = match &old {
        Some(commit) => commit.parents.clone(),
        None => head.into_iter().collect(),
    };
    let ref_old = head.unwrap_or(Oid::ZERO);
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
                old: ref_old,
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
        if let Some(stats) = &stats {
            remote::record(stats, marker)?;
        }
    }
    if !stage.is_empty() {
        crate::stage::Stage::clear(&repo)?;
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
        Some(raw) => crate::semantic::resolve(&repo, raw)?,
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

/// Options for `etymon log`.
pub struct LogOptions<'a> {
    /// Revision to start from.
    pub start: Option<&'a str>,
    /// Maximum number of commits; zero is unlimited.
    pub limit: usize,
    /// One line per commit.
    pub oneline: bool,
    /// Draw a text graph.
    pub graph: bool,
    /// Walk every branch and tag.
    pub all: bool,
    /// Include the patch.
    pub patch: bool,
    /// Only commits whose message contains this text.
    pub grep: Option<&'a str>,
    /// Include a per-file stat.
    pub stat: bool,
}

pub fn log(options: LogOptions<'_>, json_output: bool) -> Result<()> {
    let repo: Repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let starts: Vec<Oid> = if options.all {
        let mut tips: Vec<Oid> = log
            .state()
            .refs
            .iter()
            .filter(|(name, _)| name.starts_with("refs/heads/") || name.starts_with("refs/tags/"))
            .map(|(_, oid)| *oid)
            .collect();
        tips.sort();
        tips.dedup();
        if tips.is_empty() {
            bail!("no refs to walk");
        }
        tips
    } else {
        let start = match options.start {
            Some(raw) => crate::semantic::resolve(&repo, raw)?,
            None => {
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
        vec![start]
    };

    let mut stack = starts;
    let mut seen = HashSet::new();
    let mut commits: Vec<(Oid, etymon_core::commit::Commit)> = Vec::new();
    while let Some(oid) = stack.pop() {
        if !seen.insert(oid) {
            continue;
        }
        let commit = match repo.read_object(oid)? {
            Object::Commit(commit) => commit,
            Object::Tag(tag) => {
                stack.push(tag.object);
                continue;
            }
            _ => bail!("{oid} is not a commit"),
        };
        for parent in commit.parents.iter().rev() {
            stack.push(*parent);
        }
        if let Some(grep) = options.grep {
            let needle = grep.to_lowercase();
            if !String::from_utf8_lossy(&commit.message)
                .to_lowercase()
                .contains(&needle)
            {
                continue;
            }
        }
        commits.push((oid, commit));
    }
    let truncated = options.limit > 0 && commits.len() > options.limit;
    if options.limit > 0 {
        commits.truncate(options.limit);
    }

    let config = crate::config::Config::load(Some(repo.root()))?;
    let color = crate::config::color_enabled(&config);

    if json_output {
        let commits: Vec<Value> = commits
            .iter()
            .map(|(oid, commit)| {
                json!({
                    "oid": oid.to_hex(),
                    "tree": commit.tree.to_hex(),
                    "parents": commit.parents.iter().map(|oid| oid.to_hex()).collect::<Vec<_>>(),
                    "author": identity_json(&commit.author),
                    "committer": identity_json(&commit.committer),
                    "message": String::from_utf8_lossy(&commit.message),
                })
            })
            .collect();
        json::emit(&json::value(
            "log",
            json!({"commits": commits, "truncated": truncated}),
        ))?;
        return Ok(());
    }

    let mut lanes: Vec<Oid> = Vec::new();
    for (oid, commit) in &commits {
        let (first, rest) = if options.graph {
            let lane = lanes
                .iter()
                .position(|lane| lane == oid)
                .unwrap_or_else(|| {
                    lanes.push(*oid);
                    lanes.len() - 1
                });
            let first: String = (0..lanes.len())
                .map(|index| if index == lane { "* " } else { "| " })
                .collect();
            let rest: String = (0..lanes.len()).map(|_| "| ").collect();
            if commit.parents.is_empty() {
                lanes.remove(lane);
            } else {
                lanes[lane] = commit.parents[0];
                for parent in &commit.parents[1..] {
                    if !lanes.contains(parent) {
                        lanes.insert(lane + 1, *parent);
                    }
                }
            }
            let mut unique = HashSet::new();
            lanes.retain(|lane| unique.insert(*lane));
            (first, rest)
        } else {
            (String::new(), String::new())
        };

        if options.oneline {
            let subject = String::from_utf8_lossy(&commit.message)
                .lines()
                .next()
                .unwrap_or("")
                .to_string();
            println!("{first}{} {subject}", &oid.to_hex()[..12]);
        } else {
            println!("{first}commit {oid}");
            println!("{rest}Author: {}", commit.author.encode());
            println!("{rest}");
            for line in String::from_utf8_lossy(&commit.message).lines() {
                println!("{rest}    {line}");
            }
            println!("{rest}");
        }
        if options.patch || options.stat {
            crate::diff::print_commit(&repo, *oid, options.stat, color)?;
        }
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
    message: Option<&str>,
    offline: bool,
    verify: bool,
    amend: bool,
) -> Result<()> {
    if amend {
        bail!("--amend is not supported in a workspace; commit from the repository root");
    }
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
    let config = crate::config::Config::load(Some(repo.root()))?;
    let message =
        crate::config::resolve_message(message, "", &crate::hooks::message_path(&repo), &config)?;
    let message = crate::hooks::commit_msg(
        &hooks,
        &root,
        &message,
        &crate::hooks::message_path(&repo),
        &env,
        verify,
    )?;

    if verify {
        let base = if parent == Oid::ZERO {
            None
        } else {
            Some(tree_of(&repo, parent)?)
        };
        let actor = actor();
        let found = crate::owners::evaluate_trees(
            &repo,
            base,
            tree,
            &crate::owners::Subjects {
                actor: &actor,
                approvers: &[],
                authors: &[],
            },
        )?;
        crate::owners::refuse_forbidden(&found, "commit")?;
    }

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
            ready[at].approver = Some(crate::actor());
        }
        None => ready.push(Ready {
            commit: tip,
            branch: branch.clone(),
            blocked: false,
            approver: Some(crate::actor()),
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

    // The policy gate runs before anything is written, on what the branch
    // brings: `base..theirs`. A fast-forward introduces exactly that, so it is
    // judged too, and `--force` stays about conflicts, never about policy.
    let approvers = approvers_for(repo, theirs)?;
    let authors = authors_of(repo, base, theirs)?;
    let actor = actor();
    let found = crate::owners::evaluate_trees(
        repo,
        Some(tree_of(repo, base)?),
        tree_of(repo, theirs)?,
        &crate::owners::Subjects {
            actor: &actor,
            approvers: &approvers,
            authors: &authors,
        },
    )?;
    crate::owners::refuse_all(&found, "integrate")?;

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

/// The actors that wrote the commits `base..tip` brings.
///
/// The subject is the log actor of the entry that sealed the commit, which is the
/// same string the policy matches everywhere else — not the Git `author` name and
/// email, which is a different identity. A commit with no sealing entry (imported
/// by the Git bridge, or an entry the log no longer holds) has no author here, and
/// an unknown author disqualifies nobody.
pub(crate) fn authors_of(repo: &Repo, base: Oid, tip: Oid) -> Result<Vec<String>> {
    let mut wanted: Vec<Oid> = Vec::new();
    let mut seen: std::collections::HashSet<Oid> = std::collections::HashSet::new();
    let mut stack = vec![tip];
    while let Some(oid) = stack.pop() {
        if oid == base || !seen.insert(oid) {
            continue;
        }
        let Object::Commit(commit) = repo.read_object(oid)? else {
            continue;
        };
        wanted.push(oid);
        stack.extend(commit.parents.iter().copied());
    }
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let log = Log::open(repo.log_dir())?;
    let mut authors: Vec<String> = Vec::new();
    for entry in log.entries() {
        for operation in &entry.operations {
            if let Operation::ChangeSealed { commit, .. } = operation
                && wanted.contains(commit)
                && !authors.contains(&entry.actor)
            {
                authors.push(entry.actor.clone());
            }
        }
    }
    Ok(authors)
}

/// The actors `.etymon/ready` recorded as approving this exact commit.
///
/// The commit is what matters, not the branch: a branch that moved after it was
/// approved carries a different commit, and that approval was about the old one.
fn approvers_for(repo: &Repo, commit: Oid) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for entry in repo.read_ready()? {
        if entry.commit == commit
            && let Some(approver) = entry.approver
        {
            out.push(approver);
        }
    }
    Ok(out)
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
    let ignore = repo.ignore()?;
    let (changes, _scan) =
        diff_reusing_with(repo.root(), base_tree, repo.objects(), &known, &ignore)?;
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
        TextMerge::Conflicted(ranges) => {
            match crate::merge::settled_by_noise(path, &base_bytes, &ours_bytes, &theirs_bytes) {
                Some(settled) => Refined::Merged(store.write_blob(&settled)?, mode),
                None => Refined::Lines(ranges),
            }
        }
        TextMerge::Binary => Refined::Binary,
    })
}

fn current_head(repo: &Repo, log: &Log) -> Result<Oid> {
    Head::read_or_default(&repo.head_path())?
        .resolve(log)
        .ok_or_else(|| anyhow!("HEAD does not point at a commit"))
}

fn move_current(repo: &Repo, old: Oid, new: Oid) -> Result<()> {
    match Head::read_or_default(&repo.head_path())? {
        Head::Symbolic(name) => crate::switch::move_ref(repo, &name, old, new),
        Head::Detached(_) => Head::Detached(new)
            .write(&repo.head_path())
            .map_err(Into::into),
    }
}

fn sync_after_move(repo: &Repo, old: Oid, new: Oid) -> Result<()> {
    sync_tree(
        tree_of(repo, new)?,
        tree_of(repo, old)?,
        repo.root(),
        repo.objects(),
    )?;
    Ok(())
}

fn require_clean(repo: &Repo, head: Oid) -> Result<()> {
    let changes = etymon_repo::worktree::diff_with(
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

fn apply_commit(repo: &Repo, source: Oid, onto: Oid, reverse: bool) -> Result<Oid> {
    let Object::Commit(commit) = repo.read_object(source)? else {
        bail!("{source} is not a commit");
    };
    let parent = commit.parents.first().copied();
    let parent_tree = match parent {
        Some(parent) => Some(tree_of(repo, parent)?),
        None => None,
    };
    let source_tree = commit.tree;
    let ours_tree = tree_of(repo, onto)?;
    let (base_tree, theirs_tree) = if reverse {
        (Some(source_tree), parent_tree)
    } else {
        (parent_tree, Some(source_tree))
    };
    let base = match base_tree {
        Some(tree) => flatten(tree, repo.objects())?,
        None => BTreeMap::new(),
    };
    let ours = flatten(ours_tree, repo.objects())?;
    let theirs = match theirs_tree {
        Some(tree) => flatten(tree, repo.objects())?,
        None => BTreeMap::new(),
    };
    let merged = merge(&base, &ours, &theirs);
    if !merged.is_clean() {
        let paths: Vec<String> = merged
            .conflicts
            .iter()
            .take(5)
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect();
        bail!(
            "conflict in {}{}; resolve it by hand",
            paths.join(", "),
            if merged.conflicts.len() > paths.len() {
                ", ..."
            } else {
                ""
            }
        );
    }
    let mut changes = PathChanges::new();
    for (path, (oid, mode)) in &merged.files {
        if ours.get(path) != Some(&(*oid, *mode)) {
            changes.insert(
                path.clone(),
                Change::Put {
                    oid: *oid,
                    mode: *mode,
                },
            );
        }
    }
    for path in ours.keys() {
        if !merged.files.contains_key(path) {
            changes.insert(path.clone(), Change::Delete);
        }
    }
    let tree = fold(Some(ours_tree), &changes, repo.objects())?;
    let committer = identity_from_env()?;
    let author = if reverse {
        committer.clone()
    } else {
        commit.author.clone()
    };
    let message = if reverse {
        let subject = String::from_utf8_lossy(&commit.message)
            .lines()
            .next()
            .unwrap_or("")
            .to_string();
        format!("Revert \"{subject}\"\n\nThis reverts commit {source}.\n")
    } else {
        String::from_utf8_lossy(&commit.message).into_owned()
    };
    Ok(create_commit(
        repo,
        tree,
        &[onto],
        &author,
        &committer,
        message.as_bytes(),
        Vec::new(),
    )?)
}

/// Applies one commit on top of HEAD.
pub fn cherry_pick(reference: &str) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let head = current_head(&repo, &log)?;
    require_clean(&repo, head)?;
    let source = crate::semantic::resolve(&repo, reference)?;
    let new = apply_commit(&repo, source, head, false)?;
    move_current(&repo, head, new)?;
    sync_after_move(&repo, head, new)?;
    println!("{new}");
    Ok(())
}

/// Creates a commit that undoes one commit.
pub fn revert(reference: &str) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let head = current_head(&repo, &log)?;
    require_clean(&repo, head)?;
    let source = crate::semantic::resolve(&repo, reference)?;
    let new = apply_commit(&repo, source, head, true)?;
    move_current(&repo, head, new)?;
    sync_after_move(&repo, head, new)?;
    println!("{new}");
    Ok(())
}

/// Replays the current branch's first-parent commits onto `upstream`.
pub fn rebase(upstream: &str) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let head = current_head(&repo, &log)?;
    require_clean(&repo, head)?;
    let upstream = crate::semantic::resolve(&repo, upstream)?;
    let base = merge_base(&repo, head, upstream)?
        .ok_or_else(|| anyhow!("{head} and {upstream} have no common ancestor"))?;
    let mut chain = Vec::new();
    let mut cursor = head;
    while cursor != base {
        let Object::Commit(commit) = repo.read_object(cursor)? else {
            bail!("{cursor} is not a commit");
        };
        chain.push(cursor);
        cursor = commit
            .parents
            .first()
            .copied()
            .ok_or_else(|| anyhow!("{cursor} has no first parent"))?;
    }
    chain.reverse();
    let mut current = upstream;
    for commit in chain {
        current = apply_commit(&repo, commit, current, false)?;
    }
    move_current(&repo, head, current)?;
    sync_after_move(&repo, head, current)?;
    println!("rebased onto {upstream}");
    Ok(())
}
