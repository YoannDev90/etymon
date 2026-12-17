//! Plumbing commands for scripts: revisions, refs and paths.

use anyhow::{Result, bail};
use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_log::{Entry, EntryId, Log, Operation, validate_ref_name};
use etymon_refs::Head;
use etymon_repo::TreeCache;
use serde_json::json;

use crate::json;
use crate::semantic::{resolve, tree_of};
use crate::{actor, discover, now_seconds, remote};

/// Resolves a revision, or prints where the repository lives.
pub fn rev_parse(
    show_toplevel: bool,
    git_dir: bool,
    is_inside_work_tree: bool,
    short: bool,
    rev: Option<&str>,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    if show_toplevel {
        let root = repo
            .root()
            .canonicalize()
            .unwrap_or_else(|_| repo.root().to_path_buf());
        if json_output {
            json::emit(&json::value(
                "rev-parse",
                json!({ "path": root.display().to_string() }),
            ))?;
        } else {
            println!("{}", root.display());
        }
        return Ok(());
    }
    if git_dir {
        let path = etymon_repo::Repo::metadata_dir(repo.root())
            .canonicalize()
            .unwrap_or_else(|_| etymon_repo::Repo::metadata_dir(repo.root()));
        if json_output {
            json::emit(&json::value(
                "rev-parse",
                json!({ "path": path.display().to_string() }),
            ))?;
        } else {
            println!("{}", path.display());
        }
        return Ok(());
    }
    if is_inside_work_tree {
        if json_output {
            json::emit(&json::value("rev-parse", json!({ "inside": true })))?;
        } else {
            println!("true");
        }
        return Ok(());
    }
    let oid = resolve(&repo, rev.unwrap_or("HEAD"))?;
    let text = if short {
        oid.to_hex()[..12].to_string()
    } else {
        oid.to_hex()
    };
    if json_output {
        json::emit(&json::value(
            "rev-parse",
            json!({ "oid": oid.to_hex(), "short": short }),
        ))?;
    } else {
        println!("{text}");
    }
    Ok(())
}

fn git_mode(mode: EntryMode) -> &'static str {
    match mode {
        EntryMode::File => "100644",
        EntryMode::Executable => "100755",
        EntryMode::Symlink => "120000",
        EntryMode::Gitlink => "160000",
        EntryMode::Tree => "040000",
    }
}

/// Lists the paths in a tree (the HEAD tree by default).
pub fn ls_files(stage: bool, rev: Option<&str>, paths: &[String], json_output: bool) -> Result<()> {
    let repo = discover()?;
    let commit = resolve(&repo, rev.unwrap_or("HEAD"))?;
    let tree = tree_of(&repo, commit)?;
    let cache = TreeCache::open(etymon_repo::Repo::metadata_dir(repo.root()).join("trees-v1"))?;
    let files = cache.flatten(tree, repo.objects())?;
    let matches = |path: &[u8]| {
        paths.is_empty()
            || paths.iter().any(|wanted| {
                let wanted = wanted.as_bytes();
                path == wanted
                    || (path.starts_with(wanted) && path.get(wanted.len()) == Some(&b'/'))
            })
    };

    let mut entries: Vec<_> = files
        .iter()
        .filter(|(path, _)| matches(path))
        .map(|(path, (oid, mode))| (path.clone(), *oid, *mode))
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    if json_output {
        let entries: Vec<_> = entries
            .iter()
            .map(|(path, oid, mode)| {
                json!({
                    "path": String::from_utf8_lossy(path),
                    "oid": oid.to_hex(),
                    "mode": git_mode(*mode),
                })
            })
            .collect();
        json::emit(&json::value("ls-files", json!({ "files": entries })))?;
        return Ok(());
    }
    for (path, oid, mode) in entries {
        let path = String::from_utf8_lossy(&path);
        if stage {
            println!("{} {} 0\t{path}", git_mode(mode), oid.to_hex());
        } else {
            println!("{path}");
        }
    }
    Ok(())
}

/// Lists refs, optionally filtered by a substring and formatted.
pub fn for_each_ref(pattern: Option<&str>, format: Option<&str>, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let refs = etymon_refs::refs(&log);
    let mut entries: Vec<(&String, Oid)> = refs
        .iter()
        .filter(|(name, _)| pattern.is_none_or(|pattern| name.contains(pattern)))
        .map(|(name, oid)| (name, *oid))
        .collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));

    if json_output {
        let entries: Vec<_> = entries
            .iter()
            .map(|(name, oid)| json!({ "name": name, "oid": oid.to_hex() }))
            .collect();
        json::emit(&json::value("for-each-ref", json!({ "refs": entries })))?;
        return Ok(());
    }
    for (name, oid) in entries {
        let line = match format {
            Some(format) => format
                .replace("%(refname:short)", short_ref(name))
                .replace("%(refname)", name)
                .replace("%(objectname)", &oid.to_hex()),
            None => format!("{} {name}", oid.to_hex()),
        };
        println!("{line}");
    }
    Ok(())
}

fn short_ref(name: &str) -> &str {
    name.strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/tags/"))
        .unwrap_or(name)
}

/// Moves a ref through the log, with an optional old-value check.
pub fn update_ref(name: &str, new: &str, old: Option<&str>, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let mut log = Log::open(repo.log_dir())?;
    let state = log.state().clone();
    let name = if name == "HEAD" {
        match Head::read_or_default(&repo.head_path())? {
            Head::Symbolic(name) => name,
            Head::Detached(_) => bail!("HEAD is detached"),
        }
    } else {
        etymon_refs::full_ref_name(name).map_err(|error| anyhow::anyhow!("{error}"))?
    };
    validate_ref_name(&name)?;
    let current = state.refs.get(&name).copied().unwrap_or(Oid::ZERO);
    if let Some(old) = old {
        let expected = resolve(&repo, old)?;
        if current != expected {
            bail!("expected {expected}, found {current}");
        }
    }
    let new = resolve(&repo, new)?;
    let entry = Entry {
        previous: None,
        id: EntryId::now(),
        actor: actor(),
        epoch: state.epoch.max(1),
        sequence: state.sequence + 1,
        time: now_seconds(),
        operations: vec![Operation::RefUpdated {
            name: name.clone(),
            old: current,
            new,
        }],
    };
    remote::append(&mut log, entry)?;
    if json_output {
        json::emit(&json::value(
            "update-ref",
            json!({ "ref": name, "old": current.to_hex(), "new": new.to_hex() }),
        ))?;
    } else {
        println!("{name} {new}");
    }
    Ok(())
}

/// Reads or writes HEAD.
pub fn symbolic_ref(
    short: bool,
    name: Option<&str>,
    target: Option<&str>,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let path = repo.head_path();
    if let Some(target) = target {
        let name = name.unwrap_or("HEAD");
        if name != "HEAD" {
            bail!("only HEAD is symbolic in etymon");
        }
        let full = if target.starts_with("refs/") {
            target.to_string()
        } else {
            format!("refs/heads/{target}")
        };
        validate_ref_name(&full)?;
        Head::Symbolic(full.clone()).write(&path)?;
        if json_output {
            json::emit(&json::value("symbolic-ref", json!({ "ref": full })))?;
        } else {
            println!("{full}");
        }
        return Ok(());
    }

    let head = Head::read_or_default(&path)?;
    let Head::Symbolic(full) = head else {
        bail!("HEAD is detached");
    };
    let shown = if short {
        short_ref(&full).to_string()
    } else {
        full
    };
    if json_output {
        json::emit(&json::value("symbolic-ref", json!({ "ref": shown })))?;
    } else {
        println!("{shown}");
    }
    Ok(())
}

/// Reports which paths `.etymonignore` matches.
pub fn check_ignore(quiet: bool, paths: &[String], json_output: bool) -> Result<()> {
    let repo = discover()?;
    let ignore = repo.ignore()?;
    let ignored: Vec<&String> = paths
        .iter()
        .filter(|path| ignore.ignores_path(path.as_bytes()))
        .collect();
    if json_output {
        json::emit(&json::value(
            "check-ignore",
            json!({
                "ignored": ignored,
                "matched": !ignored.is_empty(),
            }),
        ))?;
    } else if !quiet {
        for path in &ignored {
            println!("{path}");
        }
    }
    if ignored.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}
