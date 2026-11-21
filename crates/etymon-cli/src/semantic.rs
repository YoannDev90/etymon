//! Symbols, for looking at code rather than at lines.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result, bail};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_log::Log;
use etymon_repo::worktree::flatten;
use etymon_repo::{ObjectStore, Repo};
use etymon_semantic::{Cache, Change, Link, Rust, SemanticExtractor, Symbols};

use crate::{discover, parse_oid};

/// Lists the symbols a source file declares.
pub fn symbols(path: &Path) -> Result<()> {
    let extractor = Rust;
    if !extractor.supports(path) {
        bail!("no extractor for {}", path.display());
    }

    let source = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let extract = extractor.extract(&source)?;

    for symbol in &extract.symbols {
        println!(
            "{:<9} {:<36} {:>4}-{:<4}",
            symbol.kind.as_str(),
            symbol.name,
            symbol.start_line,
            symbol.end_line
        );
    }
    Ok(())
}

/// Reports what changed between two revisions, in symbols.
pub fn diff(old: &str, new: &str) -> Result<()> {
    let repo = discover()?;
    let cache = cache(&repo)?;

    let (before, _) = extract_all(&repo, &cache, resolve(&repo, old)?)?;
    let (after, _) = extract_all(&repo, &cache, resolve(&repo, new)?)?;

    for change in etymon_semantic::compare(&before, &after) {
        match change {
            Change::Moved { symbol, from, to } => {
                println!("{:<9} {:<24} {from} → {to}", "moved", label(&symbol));
            }
            Change::Renamed { symbol, from, to } => {
                println!("{:<9} {:<24} {from} → {to}", "renamed", label(&symbol));
            }
            Change::Shifted {
                symbol,
                from_path,
                from_name,
                to_path,
                similarity,
            } => {
                let percent = (similarity * 100.0).round() as u32;
                if from_path == to_path {
                    println!(
                        "{:<9} {:<24} {to_path} (was {from_name}) ({percent}% similar)",
                        "renamed",
                        label(&symbol)
                    );
                } else {
                    println!(
                        "{:<9} {:<24} {from_path} → {to_path} ({percent}% similar)",
                        "moved",
                        label(&symbol)
                    );
                }
            }
            Change::Modified { symbol, path } => {
                println!("{:<9} {:<24} {path}", "modified", label(&symbol));
            }
            Change::Added { symbol, path } => {
                println!("{:<9} {:<24} {path}", "added", label(&symbol));
            }
            Change::Removed { symbol, path } => {
                println!("{:<9} {:<24} {path}", "removed", label(&symbol));
            }
        }
    }
    Ok(())
}

/// Lists the symbols that call a name.
pub fn callers(name: &str, rev: &str) -> Result<()> {
    let repo = discover()?;
    let (_, links) = extract_all(&repo, &cache(&repo)?, resolve(&repo, rev)?)?;

    let mut seen = BTreeSet::new();
    for (path, link) in &links {
        if is_named(&link.to, name) && seen.insert((link.from.clone(), path.clone())) {
            println!("{:<28} {path}:{}", link.from, link.line);
        }
    }
    Ok(())
}

/// Lists every symbol a change to a name could reach, nearest first.
pub fn impact(name: &str, rev: &str) -> Result<()> {
    let repo = discover()?;
    let (symbols, links) = extract_all(&repo, &cache(&repo)?, resolve(&repo, rev)?)?;

    let mut frontier: BTreeSet<String> = symbols
        .values()
        .flatten()
        .map(|symbol| symbol.name.clone())
        .filter(|qualified| is_named(qualified, name))
        .collect();

    let mut reached: BTreeSet<String> = BTreeSet::new();
    let mut reported = BTreeSet::new();

    while !frontier.is_empty() {
        let mut next = BTreeSet::new();
        for (path, link) in &links {
            if !frontier.contains(&link.to) || reached.contains(&link.from) {
                continue;
            }
            reached.insert(link.from.clone());
            next.insert(link.from.clone());
            if reported.insert((link.from.clone(), path.clone())) {
                println!("{:<28} {path}:{}", link.from, link.line);
            }
        }
        frontier = next;
    }
    Ok(())
}

/// Whether a qualified name answers to a name typed by hand.
fn is_named(qualified: &str, name: &str) -> bool {
    qualified == name || qualified.ends_with(&format!("::{name}"))
}

fn label(symbol: &etymon_semantic::Symbol) -> String {
    format!("{} {}", symbol.kind.as_str(), symbol.name)
}

fn cache(repo: &Repo) -> Result<Cache> {
    Ok(Cache::open(
        Repo::metadata_dir(repo.root()).join("semantic"),
    )?)
}

/// Extracts every supported file of a commit, through the cache.
fn extract_all(repo: &Repo, cache: &Cache, commit: Oid) -> Result<(Symbols, Vec<(String, Link)>)> {
    let tree = match repo.read_object(commit)? {
        Object::Commit(commit) => commit.tree,
        _ => bail!("{commit} is not a commit"),
    };

    let extractor = Rust;
    let mut symbols = Symbols::new();
    let mut links = Vec::new();

    for (path, (blob, _)) in flatten(tree, repo.objects())? {
        let path = String::from_utf8_lossy(&path).into_owned();
        if !extractor.supports(Path::new(&path)) {
            continue;
        }

        let extract = match cache.get(blob) {
            Some(extract) => extract,
            None => {
                let source = repo.objects().read_blob(blob)?;
                // A file that does not parse is a file, not an error.
                let Ok(extract) = extractor.extract(&source) else {
                    continue;
                };
                cache.put(blob, &extract)?;
                extract
            }
        };

        for link in extract.links {
            links.push((path.clone(), link));
        }
        symbols.insert(path, extract.symbols);
    }

    Ok((symbols, links))
}

/// Resolves a branch, a tag or an object identifier.
fn resolve(repo: &Repo, raw: &str) -> Result<Oid> {
    let log = Log::open(repo.log_dir())?;
    for name in [format!("refs/heads/{raw}"), format!("refs/tags/{raw}")] {
        if let Some(oid) = log.state().refs.get(&name) {
            return Ok(*oid);
        }
    }
    parse_oid(raw)
}
