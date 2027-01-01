//! The single writer.
//!
//! One thread, one connection at a time. That is the whole concurrency story: the
//! log has one writer, so sequences and ref updates are ordered by arrival rather
//! than by a lock the clients have to get right.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufReader, Read, Write};
use std::net::SocketAddr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use etymon_auth::{Policy, Principal, Scope};
use etymon_core::oid::Oid;
use etymon_log::{BasicNode, Entry, Operation, RaftError, RaftNode, RaftTls};
use etymon_repo::{Index, Repo};

use etymon_lease::{Claims, Leases};
use etymon_transport::frame;
use etymon_transport::{Claim, Holder, Member, Request, Response};

use crate::Error;
use crate::limit::RateLimiter;
use crate::peer;
use crate::watch::{Watcher, Watches};

/// The refs the ownership policy guards, from `ETYMON_PROTECTED_REFS`.
///
/// A comma-separated list of globs over the full ref name, `refs/heads/main` and
/// `refs/heads/release/*` for example. The default guards the branches a team
/// shares; an empty value turns the gate off, which is what a single-user
/// repository wants and what the offline path already does.
struct Protected {
    patterns: Vec<String>,
}

/// The branches a team shares, guarded unless the operator says otherwise.
const DEFAULT_PROTECTED: &str = "refs/heads/main,refs/heads/master";

impl Protected {
    /// The default, and what an operator asked for.
    fn from_env() -> Self {
        match std::env::var("ETYMON_PROTECTED_REFS") {
            Ok(raw) => Self::parse(&raw),
            Err(_) => Self::parse(DEFAULT_PROTECTED),
        }
    }

    /// Comma-separated globs; empty means the gate is off.
    fn parse(raw: &str) -> Self {
        Self {
            patterns: raw
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(str::to_string)
                .collect(),
        }
    }

    fn covers(&self, name: &str) -> bool {
        self.patterns
            .iter()
            .any(|pattern| etymon_owners::glob_match(pattern, name))
    }
}

/// The operator key and cadence for automatic audit checkpoints.
struct AuditConfig {
    key: etymon_audit::Keypair,
    every: u64,
}

/// A repository held by one writer.
pub struct Daemon {
    repo: Repo,
    protected: Protected,
    log: RaftNode,
    leases: Leases,
    claims: Claims,
    watcher: Option<Watcher>,
    workspaces: Watches,
    index: PathBuf,
    policy: Policy,
    audit: Option<AuditConfig>,
    rate: RateLimiter,
    max_frame: usize,
    stopping: bool,
}

/// Opens the replicated log, single-node unless the environment names a cluster.
///
/// `ETYMON_RAFT_PEERS` is `id@host:port,id@host:port`. `ETYMON_RAFT_NODE_ID`
/// selects this node (default 1), `ETYMON_RAFT_LISTEN` overrides its listen
/// address, and `ETYMON_RAFT_SECRET` keys the peer frames. Setting
/// `ETYMON_RAFT_TLS_CERT`, `ETYMON_RAFT_TLS_KEY` and `ETYMON_RAFT_TLS_CA`
/// together wraps peer connections in server-authenticated TLS; setting
/// `ETYMON_RAFT_MTLS` also requires each peer to present a certificate signed
/// by the CA.
fn open_raft(repo: &Repo) -> Result<RaftNode, Error> {
    let Some(peers) = std::env::var("ETYMON_RAFT_PEERS").ok() else {
        return Ok(RaftNode::open_single(repo.log_dir(), 1)?);
    };
    let id = match std::env::var("ETYMON_RAFT_NODE_ID") {
        Ok(raw) => raw.parse().map_err(|_| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("raft node id {raw:?} is not a number"),
            ))
        })?,
        Err(_) => 1,
    };
    let mut members = BTreeMap::new();
    for part in peers.split(',').filter(|part| !part.is_empty()) {
        let Some((node, address)) = part.split_once('@') else {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("raft peer {part:?} is not id@host:port"),
            )));
        };
        let node = node.parse().map_err(|_| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("raft peer id {node:?} is not a number"),
            ))
        })?;
        members.insert(node, BasicNode::new(address));
    }
    if !members.contains_key(&id) {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("raft node {id} is not in ETYMON_RAFT_PEERS"),
        )));
    }
    let listen = std::env::var("ETYMON_RAFT_LISTEN")
        .ok()
        .or_else(|| members.get(&id).map(|node| node.addr.clone()))
        .ok_or_else(|| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("raft node {id} has no listen address"),
            ))
        })?;
    let listen: SocketAddr = listen.parse().map_err(|_| {
        Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("raft listen address {listen:?} is not host:port"),
        ))
    })?;
    let secret = std::env::var("ETYMON_RAFT_SECRET").ok();
    let certificate = std::env::var_os("ETYMON_RAFT_TLS_CERT");
    let key = std::env::var_os("ETYMON_RAFT_TLS_KEY");
    let ca = std::env::var_os("ETYMON_RAFT_TLS_CA");
    let mutual = std::env::var_os("ETYMON_RAFT_MTLS").is_some();
    if mutual && (certificate.is_none() || key.is_none() || ca.is_none()) {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "ETYMON_RAFT_MTLS requires ETYMON_RAFT_TLS_CERT, ETYMON_RAFT_TLS_KEY and ETYMON_RAFT_TLS_CA",
        )));
    }
    let tls = match (certificate, key, ca) {
        (None, None, None) => None,
        (Some(certificate), Some(key), Some(ca)) => {
            let certificate = Path::new(&certificate);
            let key = Path::new(&key);
            let ca = Path::new(&ca);
            Some(if mutual {
                RaftTls::from_pem_mtls(certificate, key, ca)?
            } else {
                RaftTls::from_pem(certificate, key, ca)?
            })
        }
        _ => {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "ETYMON_RAFT_TLS_CERT, ETYMON_RAFT_TLS_KEY and ETYMON_RAFT_TLS_CA must be set together",
            )));
        }
    };
    let node = match tls {
        Some(tls) => RaftNode::open_cluster_tls(
            repo.log_dir(),
            id,
            members.clone(),
            listen,
            secret.as_deref().map(str::as_bytes),
            tls,
        )?,
        None => RaftNode::open_cluster(
            repo.log_dir(),
            id,
            members.clone(),
            listen,
            secret.as_deref().map(str::as_bytes),
        )?,
    };
    if id == 1
        && std::env::var_os("ETYMON_RAFT_BOOTSTRAP").is_some()
        && let Err(error) = node.initialize(members)
    {
        eprintln!("etymon: raft bootstrap: {error}");
    }
    Ok(node)
}

impl Daemon {
    /// Opens the repository's log with the authentication policy from the environment.
    pub fn open(repo: &Repo) -> Result<Self, Error> {
        Self::open_with_policy(repo, Policy::from_env()?)
    }

    /// Opens the repository's log with an explicit authentication policy.
    pub fn open_with_policy(repo: &Repo, policy: Policy) -> Result<Self, Error> {
        // A watcher that cannot start costs a scan per commit, nothing more.
        let watcher = match Watcher::start(repo.root()) {
            Ok(watcher) => Some(watcher),
            Err(error) => {
                eprintln!("etymon: not watching the working tree: {error}");
                None
            }
        };
        let log = open_raft(repo)?;
        Ok(Self {
            repo: repo.clone(),
            protected: Protected::from_env(),
            log,
            leases: Leases::new(1),
            claims: Claims::new(1),
            watcher,
            workspaces: Watches::new(),
            index: repo.index_path(),
            policy,
            audit: audit_config()?,
            rate: RateLimiter::from_env()?,
            max_frame: frame_limit()?,
            stopping: false,
        })
    }

    /// Answers one request as the local uid.
    pub fn handle(&mut self, request: Request) -> Response {
        self.handle_peer(request, etymon_auth::current_uid())
    }

    /// Answers one request as `principal`.
    pub fn handle_as(&mut self, request: Request, principal: &Principal) -> Response {
        self.handle_authorized(request, principal)
    }

    fn handle_peer(&mut self, request: Request, peer_uid: u32) -> Response {
        let now = now_seconds();
        let (request, principal) = match request {
            Request::Authenticated { token, request } => {
                match self.policy.authenticate(peer_uid, Some(&token), now) {
                    Ok(principal) => (*request, principal),
                    Err(_) => return denied(),
                }
            }
            request => match self.policy.authenticate(peer_uid, None, now) {
                Ok(principal) => (request, principal),
                Err(_) => return denied(),
            },
        };
        self.handle_authorized(request, &principal)
    }

    fn handle_authorized(&mut self, request: Request, principal: &Principal) -> Response {
        if !self.rate.allow(principal.id(), Instant::now()) {
            return Response::Error("rate limit exceeded".to_string());
        }
        match request {
            Request::Ping => Response::Pong,
            Request::Authenticated { .. } => denied(),
            Request::Append { token, entry } => {
                if !may_write(principal) {
                    return denied();
                }
                self.append(token, &entry, principal)
            }
            Request::Acquire { name, holder, ttl } => {
                if !may_write(principal) {
                    return denied();
                }
                let epoch = self.leases.epoch();
                match self.leases.acquire(epoch, &name, &holder, ttl) {
                    Ok(grant) => Response::Granted {
                        token: grant.token,
                        ttl: grant.ttl,
                    },
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::Renew { token, ttl } => {
                if !may_write(principal) {
                    return denied();
                }
                let epoch = self.leases.epoch();
                match self.leases.renew(epoch, &token, ttl) {
                    Ok(ttl) => Response::Renewed { ttl },
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::Release { token } => {
                if !may_write(principal) {
                    return denied();
                }
                let epoch = self.leases.epoch();
                match self.leases.release(epoch, &token) {
                    Ok(true) => Response::Released,
                    Ok(false) => Response::Error("unknown or expired lease".to_string()),
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::Holders => {
                if !may_read(principal) {
                    return denied();
                }
                Response::Holders(
                    self.leases
                        .holders()
                        .into_iter()
                        .map(|lease| Holder {
                            name: lease.name,
                            holder: lease.holder,
                            remaining: lease.remaining,
                        })
                        .collect(),
                )
            }
            Request::Claim {
                prefix,
                holder,
                ttl,
            } => {
                if !may_write(principal) {
                    return denied();
                }
                let epoch = self.claims.epoch();
                match self.claims.claim(epoch, &prefix, &holder, ttl) {
                    Ok(grant) => Response::Claimed {
                        token: grant.token,
                        ttl: grant.ttl,
                    },
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::ReleaseClaim { token } => {
                if !may_write(principal) {
                    return denied();
                }
                let epoch = self.claims.epoch();
                match self.claims.release(epoch, &token) {
                    Ok(true) => Response::ClaimReleased,
                    Ok(false) => Response::Error("unknown or expired claim".to_string()),
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::Claims => {
                if !may_read(principal) {
                    return denied();
                }
                Response::Claims(
                    self.claims
                        .claims()
                        .into_iter()
                        .map(|claim| Claim {
                            prefix: claim.prefix,
                            holder: claim.holder,
                            remaining: claim.remaining,
                        })
                        .collect(),
                )
            }
            Request::Advance { epoch } => {
                if !principal.is_admin() {
                    return denied();
                }
                self.advance(epoch)
            }
            Request::Epoch => {
                if !may_read(principal) {
                    return denied();
                }
                Response::Epoch {
                    epoch: self.leases.epoch(),
                }
            }
            Request::Leader => {
                if !may_read(principal) {
                    return denied();
                }
                Response::Leader {
                    id: self.log.leader(),
                }
            }
            Request::Members => {
                if !may_read(principal) {
                    return denied();
                }
                let leader = self.log.leader();
                let voters = self.log.voters();
                Response::Members(
                    self.log
                        .members()
                        .into_iter()
                        .map(|(id, address)| Member {
                            voter: voters.contains(&id),
                            leader: Some(id) == leader,
                            id,
                            address,
                        })
                        .collect(),
                )
            }
            Request::AddNode { id, address } => {
                if !principal.is_admin() {
                    return denied();
                }
                match self.log.add_node(id, &address) {
                    Ok(()) => Response::NodeAdded { id },
                    Err(RaftError::NotLeader { leader }) => Response::Error(not_leader(leader)),
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::RemoveNode { id } => {
                if !principal.is_admin() {
                    return denied();
                }
                match self.log.remove_node(id) {
                    Ok(()) => Response::NodeRemoved { id },
                    Err(RaftError::NotLeader { leader }) => Response::Error(not_leader(leader)),
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::Snapshot => {
                if !principal.is_admin() {
                    return denied();
                }
                if let Err(error) = self.checkpoint(true) {
                    return Response::Error(error.to_string());
                }
                match self.log.snapshot() {
                    Ok(sequence) => Response::Snapshot { sequence },
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::Record { stamps, watcher } => {
                if !principal.is_admin() {
                    return denied();
                }
                match self.record(&stamps, watcher) {
                    Ok(()) => Response::Recorded,
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::Watching { root } => {
                if !may_read(principal) {
                    return denied();
                }
                match self.tree(&root) {
                    Some(watcher) => {
                        let snapshot = watcher.snapshot(u64::MAX);
                        Response::Watching {
                            started: snapshot.started,
                            version: snapshot.version,
                        }
                    }
                    None => Response::Error("this daemon is not watching the tree".to_string()),
                }
            }
            Request::Dirty { since, root } => {
                if !may_read(principal) {
                    return denied();
                }
                match self.tree(&root) {
                    Some(watcher) => {
                        let snapshot = watcher.snapshot(since);
                        Response::Dirty {
                            started: snapshot.started,
                            version: snapshot.version,
                            overflow: snapshot.overflow,
                            paths: snapshot.paths,
                        }
                    }
                    None => Response::Error("this daemon is not watching the tree".to_string()),
                }
            }
            Request::Shutdown => {
                if !principal.is_admin() {
                    return denied();
                }
                self.stopping = true;
                Response::Bye
            }
        }
    }

    fn advance(&mut self, epoch: u64) -> Response {
        let current = self.leases.epoch().max(self.claims.epoch());
        if epoch <= current {
            return Response::Error(format!("stale leader epoch {epoch}; current is {current}"));
        }
        if let Err(error) = self.leases.advance(epoch) {
            return Response::Error(error.to_string());
        }
        if let Err(error) = self.claims.advance(epoch) {
            return Response::Error(error.to_string());
        }
        Response::Advanced { epoch }
    }

    fn append(&mut self, token: Option<String>, bytes: &[u8], principal: &Principal) -> Response {
        let mut entry = match Entry::decode(bytes) {
            Ok(entry) => entry,
            Err(error) => return Response::Error(error.to_string()),
        };
        if self.log.contains(entry.id) {
            if let Err(error) = self.checkpoint(false) {
                return Response::Error(error.to_string());
            }
            return Response::Appended;
        }
        entry.actor = principal.id().to_string();

        for operation in &entry.operations {
            let Operation::RefUpdated { name, .. } = operation else {
                continue;
            };
            match (token.as_deref(), self.leases.token_of(name)) {
                (Some(token), Some(held)) if token == held => {}
                (Some(_), _) => {
                    return Response::Error("unknown or expired lease".to_string());
                }
                (None, Some(_)) => return Response::Error(format!("{name} is leased")),
                (None, None) => {}
            }
        }

        if let Some(reason) = self.refusal(&entry) {
            return Response::Error(reason);
        }

        match self.log.append(entry) {
            Ok(()) => {
                if let Err(error) = self.checkpoint(false) {
                    return Response::Error(error.to_string());
                }
                Response::Appended
            }
            Err(error) => Response::Error(error.to_string()),
        }
    }

    /// The ownership gate, run before a protected ref moves.
    ///
    /// The client already refused a `forbidden` change at commit time and a
    /// missing approval at integration time. This is the same judgement, made
    /// where a client cannot skip it: the daemon is the boundary because the
    /// daemon is where another machine enters.
    ///
    /// A ref that appears is not judged — `old` is the zero oid for a creation,
    /// and a policy governs changes, not the birth of a branch, which is also what
    /// keeps `clone` and `git import` from being refused by the history they
    /// carry. A deletion is left alone for the same reason a creation is: there is
    /// no tree to judge.
    fn refusal(&self, entry: &Entry) -> Option<String> {
        let mut messages = Vec::new();
        for operation in &entry.operations {
            let Operation::RefUpdated { name, old, new } = operation else {
                continue;
            };
            if *old == Oid::ZERO || *new == Oid::ZERO || !self.protected.covers(name) {
                continue;
            }
            match self.judge(*old, *new, &entry.actor) {
                Ok(Some(message)) => messages.push(format!("{name}: {message}")),
                Ok(None) => {}
                Err(error) => {
                    // A policy that cannot be read is not a policy that passed.
                    return Some(format!("{name}: cannot judge the change: {error}"));
                }
            }
        }
        (!messages.is_empty()).then(|| messages.join("; "))
    }

    /// Which rule the move breaks, using the same rule the producing command does.
    ///
    /// `commit` refuses only what is `forbidden`; `integrate` refuses everything
    /// that was not approved. The daemon tells the two apart the way the history
    /// does, by the shape of the new commit: a merge is what integration writes, so
    /// a merge is judged by the integration gate and anything else by the commit
    /// gate. A direct commit to a protected branch therefore cannot land a
    /// forbidden change, and an integration cannot land an unapproved one.
    fn judge(&self, old: Oid, new: Oid, actor: &str) -> anyhow::Result<Option<String>> {
        let repo = &self.repo;
        let new_tree = etymon_changes::tree_of(repo, new)?;
        let old_tree = Some(etymon_changes::tree_of(repo, old)?);
        let approvers = etymon_owners::approvers(repo, new)?;
        let authors = if approvers.is_empty() {
            Vec::new()
        } else {
            let commits = etymon_owners::commits_between(repo, Some(old), new)?;
            etymon_owners::authors(&self.log.entries(), &commits)
        };
        let subjects = etymon_owners::Subjects {
            actor,
            approvers: &approvers,
            authors: &authors,
        };
        let found = etymon_owners::evaluate_trees(repo, old_tree, new_tree, &subjects)?;
        if found.is_empty() {
            return Ok(None);
        }
        if etymon_owners::is_merge(repo, new)? {
            let all: Vec<&etymon_owners::Violation> = found.iter().collect();
            return Ok(Some(etymon_owners::refusal(&all, "integrate")));
        }
        let forbidden = etymon_owners::forbidden(&found);
        if forbidden.is_empty() {
            return Ok(None);
        }
        Ok(Some(etymon_owners::refusal(&forbidden, "commit")))
    }

    /// Appends a checkpoint when the cadence reaches the current sequence.
    ///
    /// `force` is used by `Snapshot`, so a compaction always carries the last
    /// signature into the snapshot.
    fn checkpoint(&self, force: bool) -> Result<(), Error> {
        let Some(config) = &self.audit else {
            return Ok(());
        };
        let state = self.log.state();
        if state.sequence == 0 {
            return Ok(());
        }
        if !force && !state.sequence.is_multiple_of(config.every) {
            return Ok(());
        }
        let last_is_checkpoint = self.log.last_entry().is_some_and(|entry| {
            entry
                .operations
                .iter()
                .any(|operation| matches!(operation, Operation::AuditCheckpoint { .. }))
        });
        if last_is_checkpoint {
            return Ok(());
        }
        self.log
            .append(etymon_audit::checkpoint_entry(&state, &config.key))?;
        Ok(())
    }

    /// Returns the watcher for the tree `root` names, if it has one.
    ///
    /// An empty path is the repository's own directory, watched since the daemon
    /// started. Any other path is a workspace, watched from the moment it is asked
    /// about.
    fn tree(&mut self, root: &[u8]) -> Option<&Watcher> {
        if root.is_empty() {
            return self.watcher.as_ref();
        }
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(root));
        self.workspaces.get(&path)
    }

    /// Writes the stamps the client took.
    ///
    /// The client can say what it read; only the daemon can say whether the watch
    /// those stamps were taken under is still its own, so the marker is checked
    /// here and dropped when it does not hold.
    fn record(&self, stamps: &[u8], watcher: Option<(i64, u64)>) -> Result<(), Error> {
        let mut index = Index::decode(stamps)?;
        let attested = watcher.filter(|(started, _)| {
            self.watcher
                .as_ref()
                .is_some_and(|running| running.started() == *started)
        });
        index.set_watcher(attested);
        index.write(&self.index)?;
        Ok(())
    }

    fn connection(&mut self, stream: UnixStream) -> Result<(), Error> {
        let mut writer = stream.try_clone()?;
        let peer_uid = match peer::uid(&stream) {
            Ok(uid) => uid,
            Err(_) => {
                let payload = Response::Error("not authorized".to_string()).encode()?;
                let _ = frame::write_frame(&mut writer, &payload);
                return Ok(());
            }
        };
        let mut reader = BufReader::new(stream);
        let response = match frame::read_frame_limit(&mut reader, self.max_frame) {
            Ok(bytes) => match Request::decode(&bytes) {
                Ok(request) => self.handle_peer(request, peer_uid),
                Err(error) => Response::Error(error.to_string()),
            },
            Err(error) => Response::Error(error.to_string()),
        };

        let payload = response.encode()?;
        // A client that hung up before the answer is not the daemon's problem.
        let _ = frame::write_frame(&mut writer, &payload);
        Ok(())
    }

    pub(crate) fn connection_tls(&mut self, stream: &mut (impl Read + Write)) -> Result<(), Error> {
        let read = {
            let mut reader = BufReader::new(&mut *stream);
            frame::read_frame_limit(&mut reader, self.max_frame)
        };
        let response = match read {
            Ok(bytes) => match Request::decode(&bytes) {
                Ok(Request::Authenticated { token, request }) => {
                    match self.policy.authenticate_remote(&token, now_seconds()) {
                        Ok(principal) => self.handle_authorized(*request, &principal),
                        Err(_) => denied(),
                    }
                }
                Ok(_) => denied(),
                Err(error) => Response::Error(error.to_string()),
            },
            Err(error) => Response::Error(error.to_string()),
        };
        let payload = response.encode()?;
        let _ = frame::write_frame(stream, &payload);
        Ok(())
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.stopping
    }
}

/// How long the daemon waits for a request before it leaves, if it should.
///
/// The watch only pays off while it is running, so the default is long enough to
/// cover the gaps in a working session and short enough not to outlive one.
fn idle_limit() -> Option<Duration> {
    let seconds = std::env::var("ETYMON_DAEMON_IDLE")
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(600);
    (seconds > 0).then(|| Duration::from_secs(seconds))
}

fn lock(activity: &Mutex<Instant>) -> std::sync::MutexGuard<'_, Instant> {
    activity
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn watch_idle(
    activity: Arc<Mutex<Instant>>,
    socket: PathBuf,
    idle: Duration,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1).min(idle));
            if done.load(Ordering::SeqCst) {
                return;
            }
            if lock(&activity).elapsed() >= idle {
                // Nothing has asked anything for a while: stop this repository only.
                // The self-connection wakes the accept loop so it sees `stop`.
                stop.store(true, Ordering::SeqCst);
                let _ = UnixStream::connect(&socket);
                return;
            }
        }
    });
}

/// Serves `repo` on `socket` until asked to stop.
pub fn serve(repo: &Repo, socket: &Path) -> Result<(), Error> {
    serve_with_policy(repo, socket, Policy::from_env()?)
}

/// Serves `repo` on `socket` with an explicit authentication policy.
pub fn serve_with_policy(repo: &Repo, socket: &Path, policy: Policy) -> Result<(), Error> {
    if let Some(parent) = socket.parent() {
        fs::create_dir_all(parent)?;
    }

    // The log comes first: a daemon that cannot write must not take the socket
    // away from the one that can.
    let mut daemon = Daemon::open_with_policy(repo, policy)?;
    let _ = fs::remove_file(socket);
    let listener = UnixListener::bind(socket)?;

    let activity = Arc::new(Mutex::new(Instant::now()));
    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    if let Some(idle) = idle_limit() {
        watch_idle(
            Arc::clone(&activity),
            socket.to_path_buf(),
            idle,
            Arc::clone(&stop),
            Arc::clone(&done),
        );
    }

    for stream in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else { continue };
        // Held across the request so the idle check cannot fire in the middle of
        // one.
        let mut last = lock(&activity);
        *last = Instant::now();
        let outcome = daemon.connection(stream);
        *last = Instant::now();
        drop(last);
        // One client's failure is not the daemon's.
        if let Err(error) = outcome {
            eprintln!("etymon: {error}");
        }
        if daemon.stopping {
            break;
        }
    }

    done.store(true, Ordering::SeqCst);
    let _ = fs::remove_file(socket);
    Ok(())
}

fn denied() -> Response {
    Response::Error("not authorized".to_string())
}

fn not_leader(leader: Option<u64>) -> String {
    match leader {
        Some(leader) => format!(
            "not the leader; run this command on node {leader} (the CLI talks to the local daemon)"
        ),
        None => "not the leader".to_string(),
    }
}

fn may_read(principal: &Principal) -> bool {
    principal.has(Scope::Read) || principal.is_admin()
}

fn may_write(principal: &Principal) -> bool {
    principal.has(Scope::Append) || principal.is_admin()
}

fn audit_config() -> Result<Option<AuditConfig>, Error> {
    let Some(every) = etymon_audit::cadence_from_env()? else {
        return Ok(None);
    };
    let path = std::env::var(etymon_audit::KEY_ENV).map_err(|_| {
        Error::Audit(etymon_audit::Error::Key(format!(
            "{} is set but {} is not",
            etymon_audit::CADENCE_ENV,
            etymon_audit::KEY_ENV
        )))
    })?;
    let key = etymon_audit::Keypair::from_secret_file(Path::new(&path))?;
    Ok(Some(AuditConfig { key, every }))
}

fn frame_limit() -> Result<usize, Error> {
    match std::env::var(etymon_transport::frame::LIMIT_ENV) {
        Ok(value) => parse_frame_limit(&value),
        Err(std::env::VarError::NotPresent) => Ok(etymon_transport::frame::DEFAULT_LIMIT),
        Err(std::env::VarError::NotUnicode(value)) => {
            Err(Error::FrameLimit(value.to_string_lossy().into_owned()))
        }
    }
}

fn parse_frame_limit(value: &str) -> Result<usize, Error> {
    value
        .parse()
        .map_err(|_| Error::FrameLimit(value.to_string()))
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{AuditConfig, Daemon, Protected, parse_frame_limit};
    use etymon_auth::Principal;
    use etymon_core::oid::Oid;
    use etymon_log::{Entry, EntryId, Log, Operation};
    use etymon_repo::Repo;
    use etymon_transport::Response;

    #[test]
    fn a_frame_limit_must_be_a_number() {
        assert_eq!(parse_frame_limit("1048576").expect("limit"), 1_048_576);
        assert!(parse_frame_limit("many").is_err());
        assert!(parse_frame_limit("").is_err());
    }

    #[test]
    fn a_cadence_appends_a_checkpoint_after_the_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = Repo::init(dir.path()).expect("init");
        let mut daemon = Daemon::open(&repo).expect("open");
        daemon.audit = Some(AuditConfig {
            key: etymon_audit::Keypair::from_secret(&[9; 32]),
            every: 1,
        });
        let entry = Entry {
            previous: None,
            id: EntryId::from_bytes([1; 16]),
            actor: "agent".into(),
            epoch: 1,
            sequence: 1,
            time: 0,
            operations: vec![Operation::RefUpdated {
                name: "refs/heads/main".to_string(),
                old: Oid::ZERO,
                new: Oid::from_bytes([2; 32]),
            }],
        };
        let response = daemon.append(None, &entry.encode().expect("encode"), &Principal::local(0));
        assert!(matches!(response, Response::Appended));

        let log = Log::open(repo.log_dir()).expect("open log");
        let checkpoints = log
            .entries()
            .iter()
            .flat_map(|entry| &entry.operations)
            .filter(|operation| matches!(operation, Operation::AuditCheckpoint { .. }))
            .count();
        assert_eq!(checkpoints, 1);
        let key = etymon_audit::Keypair::from_secret(&[9; 32]);
        let report = etymon_audit::verify(&log, &[key.public_key()]).expect("verify");
        assert!(report.ok(), "{:?}", report.errors);
    }

    #[test]
    fn the_default_guards_the_shared_branches_and_nothing_else() {
        let protected = Protected::parse(super::DEFAULT_PROTECTED);
        assert!(protected.covers("refs/heads/main"));
        assert!(protected.covers("refs/heads/master"));
        assert!(!protected.covers("refs/heads/feature"));
        assert!(!protected.covers("refs/tags/v1"));
    }

    #[test]
    fn a_namespace_glob_guards_exactly_that_namespace() {
        let protected = Protected::parse("refs/heads/release/*");
        assert!(protected.covers("refs/heads/release/1.0"));
        assert!(!protected.covers("refs/heads/main"));
        assert!(!protected.covers("refs/heads/release"));
    }

    #[test]
    fn an_empty_value_turns_the_gate_off() {
        let protected = Protected::parse("");
        assert!(!protected.covers("refs/heads/main"));
        let spaced = Protected::parse(" , ");
        assert!(!spaced.covers("refs/heads/main"));
    }
}
