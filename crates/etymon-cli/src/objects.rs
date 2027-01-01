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
const BASES: usize = 4;

/// Below this, a delta header costs as much as the object.
const MIN_DELTA_BYTES: usize = 64;

/// Rewrites every object into bundles, with deltas where they pay.
///
/// The rewrite reads the store in size order and keeps the last few payloads to
/// try as bases, which is the same shape Git's packer uses: a version of a file
/// is usually close in size to the version before it, so it is nearby in that
/// order. A base is only ever an object stored whole, so a delta is one link.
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
    let mut sized: Vec<(u64, Oid)> = Vec::with_capacity(objects.len());
    for oid in &objects {
        sized.push((repo.objects().stored_size(*oid)?, *oid));
    }
    sized.sort_unstable();

    let mut bases: std::collections::VecDeque<(
        Oid,
        ObjectType,
        std::sync::Arc<etymon_odb::DeltaBase>,
    )> = std::collections::VecDeque::with_capacity(BASES);
    let mut batch = if dry_run {
        None
    } else {
        Some(repo.bundle_batch(BUNDLE_LIMIT)?)
    };
    let mut bundles = 0usize;
    let mut deltas = 0usize;
    let mut written = std::collections::BTreeSet::new();
    let step = (sized.len() / 100).max(1);
    for (index, (_, oid)) in sized.iter().enumerate() {
        let (kind, payload) = repo.objects().read_raw(*oid)?;
        // Encoded once: its length is what a delta has to beat, and its bytes
        // are what gets written when no delta wins.
        let encoded = repo.objects().encode_for_bundle(kind, &payload)?.1;
        let mut delta_taken = false;
        if delta
            && kind == ObjectType::Blob
            && payload.len() <= MAX_BASE_BYTES
            && payload.len() >= MIN_DELTA_BYTES
            // A manifest of chunks must stay readable as one.
            && payload.len() < etymon_odb::CHUNK_THRESHOLD
        {
            for (base_oid, base_kind, prepared) in bases.iter().rev() {
                if *base_kind != kind {
                    continue;
                }
                // A version of a file is close in size to the one before it; a
                // base far away costs an encode to find that out.
                let base_len = prepared.payload().len();
                if payload.len() * 3 < base_len || base_len * 3 < payload.len() {
                    continue;
                }
                let candidate = prepared.encode(&payload);
                if candidate.len() * 5 >= encoded.len() * 3 {
                    continue;
                }
                if let Some(batch) = batch.as_mut() {
                    repo.objects()
                        .bundle_put_delta(batch, *oid, kind, *base_oid, &candidate)?;
                }
                deltas += 1;
                delta_taken = true;
                break;
            }
        }
        if !delta_taken {
            if let Some(batch) = batch.as_mut() {
                repo.objects().bundle_put(batch, *oid, kind, &encoded)?;
            }
            if kind == ObjectType::Blob
                && payload.len() <= MAX_BASE_BYTES
                && payload.len() < etymon_odb::CHUNK_THRESHOLD
            {
                if bases.len() == BASES {
                    bases.pop_front();
                }
                bases.push_back((
                    *oid,
                    kind,
                    std::sync::Arc::new(etymon_odb::DeltaBase::new(payload)),
                ));
            }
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
            eprintln!("repack: {}/{} object(s)", index + 1, sized.len());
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
