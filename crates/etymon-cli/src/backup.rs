//! Verified repository backup and restore.
//!
//! The unit is the durable `.etymon` state: the repository header, `HEAD`, the
//! ready list, the Git bridge sidecar, objects, dictionaries, the operation log
//! and the offline outbox. Caches, workspaces, sockets and lock files are
//! rebuildable or transient, so they are not part of a backup.
//!
//! Files are copied in a safe order for a live repository: references that can
//! name a future entry come first, then objects and dictionaries. A concurrent
//! writer can therefore add entries the backup does not see, but cannot make a
//! copied entry name an object the backup missed. The result is a valid prefix,
//! not a snapshot of one instant; stop the daemon for a point-in-time backup.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use etymon_daemon::{Request, Response};
use etymon_repo::Repo;
use serde_json::json;

use crate::{discover, json};

const MANIFEST_VERSION: &str = "etymon-backup: 1";
const MANIFEST: &str = "manifest";
const DATA: &str = "data";
const TOP_LEVEL_FILES: [&str; 4] = ["repo", "HEAD", "ready", "git"];
const TOP_LEVEL_DIRS: [&str; 5] = ["outbox", "log", "objects", "dicts", "submodules"];

/// Writes a verified backup of the current repository into `target`.
pub fn backup(target: &Path, stop_daemon: bool, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let metadata = Repo::metadata_dir(repo.root());
    let daemon_stopped = if stop_daemon {
        stop_local_daemon(&repo)?
    } else {
        false
    };
    let target = absolute(target)?;
    if target.starts_with(repo.root()) || repo.root().starts_with(&target) {
        bail!("the backup target must be outside the repository");
    }
    let _collection = repo.lock_gc_shared()?;
    prepare_target(&target)?;

    let mut files = Vec::new();
    for name in TOP_LEVEL_FILES {
        let path = metadata.join(name);
        if path.is_file() {
            files.push(PathBuf::from(name));
        }
    }
    for name in TOP_LEVEL_DIRS {
        let path = metadata.join(name);
        if path.is_dir() {
            walk(&path, Path::new(name), &mut files)?;
        }
    }
    files.sort();

    let mut entries = Vec::with_capacity(files.len());
    let mut bytes = 0u64;
    for relative in &files {
        let source = metadata.join(relative);
        let destination = target.join(DATA).join(relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        let (length, digest) = copy_hashed(&source, &destination)?;
        let name = relative
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("backup path is not UTF-8: {}", relative.display()))?;
        entries.push((name.to_string(), length, digest));
        bytes = bytes.saturating_add(length);
    }

    let mut body = String::new();
    for (path, length, digest) in &entries {
        body.push_str(&format!("{digest}\t{length}\t{path}\n"));
    }
    let digest = blake3::hash(body.as_bytes()).to_hex().to_string();
    let manifest = format!(
        "{MANIFEST_VERSION}\ncreated: {}\nentries: {}\nbytes: {bytes}\ndigest: {digest}\n\n{body}",
        crate::now_seconds(),
        entries.len(),
    );
    fs::write(target.join(MANIFEST), manifest)?;

    if json_output {
        json::emit(&json::value(
            "backup",
            json!({
                "entries": entries.len(),
                "bytes": bytes,
                "digest": digest,
                "daemon_stopped": daemon_stopped,
            }),
        ))?;
    } else {
        println!(
            "backed up {} files, {bytes} bytes, digest {digest}",
            entries.len()
        );
    }
    Ok(())
}

/// Restores a backup into an empty `target` directory and verifies every file.
pub fn restore(source: &Path, target: &Path, verify: bool, json_output: bool) -> Result<()> {
    let source = absolute(source)?;
    let target = absolute(target)?;
    let manifest = fs::read_to_string(source.join(MANIFEST))
        .with_context(|| format!("read backup manifest in {}", source.display()))?;
    let (header, body) = manifest
        .split_once("\n\n")
        .ok_or_else(|| anyhow::anyhow!("backup manifest has no body"))?;
    ensure!(
        field(header, "etymon-backup") == Some("1"),
        "unsupported backup manifest"
    );
    let expected_digest =
        field(header, "digest").ok_or_else(|| anyhow::anyhow!("backup manifest has no digest"))?;
    let actual_digest = blake3::hash(body.as_bytes()).to_hex().to_string();
    ensure!(
        expected_digest == actual_digest,
        "backup manifest digest does not match"
    );
    let expected_entries = parse_number(header, "entries")?;
    let expected_bytes = parse_number(header, "bytes")?;

    let metadata = target.join(".etymon");
    if metadata.exists() {
        let mut entries = fs::read_dir(&metadata)?;
        ensure!(
            entries.next().is_none(),
            "restore target already has .etymon content"
        );
    }

    let mut seen = BTreeSet::new();
    let mut verified = Vec::new();
    let mut bytes = 0u64;
    for line in body.lines() {
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split('\t');
        let digest = fields
            .next()
            .ok_or_else(|| anyhow::anyhow!("backup entry has no digest"))?;
        let length = fields
            .next()
            .ok_or_else(|| anyhow::anyhow!("backup entry has no length"))?
            .parse::<u64>()
            .context("backup entry length is not a number")?;
        let path = fields
            .next()
            .ok_or_else(|| anyhow::anyhow!("backup entry has no path"))?;
        ensure!(fields.next().is_none(), "backup entry has extra fields");
        ensure!(digest.len() == 64, "backup entry digest is not BLAKE3");
        let relative = safe_relative(Path::new(path))?;
        ensure!(
            seen.insert(relative.clone()),
            "backup lists {} twice",
            relative.display()
        );
        let stored = source.join(DATA).join(&relative);
        let actual = hash_file(&stored)?;
        ensure!(
            actual.0 == length,
            "backup file has the wrong length: {path}"
        );
        ensure!(
            actual.1 == digest,
            "backup file has the wrong digest: {path}"
        );
        bytes = bytes.saturating_add(length);
        verified.push((relative, stored));
    }
    ensure!(
        verified.len() as u64 == expected_entries,
        "backup entry count does not match"
    );
    ensure!(bytes == expected_bytes, "backup byte count does not match");

    fs::create_dir_all(&target)?;
    let staging = target.join(".etymon.restore");
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging)?;
    for (relative, stored) in &verified {
        let destination = staging.join(relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(stored, &destination)
            .with_context(|| format!("restore {}", relative.display()))?;
    }
    if metadata.exists() {
        fs::remove_dir(&metadata)?;
    }
    fs::rename(&staging, &metadata)?;

    if verify {
        let restored = Repo::open(&target).context("open the restored repository")?;
        crate::fsck::verify_in(&restored, 0).context("post-restore fsck failed")?;
    }

    let entries = verified.len() as u64;
    if json_output {
        json::emit(&json::value(
            "restore",
            json!({
                "entries": entries,
                "bytes": bytes,
                "digest": actual_digest,
                "verified": verify,
            }),
        ))?;
    } else {
        println!(
            "restored {entries} files, {bytes} bytes{}",
            if verify { ", fsck clean" } else { "" }
        );
    }
    Ok(())
}

fn field<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header.lines().find_map(|line| {
        let (key, value) = line.split_once(": ")?;
        (key == name).then_some(value)
    })
}

fn parse_number(header: &str, name: &str) -> Result<u64> {
    field(header, name)
        .ok_or_else(|| anyhow::anyhow!("backup manifest has no {name}"))?
        .parse()
        .with_context(|| format!("backup {name} is not a number"))
}

fn stop_local_daemon(repo: &Repo) -> Result<bool> {
    let socket = repo.socket_path();
    if !socket.exists() {
        return Ok(false);
    }
    match etymon_daemon::call(&socket, &Request::Shutdown) {
        Ok(Response::Bye) => {}
        Ok(Response::Error(message)) => bail!("cannot stop the daemon: {message}"),
        Ok(other) => bail!("unexpected response from the daemon: {other:?}"),
        Err(etymon_daemon::Error::Io(error))
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(false);
        }
        Err(error) => return Err(error.into()),
    }
    for _ in 0..250 {
        if !socket.exists() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    bail!("the daemon did not stop; the backup was not written")
}

fn prepare_target(target: &Path) -> Result<()> {
    if target.exists() {
        ensure!(target.is_dir(), "backup target is not a directory");
        ensure!(
            fs::read_dir(target)?.next().is_none(),
            "backup target is not empty"
        );
    } else {
        fs::create_dir_all(target)?;
    }
    fs::create_dir_all(target.join(DATA))?;
    Ok(())
}

fn walk(root: &Path, relative: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".lock") || name == "index" || name == "etyemond.sock" {
            continue;
        }
        let path = entry.path();
        let child = relative.join(&*name);
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            walk(&path, &child, files)?;
        } else if file_type.is_file() {
            files.push(child);
        }
    }
    Ok(())
}

fn copy_hashed(source: &Path, destination: &Path) -> Result<(u64, String)> {
    let mut reader = File::open(source).with_context(|| format!("read {}", source.display()))?;
    let mut writer =
        File::create(destination).with_context(|| format!("write {}", destination.display()))?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut length = 0u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        writer.write_all(&buffer[..read])?;
        length = length.saturating_add(read as u64);
    }
    writer.sync_all()?;
    Ok((length, hasher.finalize().to_hex().to_string()))
}

fn hash_file(path: &Path) -> Result<(u64, String)> {
    let mut reader = File::open(path).with_context(|| format!("read {}", path.display()))?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut length = 0u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        length = length.saturating_add(read as u64);
    }
    Ok((length, hasher.finalize().to_hex().to_string()))
}

fn safe_relative(path: &Path) -> Result<PathBuf> {
    ensure!(!path.as_os_str().is_empty(), "backup entry path is empty");
    ensure!(path.is_relative(), "backup entry path is absolute");
    ensure!(
        !path.components().any(|component| matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )),
        "backup entry path escapes the repository: {}",
        path.display()
    );
    Ok(path.to_path_buf())
}

fn absolute(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}
