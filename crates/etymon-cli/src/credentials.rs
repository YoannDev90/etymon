//! Tokens discovered from the environment, a file, or the repository store.

use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use etymon_repo::Repo;
use etymon_storage::atomic_write;

use crate::remote_url::RemoteAddress;

const HEADER: &str = "etymon-credentials 1";

/// Returns the token for a remote, from `ETYMON_TOKEN`, `ETYMON_TOKEN_FILE`, or
/// the repository's credentials file.
pub fn resolve(remote: &RemoteAddress) -> Result<Option<String>> {
    if let Ok(token) = std::env::var("ETYMON_TOKEN") {
        return non_empty(token, "ETYMON_TOKEN");
    }
    if let Ok(path) = std::env::var("ETYMON_TOKEN_FILE") {
        return read_token_file(Path::new(&path)).map(Some);
    }
    let Ok(repo) = crate::discover() else {
        return Ok(None);
    };
    get(&repo, &remote.to_string())
}

/// Reads a token file and refuses one that other users can read.
pub fn read_token_file(path: &Path) -> Result<String> {
    let metadata =
        fs::metadata(path).with_context(|| format!("read token file {}", path.display()))?;
    if metadata.permissions().mode() & 0o077 != 0 {
        bail!(
            "token file {} is readable by group or others; chmod 600 it",
            path.display()
        );
    }
    let token =
        fs::read_to_string(path).with_context(|| format!("read token file {}", path.display()))?;
    non_empty(token.trim().to_string(), &path.display().to_string())?
        .ok_or_else(|| anyhow::anyhow!("token file {} is empty", path.display()))
}

fn non_empty(token: String, source: &str) -> Result<Option<String>> {
    let token = token.trim();
    if token.is_empty() {
        return Ok(None);
    }
    if token.contains(char::is_whitespace) {
        bail!("{source} contains whitespace");
    }
    Ok(Some(token.to_string()))
}

/// Returns a stored token for a canonical remote key.
pub fn get(repo: &Repo, key: &str) -> Result<Option<String>> {
    let entries = read(repo)?;
    Ok(entries
        .into_iter()
        .find(|(name, _)| name == key)
        .map(|(_, token)| token))
}

/// Stores a token under a canonical remote key.
pub fn set(repo: &Repo, key: &str, token: &str) -> Result<()> {
    validate(key, token)?;
    let mut entries = read(repo)?;
    entries.retain(|(name, _)| name != key);
    entries.push((key.to_string(), token.to_string()));
    entries.sort();
    write(repo, &entries)
}

/// Removes a stored token.
pub fn remove(repo: &Repo, key: &str) -> Result<bool> {
    let mut entries = read(repo)?;
    let before = entries.len();
    entries.retain(|(name, _)| name != key);
    if entries.len() == before {
        return Ok(false);
    }
    write(repo, &entries)?;
    Ok(true)
}

/// Reads one token from stdin for `remote login`.
pub fn token_from_stdin() -> Result<String> {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        bail!("pipe the token on stdin, or set ETYMON_TOKEN or ETYMON_TOKEN_FILE");
    }
    let mut token = String::new();
    std::io::stdin().read_to_string(&mut token)?;
    non_empty(token, "stdin")?.ok_or_else(|| anyhow::anyhow!("stdin is empty"))
}

fn validate(key: &str, token: &str) -> Result<()> {
    if key.is_empty() || token.is_empty() || token.contains(char::is_whitespace) {
        bail!("invalid credential");
    }
    Ok(())
}

fn path(repo: &Repo) -> PathBuf {
    Repo::metadata_dir(repo.root()).join("credentials")
}

fn read(repo: &Repo) -> Result<Vec<(String, String)>> {
    let path = path(repo);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    if fs::metadata(&path)?.permissions().mode() & 0o077 != 0 {
        bail!(
            "credentials file {} is readable by group or others; chmod 600 it",
            path.display()
        );
    }
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        bail!("{} has an unknown format", path.display());
    }
    let mut entries = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (key, token) = line
            .split_once(' ')
            .ok_or_else(|| anyhow::anyhow!("malformed credentials line"))?;
        validate(key, token)?;
        entries.push((key.to_string(), token.to_string()));
    }
    Ok(entries)
}

fn write(repo: &Repo, entries: &[(String, String)]) -> Result<()> {
    let mut text = String::from(HEADER);
    text.push('\n');
    for (key, token) in entries {
        text.push_str(key);
        text.push(' ');
        text.push_str(token);
        text.push('\n');
    }
    let path = path(repo);
    atomic_write(&path, text.as_bytes())?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_stored_under_one_key_and_are_private() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = Repo::init(dir.path()).expect("repo");
        let key = "https://example.com:443/v1/repos/demo";
        set(&repo, key, "secret").expect("set");
        assert_eq!(get(&repo, key).expect("get").as_deref(), Some("secret"));
        let path = path(&repo);
        assert_eq!(
            fs::metadata(path).expect("metadata").permissions().mode() & 0o777,
            0o600
        );
        assert!(remove(&repo, key).expect("remove"));
        assert_eq!(get(&repo, key).expect("get"), None);
    }

    #[test]
    fn token_files_must_be_private() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("token");
        fs::write(&path, "secret\n").expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("mode");
        assert!(read_token_file(&path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("mode");
        assert_eq!(read_token_file(&path).expect("read"), "secret");
    }
}
