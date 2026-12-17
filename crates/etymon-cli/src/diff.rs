//! Unified diff, `show` and `grep`.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_diff::{counts, unified};
use etymon_repo::tree_builder::Change;
use etymon_repo::worktree::ObjectStore;
use etymon_repo::{Repo, TreeCache};
use serde_json::{Value, json};

use crate::config;
use crate::discover;
use crate::json;
use crate::semantic::{resolve, tree_of};
use crate::stage;

/// A path to blob and mode.
pub(crate) type FileMap = BTreeMap<Vec<u8>, (Oid, EntryMode)>;

/// One path that differs between two sides.
pub(crate) struct PathDiff {
    pub(crate) path: Vec<u8>,
    pub(crate) old: Option<(Oid, EntryMode)>,
    pub(crate) new: Option<(Oid, EntryMode)>,
}

/// Returns true when `path` is `wanted` or lives under it.
pub(crate) fn under(path: &[u8], wanted: &str) -> bool {
    let wanted = wanted.trim_end_matches('/').as_bytes();
    path == wanted || (path.starts_with(wanted) && path.get(wanted.len()) == Some(&b'/'))
}

/// The files of a tree.
pub(crate) fn files_at_tree(repo: &Repo, tree: Oid) -> Result<FileMap> {
    let cache = TreeCache::open(Repo::metadata_dir(repo.root()).join("trees-v1"))?;
    Ok(cache.flatten(tree, repo.objects())?)
}

/// The files of a commit.
pub(crate) fn files_at(repo: &Repo, commit: Oid) -> Result<FileMap> {
    files_at_tree(repo, tree_of(repo, commit)?)
}

/// The paths whose blob or mode differs.
pub(crate) fn between(old: &FileMap, new: &FileMap) -> Vec<PathDiff> {
    let mut paths: BTreeMap<&Vec<u8>, ()> = BTreeMap::new();
    for path in old.keys().chain(new.keys()) {
        paths.insert(path, ());
    }
    paths
        .into_keys()
        .filter_map(|path| {
            let before = old.get(path).copied();
            let after = new.get(path).copied();
            (before != after).then(|| PathDiff {
                path: path.clone(),
                old: before,
                new: after,
            })
        })
        .collect()
}

fn worktree(repo: &Repo, base: Option<Oid>) -> Result<Vec<PathDiff>> {
    let base_tree = match base {
        Some(commit) => Some(tree_of(repo, commit)?),
        None => None,
    };
    let old = match base_tree {
        Some(tree) => files_at_tree(repo, tree)?,
        None => BTreeMap::new(),
    };
    let changes =
        etymon_repo::worktree::diff_with(repo.root(), base_tree, repo.objects(), &repo.ignore()?)?;
    Ok(changes
        .into_iter()
        .map(|(path, change)| {
            let before = old.get(&path).copied();
            let after = match change {
                Change::Put { oid, mode } => Some((oid, mode)),
                Change::Delete => None,
            };
            PathDiff {
                path,
                old: before,
                new: after,
            }
        })
        .collect())
}

fn blob(repo: &Repo, entry: Option<(Oid, EntryMode)>) -> Result<Vec<u8>> {
    match entry {
        Some((oid, _)) => Ok(repo.objects().read_blob(oid)?),
        None => Ok(Vec::new()),
    }
}

fn status(diff: &PathDiff) -> &'static str {
    match (&diff.old, &diff.new) {
        (None, Some(_)) => "added",
        (Some(_), None) => "deleted",
        _ => "modified",
    }
}

fn diff_json(repo: &Repo, diff: &PathDiff) -> Result<Value> {
    let old = blob(repo, diff.old)?;
    let new = blob(repo, diff.new)?;
    let (added, removed) = counts(&old, &new);
    Ok(json!({
        "path": String::from_utf8_lossy(&diff.path),
        "status": status(diff),
        "added": added,
        "removed": removed,
        "binary": unified(&old, &new, "", "").is_none(),
    }))
}

fn print_diffs(
    repo: &Repo,
    diffs: &[PathDiff],
    stat: bool,
    name_only: bool,
    color: bool,
) -> Result<()> {
    if name_only {
        for diff in diffs {
            println!("{}", String::from_utf8_lossy(&diff.path));
        }
        return Ok(());
    }
    let mut total_added = 0;
    let mut total_removed = 0;
    for diff in diffs {
        let old = blob(repo, diff.old)?;
        let new = blob(repo, diff.new)?;
        let path = String::from_utf8_lossy(&diff.path);
        let (added, removed) = counts(&old, &new);
        if stat {
            total_added += added;
            total_removed += removed;
            let bar = format!(
                "{}{}",
                "+".repeat(added.min(40)),
                "-".repeat(removed.min(40))
            );
            println!("{path} | {} {bar}", added + removed);
            continue;
        }
        let from = if diff.old.is_some() {
            format!("a/{path}")
        } else {
            "/dev/null".to_string()
        };
        let to = if diff.new.is_some() {
            format!("b/{path}")
        } else {
            "/dev/null".to_string()
        };
        println!("diff --etymon {from} {to}");
        match unified(&old, &new, &from, &to) {
            Some(text) => {
                if color {
                    print_colored(&text);
                } else {
                    print!("{text}");
                }
            }
            None => println!("Binary files {from} and {to} differ"),
        }
    }
    if stat {
        println!(
            "{} file(s) changed, {} insertion(+), {} deletion(-)",
            diffs.len(),
            total_added,
            total_removed
        );
    }
    Ok(())
}

fn print_colored(text: &str) {
    for line in text.lines() {
        let code = if line.starts_with("@@") {
            Some("36")
        } else if line.starts_with('+') {
            Some("32")
        } else if line.starts_with('-') {
            Some("31")
        } else {
            None
        };
        match code {
            Some(code) => println!("{}", config::paint(true, code, line)),
            None => println!("{line}"),
        }
    }
}

/// The `diff` command.
pub fn run(
    cached: bool,
    stat: bool,
    name_only: bool,
    from: Option<&str>,
    to: Option<&str>,
    paths: &[String],
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let diffs = if cached {
        stage::diff(&repo, from.unwrap_or("HEAD"))?
    } else {
        match (from, to) {
            (Some(from), Some(to)) => {
                let from = resolve(&repo, from)?;
                let to = resolve(&repo, to)?;
                between(&files_at(&repo, from)?, &files_at(&repo, to)?)
            }
            (Some(from), None) => worktree(&repo, Some(resolve(&repo, from)?))?,
            (None, None) => worktree(&repo, Some(resolve(&repo, "HEAD")?))?,
            (None, Some(_)) => bail!("a second revision needs a first"),
        }
    };
    let diffs: Vec<PathDiff> = if paths.is_empty() {
        diffs
    } else {
        diffs
            .into_iter()
            .filter(|diff| paths.iter().any(|wanted| under(&diff.path, wanted)))
            .collect()
    };

    if json_output {
        let files: Vec<Value> = diffs
            .iter()
            .map(|diff| diff_json(&repo, diff))
            .collect::<Result<_>>()?;
        json::emit(&json::value("diff", json!({ "files": files })))?;
        return Ok(());
    }
    let config = config::Config::load(Some(repo.root()))?;
    let color = config::color_enabled(&config);
    print_diffs(&repo, &diffs, stat, name_only, color)
}

/// The `show` command.
pub fn show(rev: Option<&str>, stat: bool, name_only: bool, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let oid = resolve(&repo, rev.unwrap_or("HEAD"))?;
    let Object::Commit(commit) = repo.read_object(oid)? else {
        bail!("{oid} is not a commit");
    };
    let diffs = match commit.parents.first() {
        Some(parent) => between(&files_at(&repo, *parent)?, &files_at(&repo, oid)?),
        None => between(&BTreeMap::new(), &files_at(&repo, oid)?),
    };
    if json_output {
        let files: Vec<Value> = diffs
            .iter()
            .map(|diff| diff_json(&repo, diff))
            .collect::<Result<_>>()?;
        json::emit(&json::value(
            "show",
            json!({
                "commit": oid.to_hex(),
                "tree": commit.tree.to_hex(),
                "parents": commit.parents.iter().map(|parent| parent.to_hex()).collect::<Vec<_>>(),
                "author": {
                    "name": commit.author.name,
                    "email": commit.author.email,
                    "time": commit.author.time,
                    "tz": commit.author.tz,
                },
                "message": String::from_utf8_lossy(&commit.message),
                "files": files,
            }),
        ))?;
        return Ok(());
    }
    println!("commit {oid}");
    println!("Author: {}", commit.author.encode());
    println!();
    for line in String::from_utf8_lossy(&commit.message).lines() {
        println!("    {line}");
    }
    println!();
    let config = config::Config::load(Some(repo.root()))?;
    let color = config::color_enabled(&config);
    print_diffs(&repo, &diffs, stat, name_only, color)
}

/// The `grep` command.
pub fn grep(
    pattern: &str,
    rev: Option<&str>,
    ignore_case: bool,
    line_number: bool,
    cached: bool,
    paths: &[String],
    json_output: bool,
) -> Result<()> {
    if pattern.is_empty() {
        bail!("an empty pattern matches everything");
    }
    let repo = discover()?;
    let mut rev = rev;
    let mut owned_paths: Vec<String> = paths.to_vec();
    if let Some(candidate) = rev
        && resolve(&repo, candidate).is_err()
    {
        owned_paths.push(candidate.to_string());
        rev = None;
    }
    let paths = owned_paths.as_slice();
    let files = if cached {
        files_at(&repo, resolve(&repo, "HEAD")?)?
    } else if let Some(rev) = rev {
        files_at(&repo, resolve(&repo, rev)?)?
    } else {
        etymon_repo::worktree::scan_files_with(repo.root(), repo.objects(), &repo.ignore()?)?
    };
    let needle = if ignore_case {
        pattern.to_lowercase()
    } else {
        pattern.to_string()
    };
    let mut matches = Vec::new();
    for (path, (oid, _)) in &files {
        if !paths.is_empty() && !paths.iter().any(|wanted| under(path, wanted)) {
            continue;
        }
        let bytes = repo.objects().read_blob(*oid)?;
        if bytes.contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (index, line) in text.lines().enumerate() {
            let haystack = if ignore_case {
                line.to_lowercase()
            } else {
                line.to_string()
            };
            if haystack.contains(&needle) {
                matches.push((path.clone(), index + 1, line.to_string()));
            }
        }
    }
    if json_output {
        let entries: Vec<Value> = matches
            .iter()
            .map(|(path, line, text)| {
                json!({
                    "path": String::from_utf8_lossy(path),
                    "line": line,
                    "text": text,
                })
            })
            .collect();
        json::emit(&json::value(
            "grep",
            json!({ "matches": entries, "count": matches.len() }),
        ))?;
        return Ok(());
    }
    for (path, line, text) in &matches {
        let path = String::from_utf8_lossy(path);
        if line_number {
            println!("{path}:{line}:{text}");
        } else {
            println!("{path}:{text}");
        }
    }
    if matches.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

/// Prints the patch or stat of one commit against its first parent.
pub(crate) fn print_commit(repo: &Repo, oid: Oid, stat: bool, color: bool) -> Result<()> {
    let Object::Commit(commit) = repo.read_object(oid)? else {
        return Ok(());
    };
    let diffs = match commit.parents.first() {
        Some(parent) => between(&files_at(repo, *parent)?, &files_at(repo, oid)?),
        None => between(&BTreeMap::new(), &files_at(repo, oid)?),
    };
    print_diffs(repo, &diffs, stat, false, color)
}
