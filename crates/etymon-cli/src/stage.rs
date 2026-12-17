//! The staging area: `.etymon/stage`.
//!
//! A staged entry is a blob or a deletion relative to the HEAD tree. `commit`
//! uses the stage when it is not empty; with an empty stage it keeps the
//! commit-all behaviour of the worktree.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;

use anyhow::{Context, Result, bail};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_diff::text::{LineChange, changes, split_lines};
use etymon_log::Log;
use etymon_refs::Head;
use etymon_repo::tree_builder::Change;
use etymon_repo::worktree::ObjectStore;
use etymon_repo::{PathChanges, Repo};
use serde_json::{Value, json};

use crate::diff::{FileMap, PathDiff, between, files_at, files_at_tree, under};
use crate::semantic::resolve;

/// One staged path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageEntry {
    /// The blob and mode the path should have.
    Put {
        /// Blob identifier.
        oid: Oid,
        /// File mode.
        mode: EntryMode,
    },
    /// The path should be removed.
    Delete,
}

/// The staged entries.
#[derive(Clone, Debug, Default)]
pub struct Stage {
    pub(crate) entries: BTreeMap<Vec<u8>, StageEntry>,
}

impl Stage {
    /// Reads `.etymon/stage`; a missing file is an empty stage.
    pub fn read(repo: &Repo) -> Result<Self> {
        let path = stage_path(repo);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        let value: Value =
            serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))?;
        let mut entries = BTreeMap::new();
        for entry in value["entries"].as_array().cloned().unwrap_or_default() {
            let path = entry["path"]
                .as_str()
                .context("entry path")?
                .as_bytes()
                .to_vec();
            if entry["delete"].as_bool().unwrap_or(false) {
                entries.insert(path, StageEntry::Delete);
            } else {
                let oid = Oid::from_hex(entry["oid"].as_str().context("entry oid")?)?;
                let mode = EntryMode::from_byte(entry["mode"].as_u64().unwrap_or(0) as u8)?;
                entries.insert(path, StageEntry::Put { oid, mode });
            }
        }
        Ok(Self { entries })
    }

    /// Writes the stage.
    pub fn write(&self, repo: &Repo) -> Result<()> {
        let entries: Vec<Value> = self
            .entries
            .iter()
            .map(|(path, entry)| match entry {
                StageEntry::Put { oid, mode } => json!({
                    "path": String::from_utf8_lossy(path),
                    "oid": oid.to_hex(),
                    "mode": mode.as_byte(),
                }),
                StageEntry::Delete => json!({
                    "path": String::from_utf8_lossy(path),
                    "delete": true,
                }),
            })
            .collect();
        let bytes = serde_json::to_vec(&json!({"version": 1, "entries": entries}))?;
        etymon_storage::atomic_write(&stage_path(repo), &bytes)?;
        Ok(())
    }

    /// Returns true when nothing is staged.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Removes the stage file.
    pub fn clear(repo: &Repo) -> Result<()> {
        match fs::remove_file(stage_path(repo)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// The changes relative to the HEAD tree.
    #[must_use]
    pub fn changes(&self) -> PathChanges {
        self.entries
            .iter()
            .map(|(path, entry)| {
                let change = match entry {
                    StageEntry::Put { oid, mode } => Change::Put {
                        oid: *oid,
                        mode: *mode,
                    },
                    StageEntry::Delete => Change::Delete,
                };
                (path.clone(), change)
            })
            .collect()
    }
}

fn stage_path(repo: &Repo) -> std::path::PathBuf {
    Repo::metadata_dir(repo.root()).join("stage")
}

fn head_tree(repo: &Repo) -> Result<Option<Oid>> {
    let log = Log::open(repo.log_dir())?;
    let Some(commit) = Head::read_or_default(&repo.head_path())?.resolve(&log) else {
        return Ok(None);
    };
    match repo.read_object(commit)? {
        Object::Commit(commit) => Ok(Some(commit.tree)),
        _ => bail!("{commit} is not a commit"),
    }
}

fn entry(change: Change) -> StageEntry {
    match change {
        Change::Put { oid, mode } => StageEntry::Put { oid, mode },
        Change::Delete => StageEntry::Delete,
    }
}

fn mode_of(metadata: &fs::Metadata) -> EntryMode {
    if metadata.file_type().is_symlink() {
        EntryMode::Symlink
    } else if metadata.permissions().mode() & 0o111 != 0 {
        EntryMode::Executable
    } else {
        EntryMode::File
    }
}

/// Stages paths, or every change with `-A`.
pub fn add(repo: &Repo, paths: &[String], all: bool, patch: bool) -> Result<()> {
    if patch {
        if paths.is_empty() {
            bail!("add --patch needs a path");
        }
        let mut stage = Stage::read(repo)?;
        for path in paths {
            add_patch(repo, &mut stage, path)?;
        }
        stage.write(repo)?;
        return Ok(());
    }

    let all = all || paths.is_empty() || paths.iter().any(|path| path == "." || path == "./");
    if !all && paths.is_empty() {
        bail!("nothing specified; pass a path or -A");
    }
    let base = head_tree(repo)?;
    let changes =
        etymon_repo::worktree::diff_with(repo.root(), base, repo.objects(), &repo.ignore()?)?;
    let mut stage = Stage::read(repo)?;
    let mut count = 0;
    for (path, change) in changes {
        if all || paths.iter().any(|wanted| under(&path, wanted)) {
            stage.entries.insert(path, entry(change));
            count += 1;
        }
    }
    stage.write(repo)?;
    println!("staged {count} path(s)");
    Ok(())
}

/// Stages the removal of paths, or only unstages them with `--cached`.
pub fn rm(repo: &Repo, paths: &[String], cached: bool) -> Result<()> {
    let base = head_tree(repo)?;
    let files = match base {
        Some(tree) => files_at_tree(repo, tree)?,
        None => BTreeMap::new(),
    };
    let mut stage = Stage::read(repo)?;
    let mut removed = 0;
    for wanted in paths {
        let tracked: Vec<Vec<u8>> = files
            .keys()
            .filter(|path| under(path, wanted))
            .cloned()
            .collect();
        let staged: Vec<Vec<u8>> = stage
            .entries
            .keys()
            .filter(|path| under(path, wanted))
            .cloned()
            .collect();
        if tracked.is_empty() && staged.is_empty() {
            bail!("{wanted} is not tracked");
        }
        for path in tracked {
            if !cached {
                let full = repo.root().join(OsStr::from_bytes(&path));
                match fs::remove_file(&full) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            stage.entries.insert(path, StageEntry::Delete);
            removed += 1;
        }
        for path in staged {
            if !files.contains_key(&path) {
                stage.entries.remove(&path);
            }
        }
    }
    stage.write(repo)?;
    println!("removed {removed} path(s)");
    Ok(())
}

/// Renames a file and stages both sides.
pub fn mv(repo: &Repo, from: &str, to: &str) -> Result<()> {
    let full_from = repo.root().join(from);
    let full_to = repo.root().join(to);
    if !full_from.exists() {
        bail!("{from} does not exist");
    }
    if full_to.exists() {
        bail!("{to} already exists");
    }
    if let Some(parent) = full_to.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(&full_from, &full_to)?;
    let mut stage = Stage::read(repo)?;
    stage
        .entries
        .insert(from.as_bytes().to_vec(), StageEntry::Delete);
    let metadata = fs::symlink_metadata(&full_to)?;
    let mode = mode_of(&metadata);
    let content = if metadata.file_type().is_symlink() {
        fs::read_link(&full_to)?.as_os_str().as_bytes().to_vec()
    } else {
        fs::read(&full_to)?
    };
    let oid = repo.write_object(&Object::Blob(content))?;
    stage
        .entries
        .insert(to.as_bytes().to_vec(), StageEntry::Put { oid, mode });
    stage.write(repo)?;
    Ok(())
}

fn add_patch(repo: &Repo, stage: &mut Stage, path: &str) -> Result<()> {
    let base = head_tree(repo)?;
    let files = match base {
        Some(tree) => files_at_tree(repo, tree)?,
        None => BTreeMap::new(),
    };
    let old = match files.get(path.as_bytes()) {
        Some((oid, _)) => repo.objects().read_blob(*oid)?,
        None => Vec::new(),
    };
    let full = repo.root().join(path);
    let metadata = fs::symlink_metadata(&full).ok();
    if metadata.is_none() {
        if old.is_empty() {
            bail!("{path} is not tracked and does not exist");
        }
        stage
            .entries
            .insert(path.as_bytes().to_vec(), StageEntry::Delete);
        return Ok(());
    }
    let metadata = metadata.expect("checked");
    let new = if metadata.file_type().is_symlink() {
        fs::read_link(&full)?.as_os_str().as_bytes().to_vec()
    } else if metadata.is_file() {
        fs::read(&full)?
    } else {
        bail!("{path} is not a file");
    };

    let old_lines = split_lines(&old);
    let new_lines = split_lines(&new);
    let hunks = changes(&old_lines, &new_lines);
    if hunks.is_empty() {
        return Ok(());
    }

    let mut selected = vec![true; hunks.len()];
    let mut all = false;
    let mut none = false;
    for (index, hunk) in hunks.iter().enumerate() {
        if all {
            continue;
        }
        if none {
            selected[index] = false;
            continue;
        }
        print_hunk(index, hunk, &old_lines);
        print!("Apply this hunk [y,n,a,d,q]? ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        match answer.trim() {
            "y" | "yes" => {}
            "a" | "all" => all = true,
            "d" | "none" => {
                none = true;
                selected[index] = false;
            }
            "q" | "quit" => bail!("aborted"),
            _ => selected[index] = false,
        }
    }

    let mut content = Vec::new();
    let mut cursor = 0;
    for (hunk, keep) in hunks.iter().zip(selected) {
        content.extend(old_lines[cursor..hunk.base.start].concat());
        if keep {
            content.extend(hunk.lines.concat());
        } else {
            content.extend(old_lines[hunk.base.clone()].concat());
        }
        cursor = hunk.base.end;
    }
    content.extend(old_lines[cursor..].concat());

    let mode = mode_of(&metadata);
    let oid = repo.write_object(&Object::Blob(content))?;
    stage
        .entries
        .insert(path.as_bytes().to_vec(), StageEntry::Put { oid, mode });
    Ok(())
}

fn print_hunk(index: usize, hunk: &LineChange, old_lines: &[Vec<u8>]) {
    println!("@@ hunk {} @@", index + 1);
    for line in &old_lines[hunk.base.clone()] {
        print!("-{}", String::from_utf8_lossy(line));
        if !line.ends_with(b"\n") {
            println!();
        }
    }
    for line in &hunk.lines {
        print!("+{}", String::from_utf8_lossy(line));
        if !line.ends_with(b"\n") {
            println!();
        }
    }
}

/// The staged changes as a diff against `rev` (HEAD by default).
pub fn diff(repo: &Repo, rev: &str) -> Result<Vec<PathDiff>> {
    let base = resolve(repo, rev)?;
    let old = files_at(repo, base)?;
    let stage = Stage::read(repo)?;
    let mut new: FileMap = old.clone();
    for (path, entry) in &stage.entries {
        match entry {
            StageEntry::Put { oid, mode } => {
                new.insert(path.clone(), (*oid, *mode));
            }
            StageEntry::Delete => {
                new.remove(path);
            }
        }
    }
    Ok(between(&old, &new))
}
