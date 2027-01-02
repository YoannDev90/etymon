//! Talking to the daemon when one is running.
//!
//! The daemon is optional. Without it the client appends to the log itself, which
//! is what one agent needs; with it, the log has a single writer and leases are
//! enforced.

use std::collections::BTreeSet;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use etymon_daemon::{Authority, Policy, Principal, Request, Response, Scope};
use etymon_log::{Entry, Log};
use etymon_workspace::Workspace;

use crate::{ClaimAction, LeaseAction, discover};

/// Returns the socket of a running daemon for this repository.
pub fn socket() -> Option<PathBuf> {
    let repo = discover().ok()?;
    let socket = repo.socket_path();
    socket.exists().then_some(socket)
}

/// Returns the socket of a running daemon, starting one if the repository has none.
///
/// The daemon owns the index and the watch, so a repository that never runs one
/// scans on every commit. Starting it here is what makes "there is a daemon" the
/// default rather than a thing to remember. `ETYMON_NO_DAEMON` opts out, and a
/// daemon that cannot be started costs a scan, never a commit.
pub(crate) fn ensure() -> Option<PathBuf> {
    let repo = discover().ok()?;
    let socket = repo.socket_path();
    if UnixStream::connect(&socket).is_ok() {
        return Some(socket);
    }
    if std::env::var_os("ETYMON_NO_DAEMON").is_some() {
        return None;
    }
    start(&repo, &socket).then_some(socket)
}

/// Starts a daemon in the background and waits for it to answer.
fn start(repo: &etymon_repo::Repo, socket: &Path) -> bool {
    // A socket nobody answers on is debris from a crash, and nothing can bind it
    // while the file is there.
    let _ = std::fs::remove_file(socket);

    let Ok(executable) = std::env::current_exe() else {
        return false;
    };
    let spawned = Command::new(executable)
        .arg("daemon")
        .current_dir(repo.root())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    if spawned.is_err() {
        return false;
    }

    for _ in 0..1000 {
        if UnixStream::connect(socket).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

/// Returns the watcher's identity and current version, if there is one.
///
/// Taken before a scan: the version returned here is the one an index may record,
/// because anything that moves after it will be reported next time.
pub fn watching(root: Option<&Path>) -> Option<(i64, u64)> {
    let socket = ensure()?;
    let request = Request::Watching { root: tree(root) };
    match etymon_daemon::call(&socket, &request) {
        Ok(Response::Watching { started, version }) => Some((started, version)),
        _ => None,
    }
}

/// Returns the paths that moved after `since`, if the watcher can say.
///
/// `None` means "scan the tree": no daemon, a daemon that started after the stamps
/// were written, a watcher that lost events, or a protocol the client does not
/// understand. Every one of those is a reason to be slower, none a reason to be
/// wrong.
pub fn dirty(since: u64, root: Option<&Path>) -> Option<(i64, u64, BTreeSet<Vec<u8>>)> {
    let socket = ensure()?;
    let request = Request::Dirty {
        since,
        root: tree(root),
    };
    match etymon_daemon::call(&socket, &request) {
        Ok(Response::Dirty {
            started,
            version,
            overflow,
            paths,
        }) if !overflow => Some((started, version, paths.into_iter().collect())),
        _ => None,
    }
}

/// Names the tree a watch request is about: empty is the repository itself.
fn tree(root: Option<&Path>) -> Vec<u8> {
    root.map(|path| path.as_os_str().as_bytes().to_vec())
        .unwrap_or_default()
}

/// Hands the stamps to the daemon, which owns the index.
///
/// Without a daemon there is nobody to write it: the file stays as the last daemon
/// left it, and a commit that finds no usable stamps scans. A record that fails is
/// not worth failing a commit over, because the index is a cache.
pub fn record(index: &etymon_repo::Index, watcher: Option<(i64, u64)>) -> Result<()> {
    let Some(socket) = ensure() else {
        return Ok(());
    };
    let request = Request::Record {
        stamps: index.encode(),
        watcher,
    };
    match etymon_daemon::call(&socket, &request) {
        Ok(Response::Recorded) => Ok(()),
        Ok(Response::Error(message)) => {
            eprintln!("etymon: the index was not written: {message}");
            Ok(())
        }
        Err(error) => {
            eprintln!("etymon: the index was not written: {error}");
            Ok(())
        }
        Ok(_) => Ok(()),
    }
}

/// Keeps the stamps of a scan, through the daemon when one is running.
///
/// The daemon owns the index because only it can attest the watcher marker the
/// stamps came from. Without one the stamps are still worth keeping: they travel
/// without a watcher, so the next scan reuses them from the filesystem numbers
/// alone, which is the check `trusted_before` already makes. A `status` that
/// never reaches a daemon would otherwise re-hash the whole worktree every time.
pub fn remember(index: &etymon_repo::Index, watcher: Option<(i64, u64)>, repo: &etymon_repo::Repo) {
    if ensure().is_some() {
        let _ = record(index, watcher);
        return;
    }
    let mut stamped = index.clone();
    stamped.set_watcher(None);
    // A cache: losing the write costs the next command a scan and nothing else.
    let _ = stamped.write(&repo.index_path());
}

/// Appends an entry, through the daemon when one is running.
pub fn append(log: &mut Log, entry: Entry) -> Result<()> {
    if log.contains(entry.id) {
        return Ok(());
    }
    let Some(socket) = ensure() else {
        // No daemon, so no queue: writers take the segment lock themselves.
        log.append_exclusive(entry)?;
        crate::audit::maybe_checkpoint(log)?;
        return Ok(());
    };

    let bytes = entry.encode()?;
    let request = Request::Append {
        token: std::env::var("ETYMON_LEASE").ok(),
        entry: bytes.clone(),
    };

    match etymon_daemon::call(&socket, &request) {
        Ok(Response::Appended) => Ok(()),
        Ok(Response::Error(message)) => bail!("{message}"),
        Ok(other) => bail!("unexpected response from the daemon: {other:?}"),
        // The socket file outlived its daemon. Nothing is listening, so nobody is
        // coordinating either: appending locally is the honest fallback.
        Err(etymon_daemon::Error::Io(error))
            if matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
            ) =>
        {
            eprintln!("etymon: the daemon is gone; appending locally");
            log.append_exclusive(Entry::decode(&bytes)?)?;
            crate::audit::maybe_checkpoint(log)?;
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// Appends an entry for a repository this process does not hold a log open for.
///
/// Unlike [`append`], this does not start a daemon: a caller like `git import`
/// has no index to build, and a migration should not leave a process behind. A
/// daemon that already answers is used, because it holds the writer lock for its
/// lifetime and the alternative is refusing to write at all.
pub fn append_to(repo: &etymon_repo::Repo, entry: Entry) -> Result<()> {
    let socket = repo.socket_path();
    if UnixStream::connect(&socket).is_err() {
        let mut log = Log::open_writer(repo.log_dir())?;
        log.append_exclusive(entry)?;
        crate::audit::maybe_checkpoint(&mut log)?;
        return Ok(());
    }

    let bytes = entry.encode()?;
    let request = Request::Append {
        token: std::env::var("ETYMON_LEASE").ok(),
        entry: bytes.clone(),
    };
    match etymon_daemon::call(&socket, &request) {
        Ok(Response::Appended) => Ok(()),
        Ok(Response::Error(message)) => bail!("{message}"),
        Ok(other) => bail!("unexpected response from the daemon: {other:?}"),
        Err(etymon_daemon::Error::Io(error))
            if matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
            ) =>
        {
            eprintln!("etymon: the daemon is gone; appending locally");
            let mut log = Log::open_writer(repo.log_dir())?;
            log.append_exclusive(Entry::decode(&bytes)?)?;
            crate::audit::maybe_checkpoint(&mut log)?;
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// Writes a snapshot and compacts the log, through the daemon when one is running.
pub fn snapshot(json_output: bool) -> Result<()> {
    let repo = discover()?;
    let sequence = match socket() {
        Some(socket) => match etymon_daemon::call(&socket, &Request::Snapshot)? {
            Response::Snapshot { sequence } => sequence,
            Response::Error(message) => bail!("{message}"),
            other => bail!("unexpected response from the daemon: {other:?}"),
        },
        None => {
            let mut log = Log::open_writer(repo.log_dir())?;
            log.compact()?.state.sequence
        }
    };
    if json_output {
        println!("{}", serde_json::json!({ "sequence": sequence }));
    } else {
        println!("snapshot covers sequence {sequence}");
    }
    Ok(())
}

/// Issues a short-lived bearer token from `ETYMON_AUTH_SECRET`.
pub fn token(principal: String, scopes: Vec<String>, ttl: u64) -> Result<()> {
    if scopes.is_empty() {
        bail!("at least one --scope is required");
    }
    let authority =
        Authority::from_env()?.ok_or_else(|| anyhow!("ETYMON_AUTH_SECRET is not set"))?;
    let scopes = scopes
        .iter()
        .map(|scope| Scope::parse(scope))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    println!(
        "{}",
        authority.issue(&Principal::new(principal, scopes), ttl, now)?
    );
    Ok(())
}

/// Serves this repository until interrupted, or stops the daemon that is.
pub fn daemon(
    stop: bool,
    listen: Option<String>,
    tls_cert: Option<PathBuf>,
    tls_key: Option<PathBuf>,
) -> Result<()> {
    crate::ignore_sigpipe();
    let repo = discover()?;
    let socket = repo.socket_path();
    if stop {
        if listen.is_some() {
            bail!("--stop only stops the local daemon");
        }
        etymon_daemon::call(&socket, &Request::Shutdown)
            .map_err(|_| anyhow!("no daemon is serving this repository"))?;
        println!("stopped");
        return Ok(());
    }
    if let Some(listen) = listen {
        let certificate =
            tls_cert.ok_or_else(|| anyhow!("--tls-cert is required with --listen"))?;
        let key = tls_key.ok_or_else(|| anyhow!("--tls-key is required with --listen"))?;
        println!("serving {} over TLS on {listen}", repo.root().display());
        etymon_daemon::serve_tls(&repo, listen, &certificate, &key, Policy::from_env()?)?;
        return Ok(());
    }
    if tls_cert.is_some() || tls_key.is_some() {
        bail!("--tls-cert and --tls-key require --listen");
    }
    println!("serving {} on {}", repo.root().display(), socket.display());
    etymon_daemon::serve(&repo, &socket)?;
    Ok(())
}

/// Takes, lists or releases a lease.
pub fn lease(action: LeaseAction) -> Result<()> {
    let socket = socket().ok_or_else(|| anyhow!("no daemon is running for this repository"))?;

    let mut released = None;
    let request = match action {
        LeaseAction::Acquire { name, ttl, holder } => Request::Acquire {
            name,
            holder: holder.unwrap_or_else(default_holder),
            ttl,
        },
        LeaseAction::List => Request::Holders,
        LeaseAction::Release { token } => {
            released = Some(token.clone());
            Request::Release { token }
        }
    };

    match etymon_daemon::call(&socket, &request)? {
        Response::Granted { token, ttl } => {
            if let Ok(Some(workspace)) = Workspace::find(Path::new(".")) {
                workspace.record_token("lease", &token)?;
            }
            println!("{token}");
            eprintln!("export ETYMON_LEASE={token}   # valid for {ttl}s");
            Ok(())
        }
        Response::Released => {
            if let Some(token) = released
                && let Ok(Some(workspace)) = Workspace::find(Path::new("."))
            {
                workspace.forget_token("lease", &token)?;
            }
            Ok(())
        }
        Response::Holders(holders) if holders.is_empty() => {
            println!("no leases");
            Ok(())
        }
        Response::Holders(holders) => {
            for holder in holders {
                println!("{}\t{}\t{}s", holder.name, holder.holder, holder.remaining);
            }
            Ok(())
        }
        Response::Error(message) => bail!("{message}"),
        other => bail!("unexpected response from the daemon: {other:?}"),
    }
}

/// Takes, lists or releases an advisory path claim.
pub fn claim(action: ClaimAction) -> Result<()> {
    let socket = socket().ok_or_else(|| anyhow!("no daemon is running for this repository"))?;

    let mut released = None;
    let request = match action {
        ClaimAction::Take {
            prefix,
            symbol,
            path,
            ttl,
            holder,
        } => {
            let prefix = match (prefix, symbol) {
                (Some(prefix), _) => prefix,
                (None, Some(symbol)) => {
                    let file = crate::semantic::file_of_symbol(&symbol, "HEAD", path.as_deref())?;
                    eprintln!("symbol {symbol} is declared in {file}");
                    file
                }
                (None, None) => bail!("pass a path prefix or --symbol"),
            };
            Request::Claim {
                prefix,
                holder: holder.unwrap_or_else(default_holder),
                ttl,
            }
        }
        ClaimAction::List => Request::Claims,
        ClaimAction::Release { token } => {
            released = Some(token.clone());
            Request::ReleaseClaim { token }
        }
    };

    match etymon_daemon::call(&socket, &request)? {
        Response::Claimed { token, ttl } => {
            if let Ok(Some(workspace)) = Workspace::find(Path::new(".")) {
                workspace.record_token("claim", &token)?;
            }
            println!("{token}");
            eprintln!("export ETYMON_CLAIM={token}   # valid for {ttl}s");
            Ok(())
        }
        Response::ClaimReleased => {
            if let Some(token) = released
                && let Ok(Some(workspace)) = Workspace::find(Path::new("."))
            {
                workspace.forget_token("claim", &token)?;
            }
            Ok(())
        }
        Response::Claims(claims) if claims.is_empty() => {
            println!("no claims");
            Ok(())
        }
        Response::Claims(claims) => {
            for claim in claims {
                println!("{}\t{}\t{}s", claim.prefix, claim.holder, claim.remaining);
            }
            Ok(())
        }
        Response::Error(message) => bail!("{message}"),
        other => bail!("unexpected response from the daemon: {other:?}"),
    }
}

fn default_holder() -> String {
    std::env::var("ETYMON_HOLDER").unwrap_or_else(|_| format!("pid-{}", std::process::id()))
}
