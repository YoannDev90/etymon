//! Integrity checking for the object store, the log's refs and its changes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_log::Log;
use etymon_refs::{Head, MAIN};
use etymon_repo::Repo;
use serde_json::json;
use unicode_normalization::UnicodeNormalization;

use crate::discover;
use crate::json;

/// The object graph, numbered so that an edge costs four bytes instead of a
/// thirty-two byte name.
///
/// fsck used to keep every decoded object: on `git/git` that is 4.25 GB of
/// payload and more than 10 GiB of peak, and it died there. Keeping the edges as
/// oids is not enough either — that history holds some sixty million tree entries,
/// which is two gigabytes of names. Numbering the objects and storing the
/// adjacency as `u32` puts the same walk in a few hundred megabytes.
struct Graph {
    index: BTreeMap<Oid, u32>,
    oids: Vec<Oid>,
    kinds: Vec<ObjectType>,
    /// Children of node `i` are `targets[offsets[i]..offsets[i + 1]]`.
    offsets: Vec<u32>,
    targets: Vec<u32>,
}

impl Graph {
    fn kind_of(&self, oid: Oid) -> Option<ObjectType> {
        self.index
            .get(&oid)
            .map(|index| self.kinds[*index as usize])
    }

    fn children(&self, node: usize) -> &[u32] {
        &self.targets[self.offsets[node] as usize..self.offsets[node + 1] as usize]
    }
}

struct FsckReport {
    checked: usize,
    reachable: usize,
    dangling: Vec<Oid>,
    dangling_total: usize,
    truncated: bool,
    errors: Vec<String>,
    warnings: Vec<String>,
}

/// Checks every object, ref and change, and reports objects no root reaches.
pub fn run(limit: usize, audit_key: &[PathBuf], recursive: bool, json_output: bool) -> Result<()> {
    let repo = discover()?;
    if !recursive {
        return run_in(&repo, limit, audit_key, json_output);
    }
    let mut reports = Vec::new();
    collect_fsck_reports(&repo, ".", limit, audit_key, &mut reports)?;
    if json_output {
        let mut checked = 0;
        let mut reachable = 0;
        let mut dangling_total = 0;
        let mut errors = Vec::new();
        let mut warnings = 0;
        let repositories: Vec<_> = reports
            .iter()
            .map(|(label, report)| {
                checked += report.checked;
                reachable += report.reachable;
                dangling_total += report.dangling_total;
                errors.extend(
                    report
                        .errors
                        .iter()
                        .map(|error| format!("{label}: {error}")),
                );
                warnings += report.warnings.len();
                json!({
                    "repository": label,
                    "checked": report.checked,
                    "reachable": report.reachable,
                    "dangling": report.dangling.iter().map(|oid| oid.to_hex()).collect::<Vec<_>>(),
                    "dangling_total": report.dangling_total,
                    "truncated": report.truncated,
                    "errors": report.errors,
                    "warnings": report.warnings,
                })
            })
            .collect();
        json::emit(&json::envelope(
            "fsck",
            errors.is_empty(),
            json!({
                "checked": checked,
                "reachable": reachable,
                "dangling_total": dangling_total,
                "repositories": repositories,
                "errors": errors,
                "warnings": warnings,
            }),
        ))?;
        if !errors.is_empty() {
            return Err(json::reported());
        }
        return Ok(());
    }
    let mut failed = false;
    for (label, report) in &reports {
        println!("repository {label}");
        if emit(report, false, false).is_err() {
            failed = true;
        }
    }
    if failed {
        bail!("fsck failed");
    }
    Ok(())
}

/// Runs the same check against an already opened repository.
pub fn run_in(repo: &Repo, limit: usize, audit_key: &[PathBuf], json_output: bool) -> Result<()> {
    let report = inspect(repo, limit, audit_key)?;
    emit(&report, json_output, false)
}

/// Runs the check without reporting success, for a caller that only needs to
/// know whether the repository is intact.
pub fn verify_in(repo: &Repo, limit: usize) -> Result<()> {
    let report = inspect(repo, limit, &[])?;
    if !report.errors.is_empty() {
        bail!("{} problem(s) found", report.errors.len());
    }
    Ok(())
}

fn collect_fsck_reports(
    repo: &Repo,
    label: &str,
    limit: usize,
    audit_key: &[PathBuf],
    reports: &mut Vec<(String, FsckReport)>,
) -> Result<()> {
    reports.push((label.to_string(), inspect(repo, limit, audit_key)?));
    let root = Repo::metadata_dir(repo.root()).join("submodules");
    if !root.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(&root).with_context(|| format!("read {}", root.display()))? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_dir() || !path.join(".etymon").join("repo").is_file() {
            continue;
        }
        let child = Repo::open(&path)?;
        let child_label = format!("{label}/submodules/{}", entry.file_name().to_string_lossy());
        collect_fsck_reports(&child, &child_label, limit, audit_key, reports)?;
    }
    Ok(())
}

fn emit(report: &FsckReport, json_output: bool, quiet: bool) -> Result<()> {
    let shown = report.dangling.len();
    if json_output {
        let dangling: Vec<String> = report
            .dangling
            .iter()
            .take(shown)
            .map(|oid| oid.to_hex())
            .collect();
        let output = json::envelope(
            "fsck",
            report.errors.is_empty(),
            json!({
                "checked": report.checked,
                "reachable": report.reachable,
                "dangling": dangling,
                "dangling_total": report.dangling_total,
                "truncated": report.truncated,
                "errors": report.errors,
                "warnings": report.warnings,
            }),
        );
        if !quiet {
            json::emit(&output)?;
        }
        if !report.errors.is_empty() {
            return Err(json::reported());
        }
        return Ok(());
    }
    if report.errors.is_empty() {
        if !quiet {
            for warning in &report.warnings {
                println!("warning: {warning}");
            }
            for oid in report.dangling.iter().take(shown) {
                println!("dangling {oid}");
            }
            if report.truncated {
                println!(
                    "... {} more dangling object(s)",
                    report.dangling_total - report.dangling.len()
                );
            }
            println!(
                "checked {} object(s): {} reachable, {} unreachable",
                report.checked, report.reachable, report.dangling_total
            );
        }
        return Ok(());
    }
    for error in &report.errors {
        eprintln!("fsck: {error}");
    }
    bail!("{} problem(s) found", report.errors.len());
}

fn inspect(repo: &Repo, limit: usize, audit_key: &[PathBuf]) -> Result<FsckReport> {
    let log = Log::open(repo.log_dir())?;
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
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
    if let Err(error) = repo.objects().verify_bundles() {
        errors.push(format!("bundle index: {error}"));
    }
    let graph = load_graph(repo, &mut warnings, &mut errors)?;

    let mut roots = BTreeSet::new();
    for (name, oid) in &log.state().refs {
        let expected = name
            .starts_with("refs/heads/")
            .then_some(ObjectType::Commit);
        if check_target(
            &graph,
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
                    &graph,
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
                &graph,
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
            &graph,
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
                &graph,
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
                &graph,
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

    let mut reached = vec![false; graph.oids.len()];
    let mut queue: VecDeque<u32> = VecDeque::new();
    for oid in roots {
        if let Some(index) = graph.index.get(&oid)
            && !reached[*index as usize]
        {
            reached[*index as usize] = true;
            queue.push_back(*index);
        }
    }
    while let Some(node) = queue.pop_front() {
        for child in graph.children(node as usize) {
            if !reached[*child as usize] {
                reached[*child as usize] = true;
                queue.push_back(*child);
            }
        }
    }

    let unreachable: Vec<Oid> = graph
        .oids
        .iter()
        .enumerate()
        .filter(|(index, _)| !reached[*index])
        .map(|(_, oid)| *oid)
        .collect();

    let shown = if limit == 0 {
        unreachable.len()
    } else {
        unreachable.len().min(limit)
    };
    let truncated = shown < unreachable.len();

    let dangling_total = unreachable.len();
    Ok(FsckReport {
        checked: graph.oids.len(),
        reachable: reached.iter().filter(|seen| **seen).count(),
        dangling: unreachable.into_iter().take(shown).collect(),
        dangling_total,
        truncated,
        errors,
        warnings,
    })
}

/// Reports two names of one tree that a case-insensitive or normalising filesystem
/// would merge: `Foo.rs` and `foo.rs`, or the same name in NFC and NFD.
///
/// A warning, not an error: the object is valid, the checkout may not be.
fn collisions(oid: Oid, tree: &etymon_core::tree::Tree, warnings: &mut Vec<String>) {
    let mut seen: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for entry in tree.entries() {
        let name = String::from_utf8_lossy(&entry.name);
        let key = name.nfkc().collect::<String>().to_lowercase();
        match seen.get(&key) {
            Some(first) if first != &entry.name => warnings.push(format!(
                "path-collision in tree {oid}: {:?} and {:?} differ only by case or Unicode form",
                String::from_utf8_lossy(first),
                name
            )),
            Some(_) => {}
            None => {
                seen.insert(key, entry.name.clone());
            }
        }
    }
}

/// Reads the store twice into a numbered graph: kinds first, then edges.
///
/// The payloads never outlive one object, and neither do the names: a reference
/// is checked in the second pass, while the object that makes it is decoded, so
/// the message keeps the tree entry name without the graph storing sixty million
/// of them.
fn load_graph(repo: &Repo, warnings: &mut Vec<String>, errors: &mut Vec<String>) -> Result<Graph> {
    let root = repo.objects().root();
    let mut graph = Graph {
        index: BTreeMap::new(),
        oids: Vec::new(),
        kinds: Vec::new(),
        offsets: vec![0],
        targets: Vec::new(),
    };
    if !root.exists() {
        return Ok(graph);
    }
    check_store_layout(root, errors)?;

    let oids = repo.objects().oids()?;
    graph.oids.reserve(oids.len());
    graph.kinds.reserve(oids.len());
    for oid in &oids {
        let (kind, payload) = match repo.objects().read_raw(*oid) {
            Ok(read) => read,
            Err(error) => {
                errors.push(format!("{oid} cannot be read: {error}"));
                continue;
            }
        };
        let object = match Object::decode(kind, &payload) {
            Ok(object) => object,
            Err(error) => {
                errors.push(format!("{oid} does not decode: {error}"));
                continue;
            }
        };
        match object.encode_payload() {
            Ok(canonical) if canonical == payload => {}
            Ok(_) => {
                errors.push(format!("{oid} is not canonical"));
                continue;
            }
            Err(error) => {
                errors.push(format!("{oid} cannot be re-encoded: {error}"));
                continue;
            }
        }
        if let Object::Tree(tree) = &object {
            collisions(*oid, tree, warnings);
        }
        let index = u32::try_from(graph.oids.len())
            .map_err(|_| anyhow!("the store holds more than 4 billion objects"))?;
        graph.index.insert(*oid, index);
        graph.oids.push(*oid);
        graph.kinds.push(object.kind());
    }

    graph.offsets.reserve(graph.oids.len() + 1);
    for oid in &graph.oids {
        let (kind, payload) = match repo.objects().read_raw(*oid) {
            Ok(read) => read,
            Err(_) => {
                // Reported in the first pass.
                graph.offsets.push(offset_of(&graph)?);
                continue;
            }
        };
        let Ok(object) = Object::decode(kind, &payload) else {
            graph.offsets.push(offset_of(&graph)?);
            continue;
        };
        let mut edges: Vec<u32> = Vec::new();
        match &object {
            Object::Blob(_) => {
                for chunk in repo
                    .objects()
                    .chunk_oids(*oid)
                    .with_context(|| format!("read chunks of {oid}"))?
                {
                    edges.push(graph.index.get(&chunk).copied().unwrap_or(0));
                }
            }
            Object::Tree(tree) => {
                for entry in tree.entries() {
                    if entry.mode == EntryMode::Gitlink {
                        continue;
                    }
                    let expected = if entry.mode == EntryMode::Tree {
                        ObjectType::Tree
                    } else {
                        ObjectType::Blob
                    };
                    check_reference(
                        &graph,
                        *oid,
                        What::TreeEntry(&entry.name),
                        entry.oid,
                        Some(expected),
                        errors,
                    );
                    edges.push(graph.index.get(&entry.oid).copied().unwrap_or(0));
                }
            }
            Object::Commit(commit) => {
                check_reference(
                    &graph,
                    *oid,
                    What::Text("commit tree"),
                    commit.tree,
                    Some(ObjectType::Tree),
                    errors,
                );
                edges.push(graph.index.get(&commit.tree).copied().unwrap_or(0));
                for parent in &commit.parents {
                    check_reference(
                        &graph,
                        *oid,
                        What::Text("commit parent"),
                        *parent,
                        Some(ObjectType::Commit),
                        errors,
                    );
                    edges.push(graph.index.get(parent).copied().unwrap_or(0));
                }
            }
            Object::Tag(tag) => {
                check_reference(
                    &graph,
                    *oid,
                    What::Text("tag target"),
                    tag.object,
                    Some(tag.target_type),
                    errors,
                );
                edges.push(graph.index.get(&tag.object).copied().unwrap_or(0));
            }
        }
        graph.targets.extend_from_slice(&edges);
        graph.offsets.push(offset_of(&graph)?);
    }
    Ok(graph)
}

/// Where the next node's children start.
fn offset_of(graph: &Graph) -> Result<u32> {
    u32::try_from(graph.targets.len())
        .map_err(|_| anyhow!("the store holds more than 4 billion references"))
}

/// Refuses a store directory that holds anything an object store may not hold.
fn check_store_layout(root: &Path, errors: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(root).with_context(|| format!("read {}", root.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy().to_string();
        if name == "bundles" {
            for bundle in fs::read_dir(entry.path())? {
                let bundle = bundle?;
                let file = bundle.file_name();
                let file = file.to_string_lossy().to_string();
                if !(file.ends_with(".bundle") || file.ends_with(".idx")) {
                    errors.push(format!(
                        "unexpected bundle file {}",
                        bundle.path().display()
                    ));
                }
            }
            continue;
        }
        if name.len() != 2 || !name.bytes().all(is_lower_hex) {
            errors.push(format!("unexpected object directory {name:?}"));
            continue;
        }
        if !entry.file_type()?.is_dir() {
            errors.push(format!("unexpected object path {}", entry.path().display()));
            continue;
        }
        for object in fs::read_dir(entry.path())? {
            let object = object?;
            let file = object.file_name();
            let file = file.to_string_lossy();
            if file.len() != 62 || !file.bytes().all(is_lower_hex) {
                errors.push(format!(
                    "unexpected object file {}",
                    object.path().display()
                ));
                continue;
            }
            if !object.file_type()?.is_file() {
                errors.push(format!(
                    "object {} is not a regular file",
                    object.path().display()
                ));
            }
        }
    }
    Ok(())
}

/// What a reference is, for the message a broken one prints.
enum What<'a> {
    TreeEntry(&'a [u8]),
    Text(&'static str),
}

impl What<'_> {
    fn describe(&self) -> String {
        match self {
            Self::TreeEntry(name) => format!("tree entry {name:?}"),
            Self::Text(text) => text.to_string(),
        }
    }
}

/// Checks one reference an object makes, naming the tree entry when it is one.
fn check_reference(
    graph: &Graph,
    owner: Oid,
    what: What<'_>,
    target: Oid,
    expected: Option<ObjectType>,
    errors: &mut Vec<String>,
) {
    match graph.kind_of(target) {
        None => errors.push(format!(
            "{} of {owner} points at missing object {target}",
            what.describe()
        )),
        Some(kind) => {
            if let Some(expected) = expected
                && kind != expected
            {
                errors.push(format!(
                    "{} of {owner} points at {target}, a {}, not a {expected:?}",
                    what.describe(),
                    kind.name()
                ));
            }
        }
    }
}

/// Checks that `target` exists and, when `expected` is given, has that kind.
///
/// Returns true when the object exists. A ref that may name any object passes
/// `None`; a branch ref passes `Some(ObjectType::Commit)`.
fn check_target(
    graph: &Graph,
    owner: Oid,
    what: &str,
    target: Oid,
    expected: Option<ObjectType>,
    errors: &mut Vec<String>,
) -> bool {
    let Some(kind) = graph.kind_of(target) else {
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
        && kind != expected
    {
        if owner == Oid::ZERO {
            errors.push(format!(
                "{what} points at {target}, a {}, not a {expected:?}",
                kind.name()
            ));
        } else {
            errors.push(format!(
                "{what} of {owner} points at {target}, a {}, not a {expected:?}",
                kind.name()
            ));
        }
    }
    true
}

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}
