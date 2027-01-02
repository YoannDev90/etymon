//! Object and tree plumbing.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use etymon_core::hash::hash_payload;
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_log::Log;
use etymon_repo::tree_builder::fold;
use etymon_repo::worktree::diff_with;
use etymon_repo::{FORMAT_VERSION, Repo};
use etymon_storage::atomic_write;
use serde_json::json;

use crate::json;
use crate::{discover, parse_oid};

pub fn init(path: &Path) -> Result<()> {
    Repo::init(path)?;
    println!(
        "Initialized empty etymon repository in {}",
        path.join(".etymon").display()
    );
    Ok(())
}

pub fn hash_object(stdin: bool, write: bool, path: Option<&Path>) -> Result<()> {
    let bytes = match (stdin, path) {
        (true, _) => {
            let mut buffer = Vec::new();
            io::stdin().read_to_end(&mut buffer)?;
            buffer
        }
        (false, Some(path)) => {
            fs::read(path).with_context(|| format!("cannot read {}", path.display()))?
        }
        (false, None) => bail!("give a file or --stdin"),
    };

    let oid = if write {
        let repo = discover()?;
        let _gc = repo.lock_gc_shared()?;
        repo.write_object(&Object::Blob(bytes))?
    } else {
        hash_payload(ObjectType::Blob, &bytes)
    };
    println!("{oid}");
    Ok(())
}

pub fn cat_file(raw: &str, type_only: bool, size: bool, pretty: bool) -> Result<()> {
    let oid = parse_oid(raw)?;
    let object = discover()?.read_object(oid)?;
    let payload = object.encode_payload()?;

    if type_only {
        println!("{}", object.kind().name());
    } else if size {
        println!("{}", payload.len());
    } else if pretty {
        match &object {
            Object::Tree(tree) => {
                for entry in tree.entries() {
                    println!(
                        "{:?} {} {}",
                        entry.mode,
                        entry.oid,
                        String::from_utf8_lossy(&entry.name)
                    );
                }
            }
            _ => io::stdout().write_all(&payload)?,
        }
    } else {
        bail!("choose one of -t, -s or -p");
    }
    Ok(())
}

pub fn write_tree(path: &Path) -> Result<()> {
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
    let root = path.canonicalize()?;
    let changes = diff_with(&root, None, repo.objects(), &repo.ignore()?)?;
    let oid = fold(None, &changes, repo.objects())?;
    println!("{oid}");
    Ok(())
}

pub fn commit_tree(raw_tree: &str, raw_parents: &[String], message: &str) -> Result<()> {
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
    let tree = parse_oid(raw_tree)?;
    let parents = raw_parents
        .iter()
        .map(|parent| parse_oid(parent))
        .collect::<Result<Vec<Oid>>>()?;
    let identity = crate::identity_from_env()?;

    let oid = etymon_repo::create_commit(
        &repo,
        tree,
        &parents,
        &identity,
        &identity,
        message.as_bytes(),
        Vec::new(),
    )?;
    println!("{oid}");
    Ok(())
}

/// Inspects, trains or prunes the dictionary used by the object store.
pub fn dictionary(
    train: bool,
    size: usize,
    apply: bool,
    prune: bool,
    json_output: bool,
) -> Result<()> {
    let mut repo = discover()?;
    if (train || apply || prune) && repo.header().format < 3 {
        bail!("dictionaries require repository format 3");
    }
    if size == 0 && train {
        bail!("dictionary size must be greater than zero");
    }

    let mut trained: Option<(u32, usize, PathBuf)> = None;
    if train {
        {
            let _gc = repo.lock_gc_shared()?;
            let (id, dictionary) = repo.objects().train_dictionary(size)?;
            let directory = repo.objects().dictionary_dir();
            fs::create_dir_all(&directory)
                .with_context(|| format!("cannot create {}", directory.display()))?;
            let path = directory.join(format!("{id:08x}.dict"));
            atomic_write(&path, &dictionary)?;
            atomic_write(&directory.join("current"), format!("{id:08x}\n").as_bytes())?;
            trained = Some((id, dictionary.len(), path));
        }
        // Reopen the object database so the new current dictionary is visible
        // to a following --apply or --prune in this process.
        repo.set_format(3)?;
    }

    let applied = if apply {
        Some(repack_repo(&mut repo, false, false, false, false, true)?)
    } else {
        None
    };
    let pruned = if prune {
        Some(prune_dictionaries(&repo)?)
    } else {
        None
    };
    if pruned.is_some() {
        // Drop the removed dictionaries from the in-memory map so the report
        // lists what is on disk now.
        repo.set_format(3)?;
    }

    let current = current_dictionary_id(&repo);
    let dictionaries: Vec<_> = {
        let mut entries: Vec<_> = repo
            .objects()
            .dictionaries()
            .iter()
            .map(|(id, dictionary)| json!({"id": format!("{id:08x}"), "bytes": dictionary.len()}))
            .collect();
        entries.sort_by_key(|entry| entry["id"].as_str().unwrap_or_default().to_string());
        entries
    };

    if json_output {
        let applied_json = applied.as_ref().map(RepackReport::json);
        let pruned_json = pruned.as_ref().map(|(removed, kept)| {
            json!({
                "removed": removed.iter().map(|id| format!("{id:08x}")).collect::<Vec<_>>(),
                "kept": kept.iter().map(|id| format!("{id:08x}")).collect::<Vec<_>>(),
            })
        });
        let trained_json = trained.as_ref().map(|(id, bytes, path)| {
            json!({
                "id": format!("{id:08x}"),
                "bytes": bytes,
                "path": path.display().to_string(),
            })
        });
        json::emit(&json::value(
            "dictionary",
            json!({
                "current": current.map(|id| format!("{id:08x}")),
                "dictionaries": dictionaries,
                "trained": trained_json,
                "applied": applied_json,
                "pruned": pruned_json,
            }),
        ))?;
        return Ok(());
    }

    if let Some((id, bytes, path)) = trained {
        println!("trained {} ({id:08x}, {bytes} bytes)", path.display());
    }
    if let Some(report) = &applied {
        print_repack(report);
    }
    if let Some((removed, _)) = &pruned {
        if removed.is_empty() {
            println!("no unused dictionary to prune");
        } else {
            println!("pruned {} dictionary(ies)", removed.len());
        }
    }
    if !train && !apply && !prune {
        match repo.objects().dictionary() {
            Some(dictionary) => println!("current dictionary: {} bytes", dictionary.len()),
            None => println!("no current dictionary"),
        }
        for (id, dictionary) in repo.objects().dictionaries() {
            println!("{id:08x} {} bytes", dictionary.len());
        }
    }
    Ok(())
}

/// Rewrites every object with the current format, compression and dictionary.
/// Rewrites every object with the current settings.
///
/// `bundle` folds the objects into bundles — a handful of files with an index
/// each instead of one file per object — and `delta` lets a version of a file be
/// stored as its difference from a similar version, which is where a real
/// history's size comes from.
pub fn repack_all(
    dry_run: bool,
    progress: bool,
    prune: bool,
    json_output: bool,
    bundle: bool,
    delta: bool,
) -> Result<()> {
    let mut repo = discover()?;
    let report = repack_repo(&mut repo, dry_run, progress, prune, bundle, delta)?;
    if json_output {
        json::emit(&json::value("repack", report.json()))?;
    } else {
        print_repack(&report);
    }
    Ok(())
}

#[derive(Debug)]
struct RepackReport {
    dry_run: bool,
    checked: usize,
    rewritten: usize,
    would_rewrite: usize,
    objects_before: usize,
    objects_after: Option<usize>,
    bytes_before: u64,
    bytes_after: Option<u64>,
    pruned: usize,
    would_prune: usize,
    bundles: usize,
    deltas: usize,
}

impl RepackReport {
    fn json(&self) -> serde_json::Value {
        json!({
            "dry_run": self.dry_run,
            "checked": self.checked,
            "rewritten": self.rewritten,
            "would_rewrite": self.would_rewrite,
            "objects_before": self.objects_before,
            "objects_after": self.objects_after,
            "bytes_before": self.bytes_before,
            "bytes_after": self.bytes_after,
            "pruned": self.pruned,
            "would_prune": self.would_prune,
            "bundles": self.bundles,
            "deltas": self.deltas,
        })
    }
}

fn print_repack(report: &RepackReport) {
    if report.dry_run {
        println!(
            "checked {} object(s): would rewrite {}; bytes before {}; would prune {}",
            report.checked, report.would_rewrite, report.bytes_before, report.would_prune
        );
        return;
    }
    if report.bundles > 0 || report.deltas > 0 {
        println!(
            "bundled {} object(s) into {} bundle(s), {} as deltas",
            report.objects_after.unwrap_or(0),
            report.bundles,
            report.deltas
        );
    }
    println!(
        "repacked {} of {} object(s); objects {} -> {}; bytes {} -> {}; pruned {}",
        report.rewritten,
        report.checked,
        report.objects_before,
        report
            .objects_after
            .map_or_else(|| "?".to_string(), |count| count.to_string()),
        report.bytes_before,
        report
            .bytes_after
            .map_or_else(|| "?".to_string(), |bytes| bytes.to_string()),
        report.pruned
    );
}

fn repack_repo(
    repo: &mut Repo,
    dry_run: bool,
    progress: bool,
    prune: bool,
    bundle: bool,
    delta: bool,
) -> Result<RepackReport> {
    if bundle {
        return bundle_repo(repo, dry_run, progress, prune, delta);
    }
    let _gc = repo.lock_gc_exclusive()?;
    let bytes_before = directory_bytes(repo.objects().root())?;
    let objects_before = repo.objects().oids()?;
    let preview = if dry_run && repo.header().format < FORMAT_VERSION {
        Some(etymon_odb::ObjectDb::open_with_options(
            repo.objects().root(),
            true,
            true,
        ))
    } else {
        None
    };
    if !dry_run && repo.header().format < FORMAT_VERSION {
        repo.set_format(FORMAT_VERSION)?;
    }
    let db = match &preview {
        Some(db) => db,
        None => repo.objects(),
    };
    let mut rewritten = 0;
    let mut would_rewrite = 0;
    let step = (objects_before.len() / 100).max(1);
    for (index, oid) in objects_before.iter().enumerate() {
        if dry_run {
            if db.would_repack(*oid)? {
                would_rewrite += 1;
            }
        } else if db.repack(*oid)? {
            rewritten += 1;
        }
        if progress && (index + 1) % step == 0 {
            eprintln!("repack: {}/{} object(s)", index + 1, objects_before.len());
        }
    }
    let (would_prune, pruned) = if prune {
        sweep_unreachable(repo, dry_run)?
    } else {
        (0, 0)
    };
    let objects_after = if dry_run {
        None
    } else {
        Some(repo.objects().oids()?.len())
    };
    let bytes_after = if dry_run {
        None
    } else {
        Some(directory_bytes(repo.objects().root())?)
    };
    Ok(RepackReport {
        dry_run,
        checked: objects_before.len(),
        rewritten,
        would_rewrite,
        objects_before: objects_before.len(),
        objects_after,
        bytes_before,
        bytes_after,
        pruned,
        would_prune,
        bundles: 0,
        deltas: 0,
    })
}

/// How large one bundle becomes before the next one starts.
const BUNDLE_LIMIT: u64 = 256 * 1024 * 1024;

/// The largest payload kept as a delta base.
///
/// A base's block table costs a hash per sixteen bytes, so a few megabytes is
/// where an attempt stops paying for itself — larger files are compressed
/// already and rarely rewritten piecemeal.
const MAX_BASE_BYTES: usize = 1024 * 1024;

/// How many bases a rewrite keeps in memory to try a delta against.
/// Below this, a delta header costs as much as the object.
const MIN_DELTA_BYTES: usize = 64;

/// How far back the sorted order is searched for a base.
const WINDOW: usize = 48;

/// How many bases one object is tried against.
const CANDIDATES: usize = 4;

/// How many objects one bucket of the global index keeps. The bucket is a power
/// of two wide, so its neighbours are already within the factor of four the
/// encoder pays for; a few entries per bucket is enough to find them.
const BUCKET: usize = 8;

/// How many links a delta chain may have. The reader refuses more than eight.
const MAX_DEPTH: usize = 7;

/// Rewrites every object into bundles, with deltas where they pay.
///
/// The rewrite reads the store in size order and keeps the last few payloads to
/// try as bases, which is the same shape Git's packer uses: a version of a file
/// is usually close in size to the version before it, so it is nearby in that
/// order. A base is only ever an object stored whole, so a delta is one link.
/// Maps each blob to the version of the same file it should be stored against.
///
/// Git sorts objects by path for the same reason: two versions of one file are
/// the best base for each other, and two objects of a similar size are not. The
/// base of a path is its largest version, so a file costs one whole copy plus
/// the difference of every other version.
fn delta_plan(repo: &Repo) -> Result<std::collections::HashMap<Oid, Vec<Oid>>> {
    let log = Log::open(repo.log_dir())?;
    let mut tips: Vec<Oid> = log.state().refs.values().copied().collect();
    tips.sort_unstable();
    tips.dedup();
    let mut versions: std::collections::HashMap<Vec<u8>, Vec<Oid>> =
        std::collections::HashMap::new();
    let mut seen: std::collections::HashSet<Oid> = std::collections::HashSet::new();
    let mut commits: std::collections::HashSet<Oid> = std::collections::HashSet::new();
    let mut parents: Vec<(Oid, Oid)> = Vec::new();
    let mut replaced_of: std::collections::HashMap<Oid, Oid> = std::collections::HashMap::new();
    // The type of every object the trees name. A path is not a type: a file
    // that becomes a directory gives one path a blob in one commit and a tree in
    // the next, and a delta may only lean on an object of its own type.
    let mut kinds: std::collections::HashMap<Oid, ObjectType> = std::collections::HashMap::new();
    let mut queue: std::collections::VecDeque<Oid> = tips.into_iter().collect();
    let mut path = Vec::new();
    while let Some(oid) = queue.pop_front() {
        if !seen.insert(oid) {
            continue;
        }
        let Object::Commit(commit) = repo.read_object(oid)? else {
            continue;
        };
        let parent = commit
            .parents
            .first()
            .and_then(|parent| match repo.read_object(*parent) {
                Ok(Object::Commit(commit)) => Some(commit.tree),
                _ => None,
            });
        let mut found = Vec::new();
        // The root tree itself is never an entry of a diff, but it changes with
        // every commit and is the best base for the next one.
        found.push((Vec::new(), commit.tree, parent));
        kinds.insert(commit.tree, ObjectType::Tree);
        if let Some(parent) = parent {
            kinds.insert(parent, ObjectType::Tree);
        }
        changed_blobs(repo, parent, commit.tree, &mut path, &mut found, &mut kinds)?;
        for (path, oid, replaced) in found {
            versions.entry(path).or_default().push(oid);
            // The version this one replaced is the best base a delta can have:
            // the same file, one commit earlier. The window is the fallback.
            if let Some(replaced) = replaced.filter(|replaced| *replaced != oid) {
                replaced_of.entry(oid).or_insert(replaced);
            }
        }
        // A commit is stored against its first parent when that parent is
        // stored whole: a base is never a delta.
        if let Some(parent) = commit.parents.first() {
            commits.insert(oid);
            parents.push((oid, *parent));
        }
        kinds.insert(oid, ObjectType::Commit);
        queue.extend(commit.parents.iter().copied());
    }

    // Every blob, with one path that names it, sorted the way a pack is
    // sorted: by path first, so the versions of a file and the files of one
    // directory are neighbours, and by size inside a path, so a version is
    // next to the one it grew from.
    let named = one_path_per_blob(&versions);
    let mut blob_path: std::collections::HashMap<Oid, &Vec<u8>> =
        std::collections::HashMap::with_capacity(named.len());
    for (path, oid) in &named {
        blob_path.entry(*oid).or_insert(path);
    }
    // One `stat` and one prefix read per object, not one per comparison: the
    // sort below asks a few million times, so reading a length inside the
    // comparator was most of the plan's time.
    let stored: std::collections::HashMap<Oid, u64> = named
        .iter()
        .map(|(_, oid)| (*oid, size_of(repo, *oid)))
        .collect();
    let stored_of = |oid: Oid| stored.get(&oid).copied().unwrap_or(0);
    let mut ordered: Vec<(Vec<u8>, Oid)> = named
        .iter()
        .map(|(path, oid)| ((*path).clone(), *oid))
        .collect();
    ordered.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| stored_of(b.1).cmp(&stored_of(a.1)))
            .then_with(|| a.1.cmp(&b.1))
    });

    let mut plan: std::collections::HashMap<Oid, Vec<Oid>> = std::collections::HashMap::new();
    let mut taken: std::collections::HashSet<Oid> = std::collections::HashSet::new();
    let mut depth: std::collections::HashMap<Oid, usize> = std::collections::HashMap::new();
    // Oldest version first, so the depth of a base is known before the object
    // that leans on it: the chain is capped while it is built, not after.
    for (_, oids) in histories_in_order(&versions) {
        for oid in oids.iter().rev() {
            let Some(replaced) = replaced_of.get(oid).copied() else {
                continue;
            };
            if !same_kind(&kinds, *oid, replaced) {
                continue;
            }
            let base = depth.get(&replaced).copied().unwrap_or(0);
            if base < MAX_DEPTH && !plan.contains_key(oid) {
                depth.insert(*oid, base + 1);
                plan.insert(*oid, vec![replaced]);
            }
        }
    }
    for (commit, parent) in parents.iter().rev() {
        let base = depth.get(parent).copied().unwrap_or(0);
        if base < MAX_DEPTH {
            depth.insert(*commit, base + 1);
            plan.insert(*commit, vec![*parent]);
        }
    }
    let mut used: std::collections::HashSet<Oid> = plan.values().flatten().copied().collect();
    for (index, (path, oid)) in ordered.iter().enumerate() {
        if plan.contains_key(oid) || used.contains(oid) {
            continue;
        }
        let size = stored_of(*oid);
        if size < MIN_DELTA_BYTES as u64 || size > MAX_BASE_BYTES as u64 {
            continue;
        }
        let extension = extension_of(path);
        let mut candidates = Vec::new();
        // A window backwards over the sorted order: the versions of this path
        // first, then whatever similar file the sort put nearby.
        for (candidate_path, candidate) in ordered[..index].iter().rev().take(WINDOW) {
            if candidate == oid {
                continue;
            }
            // Only a whole object: a chain here would grow a depth that
            // belongs to a history. Two files far apart in the sort gather
            // links from unrelated neighbours, and after a few files every
            // candidate sits at the cap and the plan has to drop whole chains.
            // A version's chain is the history pass's business.
            if depth.get(candidate).copied().unwrap_or(0) != 0 {
                continue;
            }
            if !same_kind(&kinds, *candidate, *oid) {
                continue;
            }
            let candidate_size = stored_of(*candidate);
            if candidate_size * 4 < size || size * 4 < candidate_size {
                continue;
            }
            // Same directory or the same extension: a version of this file, or
            // a file of the same kind. Anything else is a guess that costs an
            // encode to refute.
            if candidate_path != path && extension_of(candidate_path) != extension {
                continue;
            }
            candidates.push(*candidate);
            if candidates.len() == CANDIDATES {
                break;
            }
        }
        // A blob that some earlier object already leans on must stay whole: a
        // base is never a delta, and a read follows one link.
        if !candidates.is_empty() {
            let deepest = candidates
                .iter()
                .map(|candidate| depth.get(candidate).copied().unwrap_or(0))
                .max()
                .unwrap_or(0);
            taken.insert(*oid);
            used.extend(candidates.iter().copied());
            depth.insert(*oid, deepest + 1);
            plan.insert(*oid, candidates);
        }
    }

    // What neither the history nor the path window could pair — a file added
    // once, with no earlier version and no neighbour in the sorted order — is
    // searched for in an index over the whole store, keyed by extension and by
    // the power of two its size falls in. Only an object that is whole at this
    // point is indexed, and a candidate must still be whole when it is used, so
    // every delta written here is one link deep and the plan cannot cycle.
    let mut index: std::collections::HashMap<(u8, Vec<u8>, u32), Vec<Oid>> =
        std::collections::HashMap::new();
    for (path, oid) in &ordered {
        if plan.contains_key(oid) {
            continue;
        }
        let size = stored_of(*oid);
        if size < MIN_DELTA_BYTES as u64 || size > MAX_BASE_BYTES as u64 {
            continue;
        }
        let kind = kinds
            .get(oid)
            .map(|kind| kind.as_byte())
            .unwrap_or_default();
        let entries = index
            .entry((kind, extension_of(path).to_vec(), bucket_of(size)))
            .or_default();
        if entries.len() < BUCKET {
            entries.push(*oid);
        }
    }
    for (path, oid) in &ordered {
        if plan.contains_key(oid) {
            continue;
        }
        let size = stored_of(*oid);
        if size < MIN_DELTA_BYTES as u64 || size > MAX_BASE_BYTES as u64 {
            continue;
        }
        let extension = extension_of(path).to_vec();
        let kind = kinds
            .get(oid)
            .map(|kind| kind.as_byte())
            .unwrap_or_default();
        let bucket = bucket_of(size);
        let mut candidates: Vec<Oid> = Vec::new();
        for around in [bucket.saturating_sub(1), bucket, bucket + 1] {
            let Some(entries) = index.get(&(kind, extension.clone(), around)) else {
                continue;
            };
            for candidate in entries {
                if candidate == oid || candidates.contains(candidate) {
                    continue;
                }
                if candidates.len() == CANDIDATES {
                    break;
                }
                candidates.push(*candidate);
            }
            if candidates.len() == CANDIDATES {
                break;
            }
        }
        candidates.retain(|candidate| depth.get(candidate).copied().unwrap_or(0) == 0);
        if !candidates.is_empty() {
            depth.insert(*oid, 1);
            plan.insert(*oid, candidates);
        }
    }
    // Oldest first: a commit's depth is only known once its parent's is.
    for (commit, parent) in parents.into_iter().rev() {
        if depth.get(&parent).copied().unwrap_or(0) < MAX_DEPTH {
            let deepest = depth.get(&parent).copied().unwrap_or(0);
            depth.insert(commit, deepest + 1);
            plan.insert(commit, vec![parent]);
        }
    }
    Ok(plan)
}

/// Length of one blob's encoding, or zero when it cannot be read.
///
/// The payload, never the stored bytes: what the store holds for an object
/// depends on how it was encoded, so planning on the stored length made a
/// rewrite depend on the history of the store instead of on its content.
fn size_of(repo: &Repo, oid: Oid) -> u64 {
    repo.objects().logical_size(oid).unwrap_or(0)
}

/// Whether one object may carry a delta for another.
///
/// A delta rebuilds an object from one of the same type, and the reader refuses
/// any other pair. A path is not a type: a file that becomes a directory leaves
/// one path with a blob in a commit and a tree in the next, so the plan must ask
/// rather than assume that the versions of a path agree.
fn same_kind(kinds: &std::collections::HashMap<Oid, ObjectType>, oid: Oid, candidate: Oid) -> bool {
    kinds.get(&oid) == kinds.get(&candidate)
}

/// The extension of a path, without its dot.
/// The power of two a size falls in, so two sizes in neighbouring buckets are
/// within a factor of four of each other.
fn bucket_of(size: u64) -> u32 {
    63 - size.leading_zeros()
}

fn extension_of(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|byte| *byte == b'.') {
        Some(dot) if dot + 1 < path.len() => &path[dot + 1..],
        _ => b"",
    }
}

/// Collects the blobs whose content differs between two trees.
///
/// Only a subtree whose oid changed is walked, so the cost is the number of
/// changed entries, not the size of the tree.
fn changed_blobs(
    repo: &Repo,
    before: Option<Oid>,
    after: Oid,
    path: &mut Vec<u8>,
    out: &mut Vec<(Vec<u8>, Oid, Option<Oid>)>,
    kinds: &mut std::collections::HashMap<Oid, ObjectType>,
) -> Result<()> {
    if before == Some(after) {
        return Ok(());
    }
    let Object::Tree(after_tree) = repo.read_object(after)? else {
        return Ok(());
    };
    let before_tree = match before {
        Some(before) => match repo.read_object(before)? {
            Object::Tree(tree) => Some(tree),
            _ => None,
        },
        None => None,
    };
    for entry in after_tree.entries() {
        let previous = before_tree.as_ref().and_then(|tree| {
            tree.entries()
                .binary_search_by(|candidate| candidate.name.as_slice().cmp(entry.name.as_slice()))
                .ok()
                .map(|index| &tree.entries()[index])
        });
        if previous.is_some_and(|previous| previous.oid == entry.oid) {
            continue;
        }
        let length = path.len();
        path.extend_from_slice(&entry.name);
        // Both sides are typed from their own mode: the object this entry names
        // now, and the one it replaced if the path changed type underneath it.
        let kind_of = |mode: etymon_core::tree::EntryMode| match mode {
            etymon_core::tree::EntryMode::Tree => ObjectType::Tree,
            _ => ObjectType::Blob,
        };
        if let Some(previous) = previous {
            kinds
                .entry(previous.oid)
                .or_insert_with(|| kind_of(previous.mode));
        }
        match entry.mode {
            etymon_core::tree::EntryMode::Tree => {
                let sub = previous
                    .filter(|previous| previous.mode == etymon_core::tree::EntryMode::Tree)
                    .map(|previous| previous.oid);
                out.push((path.clone(), entry.oid, sub));
                kinds.insert(entry.oid, ObjectType::Tree);
                changed_blobs(repo, sub, entry.oid, path, out, kinds)?;
            }
            etymon_core::tree::EntryMode::Gitlink => {}
            _ => {
                kinds.insert(entry.oid, ObjectType::Blob);
                out.push((
                    path.clone(),
                    entry.oid,
                    previous.map(|previous| previous.oid),
                ));
            }
        }
        path.truncate(length);
    }
    Ok(())
}

/// Every blob once, with the smallest path that names it, sorted by path and id.
///
/// A blob reaches a path through every name it is checked out under and through
/// every rename, so the same object can be named many times. Which name is kept
/// decides where the object sits in the sorted pack order, and that decides
/// which neighbours it is compared against, so it must be the smallest path and
/// not the first one a hash map happened to yield: the store is otherwise a
/// function of the process, not of its content.
fn one_path_per_blob(
    versions: &std::collections::HashMap<Vec<u8>, Vec<Oid>>,
) -> Vec<(&Vec<u8>, Oid)> {
    let mut by_path: Vec<(&Vec<u8>, &Vec<Oid>)> = versions.iter().collect();
    by_path.sort_by(|a, b| a.0.cmp(b.0));
    let mut named: Vec<(&Vec<u8>, Oid)> = Vec::new();
    let mut seen: std::collections::HashSet<Oid> = std::collections::HashSet::new();
    for (path, oids) in by_path {
        for oid in oids {
            if seen.insert(*oid) {
                named.push((path, *oid));
            }
        }
    }
    named.sort_unstable();
    named
}

/// The versions of every path in the order the chains are built: by the oldest
/// version, and by path where two paths start from the same blob.
///
/// The path is the tiebreak because two paths can begin with one blob — a file
/// copied to a new name keeps its object — and without it the chain order is the
/// walk's hash order.
fn histories_in_order(
    versions: &std::collections::HashMap<Vec<u8>, Vec<Oid>>,
) -> Vec<(&Vec<u8>, &Vec<Oid>)> {
    let mut histories: Vec<(&Vec<u8>, &Vec<Oid>)> = versions.iter().collect();
    histories.sort_by(|a, b| a.1.first().cmp(&b.1.first()).then_with(|| a.0.cmp(b.0)));
    histories
}

/// Settles the plan and orders the objects, in one pass over the graph.
///
/// Each candidate is an edge of `base -> version`: a delta can only be written
/// once its base is on disk, so the order is a topological sort — seeded with
/// the whole objects, releasing a version when its last base is out, which also
/// keeps a base next to the versions stored against it.
///
/// The depth is settled where it is known: an object's chain is one longer than
/// its deepest base, so a version whose bases are all at the cap has nowhere to
/// go and is written whole, and the versions above it restart from it. Cutting
/// the chain locally like this loses one delta per eight versions; cutting
/// every chain that reaches the cap loses the rest of the chain.
fn settle_plan(
    objects: &[Oid],
    plan: std::collections::HashMap<Oid, Vec<Oid>>,
) -> (Vec<Oid>, std::collections::HashMap<Oid, Vec<Oid>>) {
    let held: std::collections::HashSet<Oid> = objects.iter().copied().collect();
    let mut dependents: std::collections::HashMap<Oid, Vec<Oid>> = std::collections::HashMap::new();
    let mut waiting: std::collections::HashMap<Oid, usize> = std::collections::HashMap::new();
    let mut kept: std::collections::HashMap<Oid, Vec<Oid>> = std::collections::HashMap::new();
    for (oid, candidates) in plan {
        // A base the store does not hold cannot be waited for: the writer
        // refuses it, so it must not hold the object back either.
        let bases: Vec<Oid> = candidates
            .into_iter()
            .filter(|candidate| held.contains(candidate))
            .collect();
        waiting.insert(oid, bases.len());
        for base in &bases {
            dependents.entry(*base).or_default().push(oid);
        }
        kept.insert(oid, bases);
    }
    for versions in dependents.values_mut() {
        versions.sort_unstable();
    }
    let mut depth: std::collections::HashMap<Oid, usize> = std::collections::HashMap::new();
    let mut order: Vec<Oid> = Vec::with_capacity(objects.len());
    let mut emitted: std::collections::HashSet<Oid> = std::collections::HashSet::new();
    let mut queue: std::collections::VecDeque<Oid> = objects
        .iter()
        .copied()
        .filter(|oid| !kept.contains_key(oid))
        .collect();
    emitted.extend(queue.iter().copied());
    let mut settle = |oid: Oid, kept: &mut std::collections::HashMap<Oid, Vec<Oid>>| {
        let Some(candidates) = kept.get_mut(&oid) else {
            depth.insert(oid, 0);
            return;
        };
        // A base at the cap cannot carry another link: the reader stops.
        candidates.retain(|candidate| depth.get(candidate).copied().unwrap_or(0) < MAX_DEPTH);
        if candidates.is_empty() {
            kept.remove(&oid);
            depth.insert(oid, 0);
            return;
        }
        let deepest = candidates
            .iter()
            .map(|candidate| depth.get(candidate).copied().unwrap_or(0))
            .max()
            .unwrap_or(0);
        depth.insert(oid, deepest + 1);
    };
    loop {
        while let Some(oid) = queue.pop_front() {
            order.push(oid);
            settle(oid, &mut kept);
            let Some(versions) = dependents.remove(&oid) else {
                continue;
            };
            for version in versions {
                let left = waiting
                    .get_mut(&version)
                    .expect("a planned object waits for its bases");
                *left = left.saturating_sub(1);
                if *left == 0 && emitted.insert(version) {
                    queue.push_back(version);
                }
            }
        }
        // A version whose base is a version of it — two paths that hold the
        // same two blobs in the opposite order do exactly that — never comes
        // ready. One object of the cycle is stored whole and the rest of it
        // follows; dropping every object in the cycle instead would pay a
        // stored copy of each.
        let Some(halt) = objects.iter().copied().find(|oid| !emitted.contains(oid)) else {
            break;
        };
        kept.remove(&halt);
        // Marked as soon as it is scheduled: without this the same object is
        // picked again on the next round and the loop never ends.
        emitted.insert(halt);
        queue.push_back(halt);
    }
    (order, kept)
}

fn bundle_repo(
    repo: &mut Repo,
    dry_run: bool,
    progress: bool,
    prune: bool,
    delta: bool,
) -> Result<RepackReport> {
    let _gc = repo.lock_gc_exclusive()?;
    let bytes_before = directory_bytes(repo.objects().root())?;
    let objects = repo.objects().oids()?;
    let plan = if delta {
        delta_plan(repo)?
    } else {
        std::collections::HashMap::new()
    };
    let (order, plan) = settle_plan(&objects, plan);
    // The chain a read will follow, counted as the rewrite writes: the order
    // puts a base before the objects that lean on it.
    let mut written_depth: std::collections::HashMap<Oid, usize> = std::collections::HashMap::new();
    let mut base: Option<(Oid, std::sync::Arc<etymon_odb::DeltaBase>)> = None;
    let mut batch = if dry_run {
        None
    } else {
        Some(repo.bundle_batch(BUNDLE_LIMIT)?)
    };
    let mut bundles = 0usize;
    let mut deltas = 0usize;
    let mut written = std::collections::BTreeSet::new();
    let step = (order.len() / 100).max(1);
    for (index, oid) in order.iter().enumerate() {
        let (kind, payload) = repo.objects().read_raw(*oid)?;
        // Encoded once: its length is what a delta has to beat, and its bytes
        // are what gets written when no delta wins.
        let encoded = repo.objects().encode_for_bundle(kind, &payload)?.1;
        let mut delta_taken = false;
        // A blob has to be big enough to pay for a delta and small enough to
        // be one: a manifest of chunks must stay readable as one. A tree or a
        // commit is small and worth a delta whatever its size.
        let eligible = match kind {
            ObjectType::Blob => {
                payload.len() >= MIN_DELTA_BYTES
                    && payload.len() <= MAX_BASE_BYTES
                    && payload.len() < etymon_odb::CHUNK_THRESHOLD
            }
            _ => true,
        };
        if let Some(candidates) = plan.get(oid)
            && eligible
        {
            let best: Option<(Oid, Vec<u8>)> = {
                let mut best: Option<(Oid, Vec<u8>)> = None;
                for base_oid in candidates {
                    if base.as_ref().is_none_or(|(oid, _)| oid != base_oid) {
                        let (base_kind, base_payload) = repo.objects().read_raw(*base_oid)?;
                        // A delta rebuilds one type from another of the same
                        // type: the reader refuses a mismatch, so a plan that
                        // paired across kinds has to be walked past rather than
                        // written.
                        if base_kind != kind {
                            base = None;
                            continue;
                        }
                        // A blob stored as a chunk manifest can only be
                        // assembled at the top of a read, so it cannot be a
                        // base: the reader would ask for it one link down and
                        // refuse. The plan drops such a base too.
                        if base_payload.len() >= etymon_odb::CHUNK_THRESHOLD {
                            base = None;
                            continue;
                        }
                        // A base that is not written yet, or one that is
                        // already the deepest link, cannot carry this delta:
                        // the reader refuses a chain longer than eight.
                        match written_depth.get(base_oid).copied() {
                            Some(depth) if depth < MAX_DEPTH => {}
                            _ => {
                                base = None;
                                continue;
                            }
                        }
                        base = Some((
                            *base_oid,
                            std::sync::Arc::new(etymon_odb::DeltaBase::new(base_payload)),
                        ));
                    }
                    if let Some((_, prepared)) = base.as_ref() {
                        let candidate = prepared.encode(&payload);
                        if best
                            .as_ref()
                            .is_none_or(|(_, bytes)| candidate.len() < bytes.len())
                        {
                            best = Some((*base_oid, candidate));
                        }
                    }
                }
                best
            };
            // Both sides are compared as they are stored: a delta is mostly
            // literal runs of the new object, so it compresses like the object
            // and a raw comparison refuses every delta that is not already
            // small. The winner is compressed once here and again by the writer.
            let stored = best
                .as_ref()
                .map(|(_, candidate)| repo.objects().encode_for_bundle(kind, candidate))
                .transpose()?
                .map(|(_, stored)| stored.len());
            if let Some((base_oid, candidate)) = best
                && stored.is_some_and(|stored| stored < encoded.len())
            {
                if let Some(batch) = batch.as_mut() {
                    repo.objects()
                        .bundle_put_delta(batch, *oid, kind, base_oid, &candidate)?;
                }
                deltas += 1;
                delta_taken = true;
                written_depth.insert(*oid, written_depth.get(&base_oid).copied().unwrap_or(0) + 1);
            }
        }
        if !delta_taken {
            written_depth.insert(*oid, 0);
        }
        if !delta_taken && let Some(batch) = batch.as_mut() {
            repo.objects().bundle_put(batch, *oid, kind, &encoded)?;
        }
        if batch
            .as_ref()
            .is_some_and(|batch| repo.objects().bundle_full(batch))
        {
            let full = batch.take().expect("open bundle");
            let finished = repo.finish_bundle(full)?;
            bundles += 1;
            if !finished.id.is_empty() {
                written.insert(finished.id);
            }
            batch = Some(repo.bundle_batch(BUNDLE_LIMIT)?);
        }
        if progress && (index + 1) % step == 0 {
            eprintln!("repack: {}/{} object(s)", index + 1, order.len());
        }
    }
    if let Some(batch) = batch.take() {
        let finished = repo.finish_bundle(batch)?;
        bundles += 1;
        if !finished.id.is_empty() {
            written.insert(finished.id);
        }
    }
    if !dry_run {
        // A fresh handle must find every object in the bundles just written
        // before anything is deleted: a rewrite that wrote nothing would
        // otherwise look like a successful repack and take the store with it.
        let check = etymon_odb::ObjectDb::open_with_options(repo.objects().root(), true, true);
        let missing: Vec<Oid> = objects
            .iter()
            .filter(|oid| !check.contains(**oid))
            .copied()
            .collect();
        if !missing.is_empty() {
            bail!(
                "{} object(s) are not in the new bundles (first: {}); the old objects are kept",
                missing.len(),
                missing[0]
            );
        }
        for oid in &objects {
            let _ = fs::remove_file(repo.objects().path_for(*oid));
        }
        sweep_old_bundles(repo, &written)?;
    }
    let (would_prune, pruned) = if prune {
        sweep_unreachable(repo, dry_run)?
    } else {
        (0, 0)
    };
    let bytes_after = if dry_run {
        None
    } else {
        Some(directory_bytes(repo.objects().root())?)
    };
    Ok(RepackReport {
        dry_run,
        checked: objects.len(),
        rewritten: if dry_run { 0 } else { objects.len() },
        would_rewrite: if dry_run { objects.len() } else { 0 },
        objects_before: objects.len(),
        objects_after: Some(repo.objects().oids()?.len()),
        bytes_before,
        bytes_after,
        pruned,
        would_prune,
        bundles,
        deltas,
    })
}

/// Lists the bundle identifiers present under `objects/bundles`.
fn bundle_ids(repo: &Repo) -> std::collections::BTreeSet<String> {
    let directory = repo.objects().root().join("bundles");
    let Ok(entries) = fs::read_dir(&directory) else {
        return std::collections::BTreeSet::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix(".bundle"))
                .map(str::to_string)
        })
        .collect()
}

/// Removes the bundles that were there before this run and that it did not
/// rewrite, so a repository converted once keeps one set of files.
///
/// A bundle names itself after its content, so a rewritten bundle that holds the
/// same objects has the same name and is kept rather than deleted.
fn sweep_old_bundles(repo: &Repo, written: &std::collections::BTreeSet<String>) -> Result<()> {
    let directory = repo.objects().root().join("bundles");
    let before = bundle_ids(repo);
    let mut remove = Vec::new();
    for id in before {
        if written.contains(&id) {
            continue;
        }
        remove.push(directory.join(format!("{id}.bundle")));
        remove.push(directory.join(format!("{id}.idx")));
    }
    for path in remove {
        let _ = fs::remove_file(path);
    }
    Ok(())
}

/// Returns `(would_remove, removed)`; exactly one is non-zero.
fn sweep_unreachable(repo: &Repo, dry_run: bool) -> Result<(usize, usize)> {
    let log = if dry_run {
        Log::open(repo.log_dir())?
    } else {
        Log::open_writer(repo.log_dir()).map_err(|error| match error {
            etymon_log::Error::Io(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                anyhow::anyhow!("another writer holds the log")
            }
            other => other.into(),
        })?
    };
    let roots = etymon_gc::roots(repo, &log)?;
    let roots: Vec<_> = roots.into_iter().collect();
    if dry_run {
        Ok((
            etymon_gc::plan(repo.objects(), &roots)?.unreachable.len(),
            0,
        ))
    } else {
        Ok((0, etymon_gc::collect(repo.objects(), &roots)?.removed.len()))
    }
}

fn current_dictionary_id(repo: &Repo) -> Option<u32> {
    fs::read_to_string(repo.objects().dictionary_dir().join("current"))
        .ok()
        .and_then(|text| u32::from_str_radix(text.trim(), 16).ok())
}

fn prune_dictionaries(repo: &Repo) -> Result<(Vec<u32>, Vec<u32>)> {
    let _gc = repo.lock_gc_exclusive()?;
    let used = repo.objects().used_dictionary_ids()?;
    let current = current_dictionary_id(repo);
    let directory = repo.objects().dictionary_dir();
    let mut removed = Vec::new();
    let mut kept = Vec::new();
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((removed, kept)),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".dict") else {
            continue;
        };
        let Some(id) = u32::from_str_radix(stem, 16).ok() else {
            continue;
        };
        if used.contains(&id) || current == Some(id) {
            kept.push(id);
        } else {
            fs::remove_file(entry.path())?;
            removed.push(id);
        }
    }
    removed.sort_unstable();
    kept.sort_unstable();
    Ok((removed, kept))
}

fn directory_bytes(path: &Path) -> Result<u64> {
    let mut total = 0;
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let metadata = entry.metadata()?;
        if metadata.is_dir() {
            total += directory_bytes(&entry.path())?;
        } else if metadata.is_file() {
            total += metadata.len();
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::{MAX_DEPTH, histories_in_order, one_path_per_blob, same_kind, settle_plan};
    use etymon_core::ObjectType;
    use etymon_core::oid::Oid;

    fn oid(byte: u8) -> Oid {
        let mut bytes = [0u8; 32];
        bytes[0] = byte;
        Oid::from_bytes(bytes)
    }

    /// A blob named twice keeps the smallest name, whatever order the walk
    /// happened to insert the paths in.
    #[test]
    fn a_base_is_never_another_type() {
        let mut kinds = std::collections::HashMap::new();
        kinds.insert(oid(1), ObjectType::Blob);
        kinds.insert(oid(2), ObjectType::Tree);
        assert!(same_kind(&kinds, oid(1), oid(1)));
        assert!(
            !same_kind(&kinds, oid(1), oid(2)),
            "a blob must not lean on a tree"
        );
        assert!(
            !same_kind(&kinds, oid(2), oid(1)),
            "a tree must not lean on a blob"
        );
    }

    #[test]
    fn one_path_per_blob_keeps_the_smallest_path() {
        let shared = oid(1);
        let mut versions = std::collections::HashMap::new();
        versions.insert(b"zeta.txt".to_vec(), vec![shared]);
        versions.insert(b"alpha.txt".to_vec(), vec![shared]);

        let named = one_path_per_blob(&versions);
        assert_eq!(named.len(), 1, "one entry per blob");
        assert_eq!(named[0].0, b"alpha.txt");
        assert_eq!(named[0].1, shared);
    }

    #[test]
    fn one_path_per_blob_sorts_by_path_then_id() {
        let mut versions = std::collections::HashMap::new();
        versions.insert(b"b.txt".to_vec(), vec![oid(9), oid(3)]);
        versions.insert(b"a.txt".to_vec(), vec![oid(7)]);

        let named = one_path_per_blob(&versions);
        let pairs: Vec<(&[u8], Oid)> = named
            .iter()
            .map(|(path, oid)| (path.as_slice(), *oid))
            .collect();
        assert_eq!(
            pairs,
            vec![
                (&b"a.txt"[..], oid(7)),
                (&b"b.txt"[..], oid(3)),
                (&b"b.txt"[..], oid(9)),
            ]
        );
    }

    fn plan_of(edges: &[(u8, u8)]) -> std::collections::HashMap<Oid, Vec<Oid>> {
        let mut plan = std::collections::HashMap::new();
        for (version, base) in edges {
            plan.insert(oid(*version), vec![oid(*base)]);
        }
        plan
    }

    fn position(order: &[Oid], target: Oid) -> usize {
        order
            .iter()
            .position(|oid| *oid == target)
            .expect("every object is written once")
    }

    /// A delta names a base the writer has to have written, so the base comes
    /// first even when the object ids sort the other way round.
    #[test]
    fn settle_plan_writes_a_base_before_its_versions() {
        let objects = vec![oid(1), oid(2), oid(3)];
        let (order, plan) = settle_plan(&objects, plan_of(&[(1, 3), (2, 1)]));

        assert_eq!(order.len(), objects.len());
        assert!(position(&order, oid(3)) < position(&order, oid(1)));
        assert!(position(&order, oid(1)) < position(&order, oid(2)));
        assert_eq!(plan.len(), 2, "both deltas stand");
    }

    /// The reader stops at eight links, so the ninth version of a file is
    /// stored whole and the ones above it start a new chain.
    #[test]
    fn settle_plan_cuts_a_chain_at_the_cap() {
        let objects: Vec<Oid> = (0..=(MAX_DEPTH as u8 + 2)).rev().map(oid).collect();
        let edges: Vec<(u8, u8)> = (1..=(MAX_DEPTH as u8 + 2)).map(|v| (v, v - 1)).collect();
        let (order, plan) = settle_plan(&objects, plan_of(&edges));

        assert_eq!(order.len(), objects.len());
        for depth in 1..=MAX_DEPTH as u8 {
            assert!(
                plan.contains_key(&oid(depth)),
                "version {depth} keeps its delta"
            );
        }
        assert!(
            !plan.contains_key(&oid(MAX_DEPTH as u8 + 1)),
            "the version past the cap is written whole"
        );
        assert!(
            plan.contains_key(&oid(MAX_DEPTH as u8 + 2)),
            "the chain starts again above the cut"
        );
        assert!(
            position(&order, oid(MAX_DEPTH as u8 + 1)) < position(&order, oid(MAX_DEPTH as u8 + 2)),
            "the whole version still comes before the delta that leans on it"
        );
    }

    /// Two versions that name each other as their base never come ready. One
    /// of them is written whole and the other keeps its delta against it.
    #[test]
    fn settle_plan_breaks_a_cycle() {
        let objects = vec![oid(1), oid(2), oid(3)];
        let (order, plan) = settle_plan(&objects, plan_of(&[(1, 2), (2, 1)]));

        assert_eq!(order.len(), objects.len(), "every object is written once");
        assert_eq!(plan.len(), 1, "one edge carries the pair");
        let (version, bases) = plan.iter().next().expect("one delta left");
        assert_eq!(bases.len(), 1);
        assert!(
            position(&order, bases[0]) < position(&order, *version),
            "the base is written before the version that keeps the delta"
        );
        assert_eq!(
            position(&order, oid(3)),
            0,
            "an object with no base comes first"
        );
    }

    /// Two paths that start from the same blob are ordered by path, so the
    /// chain order does not depend on a hash map.
    #[test]
    fn histories_break_a_shared_first_version_by_path() {
        let shared = oid(5);
        let mut versions = std::collections::HashMap::new();
        versions.insert(b"second.rs".to_vec(), vec![shared, oid(6)]);
        versions.insert(b"first.rs".to_vec(), vec![shared, oid(7)]);
        versions.insert(b"only.rs".to_vec(), vec![oid(8)]);

        let histories = histories_in_order(&versions);
        let paths: Vec<&[u8]> = histories.iter().map(|(path, _)| path.as_slice()).collect();
        assert_eq!(
            paths,
            vec![&b"first.rs"[..], &b"second.rs"[..], &b"only.rs"[..]]
        );
    }
}
