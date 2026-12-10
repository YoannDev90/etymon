//! Repository-level synchronisation with a remote object plane.
//!
//! The object plane already moves immutable objects. This module adds the one
//! mutable thing a repository needs: a canonical refs document, read and replaced
//! with an ETag precondition. Objects are uploaded before the refs move, so a
//! remote never advertises a commit whose tree it cannot serve.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use etymon_cas::Client;
use etymon_core::hash::{decode_object, encode_object};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_log::{Entry, EntryId, Log, Operation, validate_ref_name};
use etymon_refs::Head;
use etymon_repo::{Repo, materialize_fresh};
use etymon_storage::atomic_write;

use crate::{actor, cas, discover, now_seconds, remote};

const REMOTES_HEADER: &str = "etymon-remotes 1";

/// Clones a remote into an empty directory.
#[allow(clippy::too_many_arguments)]
pub fn clone(
    server: &str,
    directory: &Path,
    branch: Option<&str>,
    tls_ca: Option<PathBuf>,
    tls_server_name: Option<String>,
    json_output: bool,
) -> Result<()> {
    ensure_empty(directory)?;
    let client = cas::client(cas::parse_server(server)?, tls_ca, tls_server_name)?;
    let advertised = client.refs().context("read remote refs")?;
    if advertised.refs.is_empty() {
        bail!("remote {server} has no refs");
    }
    for name in advertised.refs.keys() {
        validate_ref_name(name)?;
    }
    let heads: Vec<String> = advertised
        .refs
        .keys()
        .filter_map(|name| name.strip_prefix("refs/heads/").map(str::to_string))
        .collect();
    let branch = match branch {
        Some(branch) => {
            if !heads.iter().any(|head| head == branch) {
                bail!("remote has no branch {branch}");
            }
            branch.to_string()
        }
        None if heads.iter().any(|head| head == "main") => "main".to_string(),
        None => heads
            .first()
            .cloned()
            .ok_or_else(|| anyhow!("remote has no branch to check out"))?,
    };

    let repo = Repo::init(directory)?;
    let tips: Vec<Oid> = advertised.refs.values().copied().collect();
    let downloaded = download_objects(&client, &repo, &tips)?;

    let updates: Vec<(String, Oid, Oid)> = advertised
        .refs
        .iter()
        .map(|(name, oid)| (name.clone(), Oid::ZERO, *oid))
        .collect();
    let mut log = Log::open(repo.log_dir())?;
    append_updates(&mut log, updates, false)?;

    let ref_name = format!("refs/heads/{branch}");
    let commit_oid = *advertised
        .refs
        .get(&ref_name)
        .ok_or_else(|| anyhow!("remote has no {ref_name}"))?;
    let Object::Commit(commit) = repo.read_object(commit_oid)? else {
        bail!("{ref_name} does not point at a commit");
    };
    Head::Symbolic(ref_name.clone()).write(&repo.head_path())?;
    materialize_fresh(commit.tree, directory, repo.objects())
        .with_context(|| format!("materialize {}", directory.display()))?;
    write_remote(&repo, "origin", server)?;

    if json_output {
        crate::json::emit(&crate::json::value(
            "clone",
            serde_json::json!({
                "remote": server,
                "path": directory.display().to_string(),
                "branch": branch,
                "refs": advertised.refs.len(),
                "objects": downloaded,
            }),
        ))?;
    } else {
        println!(
            "cloned {} refs and {downloaded} objects from {server} into {} (branch {branch})",
            advertised.refs.len(),
            directory.display()
        );
    }
    Ok(())
}

/// Fetches remote branches into `refs/remotes/<remote>/` and remote tags.
pub fn fetch(
    server: Option<&str>,
    remote_name: &str,
    force: bool,
    tls_ca: Option<PathBuf>,
    tls_server_name: Option<String>,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let server = remote_addr(&repo, server, remote_name)?;
    let client = cas::client(cas::parse_server(&server)?, tls_ca, tls_server_name)?;
    let updated = fetch_into(&repo, &client, remote_name, force)?;
    if json_output {
        crate::json::emit(&crate::json::value(
            "fetch",
            serde_json::json!({
                "remote": remote_name,
                "server": server,
                "updated": updated,
            }),
        ))?;
    } else if updated.is_empty() {
        println!("already up to date");
    } else {
        for name in &updated {
            println!("updated {name}");
        }
    }
    Ok(())
}

/// Pushes the current branch, or `branch`, to a remote.
#[allow(clippy::too_many_arguments)]
pub fn push(
    server: Option<&str>,
    remote_name: &str,
    branch: Option<&str>,
    force: bool,
    tags: bool,
    tls_ca: Option<PathBuf>,
    tls_server_name: Option<String>,
    verify: bool,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let server = remote_addr(&repo, server, remote_name)?;
    let log = Log::open(repo.log_dir())?;

    let branch = match branch {
        Some(branch) => branch.to_string(),
        None => Head::read_or_default(&repo.head_path())?
            .branch()
            .ok_or_else(|| anyhow!("HEAD is detached; pass --branch"))?
            .to_string(),
    };
    let client = cas::client(cas::parse_server(&server)?, tls_ca, tls_server_name)?;
    let ref_name = format!("refs/heads/{branch}");
    validate_ref_name(&ref_name)?;
    let local = *log
        .state()
        .refs
        .get(&ref_name)
        .ok_or_else(|| anyhow!("{ref_name} does not exist"))?;

    let local_tags: BTreeMap<String, Oid> = if tags {
        log.state()
            .refs
            .iter()
            .filter(|(name, _)| name.starts_with("refs/tags/"))
            .map(|(name, oid)| (name.clone(), *oid))
            .collect()
    } else {
        BTreeMap::new()
    };

    let mut advertised = client.refs().context("read remote refs")?;
    let old = advertised.refs.get(&ref_name).copied().unwrap_or(Oid::ZERO);
    if !force && old != Oid::ZERO && !repo.objects().contains(old) {
        bail!("remote {branch} has commits this repository does not; run `etymon fetch` first");
    }
    check_fast_forward(&repo, old, local, force)?;
    check_tags(&advertised.refs, &local_tags, force)?;

    let moved_tags: Vec<&str> = local_tags
        .iter()
        .filter(|(name, oid)| advertised.refs.get(*name) != Some(*oid))
        .map(|(name, _)| name.as_str())
        .collect();
    if old == local && moved_tags.is_empty() {
        if json_output {
            crate::json::emit(&crate::json::value(
                "push",
                serde_json::json!({
                    "remote": remote_name,
                    "server": server,
                    "branch": branch,
                    "old": old.to_hex(),
                    "new": local.to_hex(),
                    "objects": 0,
                    "tags": 0,
                    "up_to_date": true,
                }),
            ))?;
        } else {
            println!(
                "everything up to date: {branch} is {} on {remote_name}",
                short(local)
            );
        }
        return Ok(());
    }

    crate::hooks::aborting(
        &crate::hooks::runner(&repo),
        "pre-push",
        repo.root(),
        &[remote_name.to_string(), server.clone()],
        &[
            ("ETYMON_BRANCH", branch.clone()),
            ("ETYMON_PUSH_OLD", old.to_hex()),
            ("ETYMON_PUSH_NEW", local.to_hex()),
            ("ETYMON_PUSH_TAGS", moved_tags.join(",")),
        ],
        verify,
    )?;

    let mut tips = vec![local];
    tips.extend(local_tags.values().copied());
    let objects = collect_objects(&repo, &tips)?;
    let uploaded = upload_objects(&client, &repo, &objects)?;

    let mut next = advertised.refs.clone();
    next.insert(ref_name.clone(), local);
    for (name, oid) in &local_tags {
        next.insert(name.clone(), *oid);
    }
    for attempt in 0..5 {
        match client.put_refs(&next, &advertised.etag) {
            Ok(_) => {
                update_tracking(&repo, remote_name, &branch, local)?;
                if json_output {
                    crate::json::emit(&crate::json::value(
                        "push",
                        serde_json::json!({
                            "remote": remote_name,
                            "server": server,
                            "branch": branch,
                            "old": old.to_hex(),
                            "new": local.to_hex(),
                            "objects": uploaded,
                            "tags": local_tags.len(),
                            "up_to_date": false,
                        }),
                    ))?;
                } else {
                    println!(
                        "pushed {branch} to {remote_name}: {} -> {} ({uploaded} objects)",
                        short(old),
                        short(local)
                    );
                }
                return Ok(());
            }
            Err(etymon_cas::http::Error::Status { status: 409, .. }) if attempt < 4 => {
                advertised = client.refs().context("read remote refs after a conflict")?;
                let fresh = advertised.refs.get(&ref_name).copied().unwrap_or(Oid::ZERO);
                if !force && fresh != Oid::ZERO && !repo.objects().contains(fresh) {
                    bail!(
                        "remote {branch} has commits this repository does not; run `etymon fetch` first"
                    );
                }
                check_fast_forward(&repo, fresh, local, force)?;
                check_tags(&advertised.refs, &local_tags, force)?;
                next = advertised.refs.clone();
                next.insert(ref_name.clone(), local);
                for (name, oid) in &local_tags {
                    next.insert(name.clone(), *oid);
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    bail!("remote refs kept moving; retry the push")
}

/// Fetches the remote branch, then integrates it into the current branch.
#[allow(clippy::too_many_arguments)]
pub fn pull(
    server: Option<&str>,
    remote_name: &str,
    branch: Option<&str>,
    force: bool,
    tls_ca: Option<PathBuf>,
    tls_server_name: Option<String>,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let server = remote_addr(&repo, server, remote_name)?;
    let client = cas::client(cas::parse_server(&server)?, tls_ca, tls_server_name)?;
    fetch_into(&repo, &client, remote_name, force)?;

    let branch = match branch {
        Some(branch) => branch.to_string(),
        None => Head::read_or_default(&repo.head_path())?
            .branch()
            .ok_or_else(|| anyhow!("HEAD is detached; pass --branch"))?
            .to_string(),
    };
    let tracking = format!("refs/remotes/{remote_name}/{branch}");
    if !Log::open(repo.log_dir())?
        .state()
        .refs
        .contains_key(&tracking)
    {
        bail!("remote has no branch {branch}");
    }
    crate::history::integrate(&tracking, force)?;
    if json_output {
        crate::json::emit(&crate::json::value(
            "pull",
            serde_json::json!({
                "remote": remote_name,
                "server": server,
                "branch": branch,
                "merged": true,
            }),
        ))?;
    } else {
        println!("pulled {branch} from {remote_name}");
    }
    Ok(())
}

fn fetch_into(repo: &Repo, client: &Client, remote_name: &str, force: bool) -> Result<Vec<String>> {
    let advertised = client.refs().context("read remote refs")?;
    let tips: Vec<Oid> = advertised.refs.values().copied().collect();
    download_objects(client, repo, &tips)?;

    let log = Log::open(repo.log_dir())?;
    let mut updates = Vec::new();
    for (name, oid) in &advertised.refs {
        if let Some(branch) = name.strip_prefix("refs/heads/") {
            let local = format!("refs/remotes/{remote_name}/{branch}");
            let old = log.state().refs.get(&local).copied().unwrap_or(Oid::ZERO);
            updates.push((local, old, *oid));
        } else if name.starts_with("refs/tags/") {
            let old = log.state().refs.get(name).copied().unwrap_or(Oid::ZERO);
            if old != Oid::ZERO && old != *oid && !force {
                bail!("tag {name} moved on the remote; fetch with --force to replace it");
            }
            updates.push((name.clone(), old, *oid));
        }
    }
    let updated: Vec<String> = updates
        .iter()
        .filter(|(_, old, new)| old != new)
        .map(|(name, _, _)| name.clone())
        .collect();
    let mut log = Log::open(repo.log_dir())?;
    append_updates(&mut log, updates, true)?;
    Ok(updated)
}

fn update_tracking(repo: &Repo, remote_name: &str, branch: &str, oid: Oid) -> Result<()> {
    let name = format!("refs/remotes/{remote_name}/{branch}");
    validate_ref_name(&name)?;
    let mut log = Log::open(repo.log_dir())?;
    let old = log.state().refs.get(&name).copied().unwrap_or(Oid::ZERO);
    if old != oid {
        append_updates(&mut log, vec![(name, old, oid)], true)?;
    }
    Ok(())
}

fn append_updates(log: &mut Log, updates: Vec<(String, Oid, Oid)>, via_daemon: bool) -> Result<()> {
    let operations: Vec<Operation> = updates
        .into_iter()
        .filter(|(_, old, new)| old != new)
        .map(|(name, old, new)| {
            validate_ref_name(&name)?;
            Ok(Operation::RefUpdated { name, old, new })
        })
        .collect::<Result<_>>()?;
    if operations.is_empty() {
        return Ok(());
    }
    let entry = Entry {
        previous: None,
        id: EntryId::now(),
        actor: actor(),
        epoch: log.state().epoch.max(1),
        sequence: log.state().sequence + 1,
        time: now_seconds(),
        operations,
    };
    if via_daemon {
        remote::append(log, entry)
    } else {
        log.append_exclusive(entry)?;
        crate::audit::maybe_checkpoint(log)?;
        Ok(())
    }
}

fn check_tags(
    remote: &BTreeMap<String, Oid>,
    local: &BTreeMap<String, Oid>,
    force: bool,
) -> Result<()> {
    for (name, oid) in local {
        if let Some(remote) = remote.get(name)
            && remote != oid
            && !force
        {
            bail!("tag {name} differs on the remote; pass --force to replace it");
        }
    }
    Ok(())
}

fn check_fast_forward(repo: &Repo, old: Oid, new: Oid, force: bool) -> Result<()> {
    if old == Oid::ZERO || old == new || force {
        return Ok(());
    }
    let graph = repo.commit_graph(&[old, new])?;
    if !graph.is_ancestor(old, new) {
        bail!("push would not be a fast-forward; pass --force to replace the remote branch");
    }
    Ok(())
}

fn collect_objects(repo: &Repo, tips: &[Oid]) -> Result<BTreeSet<Oid>> {
    let mut seen = BTreeSet::new();
    let mut stack: Vec<Oid> = tips.to_vec();
    while let Some(oid) = stack.pop() {
        if !seen.insert(oid) {
            continue;
        }
        stack.extend(children(&repo.read_object(oid)?));
    }
    Ok(seen)
}

fn download_objects(client: &Client, repo: &Repo, tips: &[Oid]) -> Result<usize> {
    let mut seen = BTreeSet::new();
    let mut stack: Vec<Oid> = tips.to_vec();
    let mut downloaded = 0;
    while let Some(oid) = stack.pop() {
        if !seen.insert(oid) {
            continue;
        }
        if repo.objects().contains(oid) {
            stack.extend(children(&repo.read_object(oid)?));
            continue;
        }
        let bytes = client
            .download(oid)
            .with_context(|| format!("fetch {oid}"))?;
        let (kind, payload) = decode_object(&bytes)?;
        repo.objects().write_raw(kind, payload)?;
        downloaded += 1;
        stack.extend(children(&Object::decode(kind, payload)?));
    }
    Ok(downloaded)
}

fn upload_objects(client: &Client, repo: &Repo, objects: &BTreeSet<Oid>) -> Result<usize> {
    let mut uploaded = 0;
    for oid in objects {
        if client.has(*oid)? {
            continue;
        }
        let (kind, payload) = repo.objects().read_raw(*oid)?;
        let bytes = encode_object(kind, &payload);
        client.put_resumable(*oid, &bytes, 8 << 20)?;
        uploaded += 1;
    }
    Ok(uploaded)
}

fn children(object: &Object) -> Vec<Oid> {
    match object {
        Object::Commit(commit) => {
            let mut children = commit.parents.clone();
            children.push(commit.tree);
            children
        }
        Object::Tree(tree) => tree
            .entries()
            .iter()
            .filter(|entry| entry.mode != EntryMode::Gitlink)
            .map(|entry| entry.oid)
            .collect(),
        Object::Tag(tag) => vec![tag.object],
        Object::Blob(_) => Vec::new(),
    }
}

fn remote_addr(repo: &Repo, server: Option<&str>, remote_name: &str) -> Result<String> {
    validate_ref_name(&format!("refs/remotes/{remote_name}/x"))?;
    match server {
        Some(server) => Ok(server.to_string()),
        None => read_remote(repo, remote_name)?.ok_or_else(|| {
            anyhow!("no remote {remote_name}; pass --server or add it to .etymon/remotes")
        }),
    }
}

fn remotes_path(repo: &Repo) -> PathBuf {
    Repo::metadata_dir(repo.root()).join("remotes")
}

fn read_remotes(repo: &Repo) -> Result<BTreeMap<String, String>> {
    let path = remotes_path(repo);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(BTreeMap::new());
        }
        Err(error) => return Err(error.into()),
    };
    let mut lines = text.lines();
    if lines.next() != Some(REMOTES_HEADER) {
        bail!("{} has an unknown format", path.display());
    }
    let mut remotes = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, address) = line
            .split_once(' ')
            .ok_or_else(|| anyhow!("malformed remote line {line:?}"))?;
        if name.is_empty()
            || address.is_empty()
            || remotes
                .insert(name.to_string(), address.to_string())
                .is_some()
        {
            bail!("malformed remote line {line:?}");
        }
    }
    Ok(remotes)
}

fn read_remote(repo: &Repo, name: &str) -> Result<Option<String>> {
    Ok(read_remotes(repo)?.remove(name))
}

fn write_remote(repo: &Repo, name: &str, address: &str) -> Result<()> {
    if name.is_empty() || address.is_empty() || address.contains(char::is_whitespace) {
        bail!("invalid remote {name:?} {address:?}");
    }
    let mut remotes = read_remotes(repo)?;
    remotes.insert(name.to_string(), address.to_string());
    let mut text = String::from(REMOTES_HEADER);
    text.push('\n');
    for (name, address) in remotes {
        text.push_str(&name);
        text.push(' ');
        text.push_str(&address);
        text.push('\n');
    }
    atomic_write(&remotes_path(repo), text.as_bytes())?;
    Ok(())
}

fn ensure_empty(directory: &Path) -> Result<()> {
    if !directory.exists() {
        return Ok(());
    }
    if !directory.is_dir() {
        bail!("{} is not a directory", directory.display());
    }
    if let Some(entry) = fs::read_dir(directory)?.next() {
        let entry = entry?;
        bail!(
            "{} is not empty: {}",
            directory.display(),
            entry.file_name().to_string_lossy()
        );
    }
    Ok(())
}

fn short(oid: Oid) -> String {
    oid.to_hex()[..16].to_string()
}
