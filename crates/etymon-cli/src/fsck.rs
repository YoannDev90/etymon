//! Integrity checking for the object store, the log's refs and its changes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_log::Log;
use etymon_refs::{Head, MAIN};
use etymon_repo::Repo;
use serde_json::json;

use crate::discover;
use crate::json;

/// Checks every object, ref and change, and reports objects no root reaches.
pub fn run(limit: usize, audit_key: &[PathBuf], json_output: bool) -> Result<()> {
    let repo = discover()?;
    run_in(&repo, limit, audit_key, json_output)
}

/// Runs the same check against an already opened repository.
pub fn run_in(repo: &Repo, limit: usize, audit_key: &[PathBuf], json_output: bool) -> Result<()> {
    check(repo, limit, audit_key, json_output, false)
}

/// Runs the check without reporting success, for a caller that only needs to
/// know whether the repository is intact.
pub fn verify_in(repo: &Repo, limit: usize) -> Result<()> {
    check(repo, limit, &[], false, true)
}

fn check(
    repo: &Repo,
    limit: usize,
    audit_key: &[PathBuf],
    json_output: bool,
    quiet: bool,
) -> Result<()> {
    let log = Log::open(repo.log_dir())?;
    let mut errors = Vec::new();
    if !audit_key.is_empty() {
        let mut trusted = Vec::with_capacity(audit_key.len());
        for path in audit_key {
            trusted.push(
                etymon_audit::read_public_key(path)
                    .with_context(|| format!("read audit key {}", path.display()))?,
            );
        }
        match etymon_audit::verify(&log, &trusted) {
            Ok(report) if report.checkpoints == 0 && report.errors.is_empty() => {
                errors.push("audit: no checkpoints in the retained log".to_string());
            }
            Ok(report) => errors.extend(report.errors),
            Err(error) => errors.push(format!("audit: {error}")),
        }
    }
    let objects = load_objects(repo, &mut errors)?;

    let mut edges = BTreeMap::new();
    for (oid, object) in &objects {
        match object {
            Object::Blob(_) => {
                let chunks = repo
                    .objects()
                    .chunk_oids(*oid)
                    .with_context(|| format!("read chunks of {oid}"))?;
                if !chunks.is_empty() {
                    edges.entry(*oid).or_insert_with(Vec::new).extend(chunks);
                }
            }
            Object::Tree(tree) => {
                for entry in tree.entries() {
                    let expected = if entry.mode == EntryMode::Tree {
                        ObjectType::Tree
                    } else {
                        ObjectType::Blob
                    };
                    check_target(
                        &objects,
                        *oid,
                        &format!("tree entry {:?}", entry.name),
                        entry.oid,
                        Some(expected),
                        &mut errors,
                    );
                    edges.entry(*oid).or_insert_with(Vec::new).push(entry.oid);
                }
            }
            Object::Commit(commit) => {
                check_target(
                    &objects,
                    *oid,
                    "commit tree",
                    commit.tree,
                    Some(ObjectType::Tree),
                    &mut errors,
                );
                edges.entry(*oid).or_insert_with(Vec::new).push(commit.tree);
                for parent in &commit.parents {
                    check_target(
                        &objects,
                        *oid,
                        "commit parent",
                        *parent,
                        Some(ObjectType::Commit),
                        &mut errors,
                    );
                    edges.entry(*oid).or_insert_with(Vec::new).push(*parent);
                }
            }
            Object::Tag(tag) => {
                check_target(
                    &objects,
                    *oid,
                    "tag target",
                    tag.object,
                    Some(tag.target_type),
                    &mut errors,
                );
                edges.entry(*oid).or_insert_with(Vec::new).push(tag.object);
            }
        }
    }

    let mut roots = BTreeSet::new();
    for (name, oid) in &log.state().refs {
        let expected = name
            .starts_with("refs/heads/")
            .then_some(ObjectType::Commit);
        if check_target(
            &objects,
            Oid::ZERO,
            &format!("ref {name}"),
            *oid,
            expected,
            &mut errors,
        ) {
            roots.insert(*oid);
        }
    }

    match Head::read_or_default(&repo.head_path())? {
        Head::Symbolic(name) => match log.state().refs.get(&name) {
            Some(oid) => {
                if check_target(
                    &objects,
                    Oid::ZERO,
                    &format!("HEAD ({name})"),
                    *oid,
                    Some(ObjectType::Commit),
                    &mut errors,
                ) {
                    roots.insert(*oid);
                }
            }
            None if name == MAIN => {}
            None => errors.push(format!("HEAD points at missing ref {name}")),
        },
        Head::Detached(oid) => {
            if check_target(
                &objects,
                Oid::ZERO,
                "HEAD",
                oid,
                Some(ObjectType::Commit),
                &mut errors,
            ) {
                roots.insert(oid);
            }
        }
    }

    for ready in repo.read_ready()? {
        if check_target(
            &objects,
            Oid::ZERO,
            &format!("ready branch {}", ready.branch),
            ready.commit,
            Some(ObjectType::Commit),
            &mut errors,
        ) {
            roots.insert(ready.commit);
        }
    }

    for (change, state) in &log.state().changes {
        if state.base != Oid::ZERO
            && check_target(
                &objects,
                Oid::ZERO,
                &format!("change {change} base"),
                state.base,
                Some(ObjectType::Commit),
                &mut errors,
            )
        {
            roots.insert(state.base);
        }
        if let Some(commit) = state.sealed
            && check_target(
                &objects,
                Oid::ZERO,
                &format!("change {change} sealed commit"),
                commit,
                Some(ObjectType::Commit),
                &mut errors,
            )
        {
            roots.insert(commit);
        }
    }

    // Collection keeps roots fsck's ref/change walk does not name: old reflog
    // values, workspace overlays and the offline outbox. Use the same policy so
    // the dangling list and `etymon gc` agree.
    roots.extend(etymon_gc::roots(repo, &log)?);

    let mut reachable = BTreeSet::new();
    let mut queue: VecDeque<Oid> = roots.into_iter().collect();
    while let Some(oid) = queue.pop_front() {
        if !objects.contains_key(&oid) || !reachable.insert(oid) {
            continue;
        }
        if let Some(next) = edges.get(&oid) {
            queue.extend(next.iter().copied());
        }
    }

    let unreachable: Vec<Oid> = objects
        .keys()
        .filter(|oid| !reachable.contains(oid))
        .copied()
        .collect();

    let shown = if limit == 0 {
        unreachable.len()
    } else {
        unreachable.len().min(limit)
    };
    let truncated = shown < unreachable.len();

    if json_output {
        let dangling: Vec<String> = unreachable
            .iter()
            .take(shown)
            .map(|oid| oid.to_hex())
            .collect();
        let report = json::envelope(
            "fsck",
            errors.is_empty(),
            json!({
                "checked": objects.len(),
                "reachable": reachable.len(),
                "dangling": dangling,
                "dangling_total": unreachable.len(),
                "truncated": truncated,
                "errors": errors,
            }),
        );
        if !quiet {
            json::emit(&report)?;
        }
        if !errors.is_empty() {
            return Err(json::reported());
        }
        return Ok(());
    }

    if errors.is_empty() {
        if !quiet {
            for oid in unreachable.iter().take(shown) {
                println!("dangling {oid}");
            }
            if truncated {
                println!("... {} more dangling object(s)", unreachable.len() - shown);
            }
            println!(
                "checked {} object(s): {} reachable, {} unreachable",
                objects.len(),
                reachable.len(),
                unreachable.len()
            );
        }
        return Ok(());
    }

    for error in &errors {
        eprintln!("fsck: {error}");
    }
    bail!("{} problem(s) found", errors.len());
}

/// Loads every loose object and checks that it decodes to its canonical bytes.
fn load_objects(repo: &Repo, errors: &mut Vec<String>) -> Result<BTreeMap<Oid, Object>> {
    let root = repo.objects().root();
    let mut objects = BTreeMap::new();
    if !root.exists() {
        return Ok(objects);
    }

    for fanout in fs::read_dir(root).with_context(|| format!("read {}", root.display()))? {
        let fanout = fanout?;
        let name = fanout.file_name();
        let name = name.to_string_lossy();
        if name.len() != 2 || !name.bytes().all(is_lower_hex) {
            errors.push(format!("unexpected object directory {name:?}"));
            continue;
        }
        let path = fanout.path();
        if !fanout.file_type()?.is_dir() {
            errors.push(format!("unexpected object path {}", path.display()));
            continue;
        }

        for entry in fs::read_dir(&path).with_context(|| format!("read {}", path.display()))? {
            let entry = entry?;
            let file = entry.file_name();
            let file = file.to_string_lossy();
            if file.len() != 62 || !file.bytes().all(is_lower_hex) {
                errors.push(format!("unexpected object file {}", entry.path().display()));
                continue;
            }
            if !entry.file_type()?.is_file() {
                errors.push(format!(
                    "object {} is not a regular file",
                    entry.path().display()
                ));
                continue;
            }
            let hex = format!("{name}{file}");
            let oid = Oid::from_hex(&hex)
                .with_context(|| format!("invalid object path {}", entry.path().display()))?;

            match repo.objects().read_raw(oid) {
                Ok((kind, payload)) => match Object::decode(kind, &payload) {
                    Ok(object) => match object.encode_payload() {
                        Ok(canonical) if canonical == payload => {
                            objects.insert(oid, object);
                        }
                        Ok(_) => errors.push(format!("{oid} is not canonical")),
                        Err(error) => errors.push(format!("{oid} cannot be re-encoded: {error}")),
                    },
                    Err(error) => errors.push(format!("{oid} does not decode: {error}")),
                },
                Err(error) => errors.push(format!("{oid} cannot be read: {error}")),
            }
        }
    }
    Ok(objects)
}

/// Checks that `target` exists and, when `expected` is given, has that kind.
///
/// Returns true when the object exists. A ref that may name any object passes
/// `None`; a branch ref passes `Some(ObjectType::Commit)`.
fn check_target(
    objects: &BTreeMap<Oid, Object>,
    owner: Oid,
    what: &str,
    target: Oid,
    expected: Option<ObjectType>,
    errors: &mut Vec<String>,
) -> bool {
    let Some(object) = objects.get(&target) else {
        if owner == Oid::ZERO {
            errors.push(format!("{what} points at missing object {target}"));
        } else {
            errors.push(format!(
                "{what} of {owner} points at missing object {target}"
            ));
        }
        return false;
    };
    if let Some(expected) = expected
        && object.kind() != expected
    {
        if owner == Oid::ZERO {
            errors.push(format!(
                "{what} points at {target}, a {}, not a {expected:?}",
                object.kind().name()
            ));
        } else {
            errors.push(format!(
                "{what} of {owner} points at {target}, a {}, not a {expected:?}",
                object.kind().name()
            ));
        }
    }
    true
}

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}
