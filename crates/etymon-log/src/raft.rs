//! A Raft-backed log, using OpenRaft for consensus.
//!
//! The application log stays the canonical file format. Raft stores its own
//! entries and vote, and its state machine appends committed entries to the
//! application log through the same `Log` encoder. A single node uses the same
//! path as a three-node cluster; only the membership differs.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::ops::RangeBounds;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use futures::Stream;
use openraft::raft::{AppendEntriesRequest, StreamAppendError, VoteRequest, VoteResponse};
use openraft::storage::{
    EntryResponder, IOFlushed, LogState, RaftLogReader, RaftLogStorage, RaftSnapshotBuilder,
    RaftStateMachine,
};
use openraft::type_config::alias::{
    EntryOf, LogIdOf, SnapshotMetaOf, SnapshotOf, StoredMembershipOf, VoteOf,
};
use openraft::type_config::async_runtime::WatchReceiver;
use openraft::{
    BasicNode, ChangeMembers, Config, EntryPayload, Raft, RaftNetworkFactory, RaftNetworkV2,
    ServerState, StoredMembership,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::{Entry, Error, State};

openraft::declare_raft_types!(
    /// The OpenRaft types used by the operation log.
    pub TypeConfig:
        D = RaftCommand,
        R = RaftResponse,
        Node = BasicNode,
);

/// A command carrying an encoded operation-log entry.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RaftCommand {
    /// The canonical entry bytes.
    pub entry: Vec<u8>,
}

impl fmt::Display for RaftCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "entry({} bytes)", self.entry.len())
    }
}

/// The result of applying an operation-log entry.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RaftResponse;

impl fmt::Display for RaftResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("applied")
    }
}

/// Errors from the replicated log.
#[derive(Debug, thiserror::Error)]
pub enum RaftError {
    /// The local log failed.
    #[error(transparent)]
    Log(#[from] Error),
    /// The Raft node is not the leader.
    #[error("not the leader")]
    NotLeader {
        /// The leader, when known.
        leader: Option<u64>,
    },
    /// Raft rejected the write.
    #[error("raft: {0}")]
    Raft(String),
    /// TLS could not be configured.
    #[error("raft TLS: {0}")]
    Tls(String),
    /// The runtime could not be started.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// One Raft handle in the in-process network.
type Peer = Arc<Raft<TypeConfig, Arc<StateMachine>>>;

/// The shared peer map of the in-process network.
type Peers = Arc<Mutex<HashMap<u64, Peer>>>;

fn snapshot_policy() -> openraft::SnapshotPolicy {
    let entries = std::env::var("ETYMON_RAFT_SNAPSHOT_ENTRIES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1024);
    if entries == 0 {
        openraft::SnapshotPolicy::Never
    } else {
        openraft::SnapshotPolicy::LogsSinceLast(entries)
    }
}

fn membership_error(
    error: openraft::errors::RaftError<TypeConfig, openraft::errors::ClientWriteError<TypeConfig>>,
) -> RaftError {
    match error {
        openraft::errors::RaftError::APIError(
            openraft::errors::ClientWriteError::ForwardToLeader(forward),
        ) => RaftError::NotLeader {
            leader: forward.leader_id,
        },
        other => RaftError::Raft(other.to_string()),
    }
}

/// TLS material for Raft peers.
///
/// The server presents `certificate` and `key`; clients verify peers against
/// `ca`. The shared secret still authenticates every frame, so TLS protects the
/// bytes on the wire and the secret keeps a peer that reaches the port from
/// writing Raft messages.
#[derive(Clone)]
pub struct RaftTls {
    client: Arc<ClientConfig>,
    server: Arc<ServerConfig>,
}

impl RaftTls {
    /// Builds the client and server configurations from PEM files.
    pub fn from_pem(certificate: &Path, key: &Path, ca: &Path) -> Result<Self, RaftError> {
        Self::build(certificate, key, ca, false)
    }

    /// Builds mutual TLS: peers must also present a certificate signed by `ca`.
    pub fn from_pem_mtls(certificate: &Path, key: &Path, ca: &Path) -> Result<Self, RaftError> {
        Self::build(certificate, key, ca, true)
    }

    fn build(certificate: &Path, key: &Path, ca: &Path, mutual: bool) -> Result<Self, RaftError> {
        let certificates = read_certificates(certificate)?;
        let key =
            PrivateKeyDer::from_pem_file(key).map_err(|error| RaftError::Tls(error.to_string()))?;

        let mut roots = RootCertStore::empty();
        for certificate in read_certificates(ca)? {
            roots
                .add(certificate)
                .map_err(|_| RaftError::Tls("the CA certificate is not usable".to_string()))?;
        }

        let (server, client) = if mutual {
            let verifier = WebPkiClientVerifier::builder(Arc::new(roots.clone()))
                .build()
                .map_err(|error| RaftError::Tls(error.to_string()))?;
            let server = ServerConfig::builder()
                .with_client_cert_verifier(verifier)
                .with_single_cert(certificates.clone(), key.clone_key())
                .map_err(|error| RaftError::Tls(error.to_string()))?;
            let client = ClientConfig::builder()
                .with_root_certificates(roots)
                .with_client_auth_cert(certificates, key)
                .map_err(|error| RaftError::Tls(error.to_string()))?;
            (server, client)
        } else {
            let server = ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(certificates, key)
                .map_err(|error| RaftError::Tls(error.to_string()))?;
            let client = ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth();
            (server, client)
        };

        Ok(Self {
            client: Arc::new(client),
            server: Arc::new(server),
        })
    }
}

fn read_certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>, RaftError> {
    CertificateDer::pem_file_iter(path)
        .map_err(|error| RaftError::Tls(error.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| RaftError::Tls(error.to_string()))
}

/// A Raft node and its local application log.
pub struct RaftNode {
    runtime: tokio::runtime::Runtime,
    raft: Peer,
    log: Arc<Mutex<crate::Log>>,
    network: MemoryNetwork,
    tcp: Option<TcpNetwork>,
    _server: Option<TcpServer>,
    id: u64,
}

impl RaftNode {
    /// Opens a node in `log_dir` and starts Raft.
    ///
    /// `members` must contain this node. A single-node caller passes only itself;
    /// a cluster passes every member and initializes exactly one node.
    pub fn open(
        log_dir: impl AsRef<Path>,
        id: u64,
        members: BTreeMap<u64, BasicNode>,
    ) -> Result<Self, RaftError> {
        Self::open_with_network(log_dir, id, members, MemoryNetwork::default())
    }

    /// Opens a single-node log, the default for a repository.
    ///
    /// This takes the segment lock for the lifetime of the node, so a second
    /// daemon on the same repository is refused rather than racing the first.
    pub fn open_single(log_dir: impl AsRef<Path>, id: u64) -> Result<Self, RaftError> {
        let log_dir = log_dir.as_ref();
        let log = crate::Log::open_writer(log_dir)?;
        let members = BTreeMap::from([(id, BasicNode::new("local"))]);
        Self::start(log_dir, id, members, MemoryNetwork::default(), log)
    }

    /// Opens a node that speaks the Raft protocol over TCP.
    ///
    /// `members` carries every node's `BasicNode` address. `listen` is this
    /// node's address; `secret`, when set, keys the frame authentication. A
    /// single member is initialized and waits for leadership, exactly as
    /// `open_single` does.
    pub fn open_cluster(
        log_dir: impl AsRef<Path>,
        id: u64,
        members: BTreeMap<u64, BasicNode>,
        listen: SocketAddr,
        secret: Option<&[u8]>,
    ) -> Result<Self, RaftError> {
        Self::open_cluster_with(log_dir, id, members, listen, secret, None)
    }

    /// Opens a node whose peer connections are protected by TLS.
    ///
    /// The server presents the certificate from `tls`; clients verify peers
    /// against its CA. The shared secret still authenticates every frame.
    pub fn open_cluster_tls(
        log_dir: impl AsRef<Path>,
        id: u64,
        members: BTreeMap<u64, BasicNode>,
        listen: SocketAddr,
        secret: Option<&[u8]>,
        tls: RaftTls,
    ) -> Result<Self, RaftError> {
        Self::open_cluster_with(log_dir, id, members, listen, secret, Some(tls))
    }

    fn open_cluster_with(
        log_dir: impl AsRef<Path>,
        id: u64,
        members: BTreeMap<u64, BasicNode>,
        listen: SocketAddr,
        secret: Option<&[u8]>,
        tls: Option<RaftTls>,
    ) -> Result<Self, RaftError> {
        let log_dir = log_dir.as_ref();
        let log = crate::Log::open_writer(log_dir)?;
        let network = TcpNetwork::new_with_tls(
            &members,
            secret,
            tls.as_ref().map(|tls| Arc::clone(&tls.client)),
        );
        let key = network.key;

        let log = Arc::new(Mutex::new(log));
        let store = Arc::new(LogStore::open(log_dir.join("raft"))?);
        let state_machine = Arc::new(StateMachine::open(log_dir, Arc::clone(&log))?);

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        let config = Config {
            snapshot_policy: snapshot_policy(),
            election_timeout_min: 100,
            election_timeout_max: 200,
            ..Default::default()
        }
        .validate()
        .map_err(|error| RaftError::Raft(error.to_string()))?;

        let raft = runtime
            .block_on(Raft::new(
                id,
                Arc::new(config),
                network.clone(),
                store,
                Arc::clone(&state_machine),
            ))
            .map_err(|error| RaftError::Raft(error.to_string()))?;
        let raft = Arc::new(raft);
        let server = TcpServer::start_with_tls(
            listen,
            Arc::clone(&raft),
            key,
            tls.map(|tls| Arc::clone(&tls.server)),
        )?;

        if members.len() == 1 {
            let _ = runtime.block_on(raft.initialize(members.clone()));
            runtime
                .block_on(
                    raft.wait(Some(Duration::from_secs(5)))
                        .state(ServerState::Leader, "single node leader"),
                )
                .map_err(|error| RaftError::Raft(error.to_string()))?;
        }

        spawn_membership_sync(&raft, &network);

        Ok(Self {
            runtime,
            raft,
            log,
            network: MemoryNetwork::default(),
            tcp: Some(network),
            _server: Some(server),
            id,
        })
    }

    /// Opens a node using a shared in-memory network.
    pub fn open_with_network(
        log_dir: impl AsRef<Path>,
        id: u64,
        members: BTreeMap<u64, BasicNode>,
        network: MemoryNetwork,
    ) -> Result<Self, RaftError> {
        let log_dir = log_dir.as_ref();
        let log = crate::Log::open(log_dir)?;
        Self::start(log_dir, id, members, network, log)
    }

    fn start(
        log_dir: &Path,
        id: u64,
        members: BTreeMap<u64, BasicNode>,
        network: MemoryNetwork,
        log: crate::Log,
    ) -> Result<Self, RaftError> {
        let log = Arc::new(Mutex::new(log));
        let store = Arc::new(LogStore::open(log_dir.join("raft"))?);
        let state_machine = Arc::new(StateMachine::open(log_dir, Arc::clone(&log))?);

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        let config = Config {
            snapshot_policy: snapshot_policy(),
            election_timeout_min: 100,
            election_timeout_max: 200,
            ..Default::default()
        }
        .validate()
        .map_err(|error| RaftError::Raft(error.to_string()))?;

        let raft = runtime
            .block_on(Raft::new(
                id,
                Arc::new(config),
                network.clone(),
                store,
                Arc::clone(&state_machine),
            ))
            .map_err(|error| RaftError::Raft(error.to_string()))?;
        let raft = Arc::new(raft);
        network.register(id, Arc::clone(&raft));

        if members.len() == 1 {
            let _ = runtime.block_on(raft.initialize(members.clone()));
            runtime
                .block_on(
                    raft.wait(Some(Duration::from_secs(5)))
                        .state(ServerState::Leader, "single node leader"),
                )
                .map_err(|error| RaftError::Raft(error.to_string()))?;
        }

        Ok(Self {
            runtime,
            raft,
            log,
            network,
            tcp: None,
            _server: None,
            id,
        })
    }

    /// Returns this node's id.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Returns the leader this node currently knows, if any.
    #[must_use]
    pub fn leader(&self) -> Option<u64> {
        self.raft.metrics().borrow_watched().current_leader
    }

    /// Returns the current application state.
    #[must_use]
    pub fn state(&self) -> State {
        self.log.lock().expect("application log").state().clone()
    }

    /// Returns the last entry in the application log.
    #[must_use]
    pub fn last_entry(&self) -> Option<Entry> {
        self.log
            .lock()
            .expect("application log")
            .entries()
            .last()
            .cloned()
    }

    /// Returns every entry the application log holds.
    ///
    /// A copy, because a caller that walks the log must not hold the lock while it
    /// reads objects. The daemon uses it to answer "who sealed this commit".
    #[must_use]
    pub fn entries(&self) -> Vec<Entry> {
        self.log.lock().expect("application log").entries().to_vec()
    }

    /// Returns whether the entry id is already in the application log.
    #[must_use]
    pub fn contains(&self, id: crate::EntryId) -> bool {
        self.log.lock().expect("application log").contains(id)
    }

    /// Forces a snapshot and waits until Raft reports it.
    ///
    /// Returns the application sequence covered by the snapshot. This is the
    /// operator path: the same snapshot is also built by `SnapshotPolicy`.
    pub fn snapshot(&self) -> Result<u64, RaftError> {
        let before = self.raft.metrics().borrow_watched().snapshot;
        self.runtime.block_on(async {
            self.raft
                .trigger()
                .snapshot()
                .await
                .map_err(|error| RaftError::Raft(error.to_string()))?;
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let (snapshot, last_applied) = {
                    let receiver = self.raft.metrics();
                    let metrics = receiver.borrow_watched();
                    (metrics.snapshot, metrics.last_applied)
                };
                if snapshot != before && snapshot >= last_applied {
                    return Ok(self.state().sequence);
                }
                if Instant::now() >= deadline {
                    return Err(RaftError::Raft("snapshot timed out".into()));
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    }

    /// Appends an entry through Raft.
    ///
    /// The entry's sequence is assigned by the state machine when it applies,
    /// so every node derives the same sequence from the same committed prefix.
    pub fn append(&self, entry: Entry) -> Result<(), RaftError> {
        let state = self.log.lock().expect("application log").state().clone();
        if entry.epoch < state.epoch {
            return Err(Error::EpochRegression {
                previous: state.epoch,
                found: entry.epoch,
            }
            .into());
        }
        let command = RaftCommand {
            entry: entry.encode()?,
        };
        match self
            .runtime
            .block_on(self.raft.client_write(command.clone()))
        {
            Ok(_) => Ok(()),
            Err(openraft::errors::RaftError::APIError(
                openraft::errors::ClientWriteError::ForwardToLeader(forward),
            )) => {
                let Some(mut leader) = forward.leader_id else {
                    return Err(RaftError::NotLeader { leader: None });
                };
                for _ in 0..3 {
                    match self.forward(leader, command.clone()) {
                        Ok(()) => return Ok(()),
                        Err(RaftError::NotLeader { leader: Some(next) }) if next != leader => {
                            leader = next
                        }
                        Err(error) => return Err(error),
                    }
                }
                Err(RaftError::NotLeader {
                    leader: Some(leader),
                })
            }
            Err(error) => Err(RaftError::Raft(error.to_string())),
        }
    }

    fn forward(&self, leader: u64, command: RaftCommand) -> Result<(), RaftError> {
        if let Some(tcp) = &self.tcp {
            return self.runtime.block_on(tcp.client_write(leader, command));
        }
        let peer = self
            .network
            .peer(leader)
            .map_err(|error| RaftError::Raft(error.to_string()))?;
        self.runtime
            .block_on(peer.client_write(command))
            .map(|_| ())
            .map_err(|error| RaftError::Raft(error.to_string()))
    }

    /// Waits until this node knows a leader.
    pub fn wait_for_leader(&self, timeout: Duration) -> Result<(), RaftError> {
        self.runtime
            .block_on(
                self.raft
                    .wait(Some(timeout))
                    .metrics(|metrics| metrics.current_leader.is_some(), "a leader"),
            )
            .map(|_| ())
            .map_err(|error| RaftError::Raft(error.to_string()))
    }

    /// Initializes a cluster from this node.
    pub fn initialize(&self, members: BTreeMap<u64, BasicNode>) -> Result<(), RaftError> {
        self.runtime
            .block_on(self.raft.initialize(members))
            .map_err(|error| RaftError::Raft(error.to_string()))
    }

    /// Returns the cluster's members, sorted by id.
    #[must_use]
    pub fn members(&self) -> Vec<(u64, String)> {
        let receiver = self.raft.metrics();
        let metrics = receiver.borrow_watched();
        let membership = metrics.membership_config.membership();
        let mut members: Vec<_> = membership
            .nodes()
            .map(|(id, node)| (*id, node.addr.clone()))
            .collect();
        members.sort();
        members
    }

    /// Adds `id` as a learner and then as a voter.
    ///
    /// This is a leader operation: a follower answers `NotLeader`.
    pub fn add_node(&self, id: u64, address: &str) -> Result<(), RaftError> {
        if let Some(tcp) = &self.tcp {
            tcp.set_peer(id, address);
        }
        self.runtime.block_on(async {
            self.raft
                .add_learner(id, BasicNode::new(address), true)
                .await
                .map_err(membership_error)?;
            let mut voters = self.voters();
            voters.insert(id);
            self.raft
                .change_membership(voters, false)
                .await
                .map_err(membership_error)?;
            Ok(())
        })
    }

    /// Removes `id` from the cluster, voter or learner.
    ///
    /// This is a leader operation: a follower answers `NotLeader`.
    pub fn remove_node(&self, id: u64) -> Result<(), RaftError> {
        let result = self.remove_node_inner(id);
        if result.is_ok()
            && let Some(tcp) = &self.tcp
        {
            tcp.remove_peer(id);
        }
        result
    }

    fn remove_node_inner(&self, id: u64) -> Result<(), RaftError> {
        if self.voters().contains(&id) {
            let mut voters = self.voters();
            voters.remove(&id);
            if voters.is_empty() {
                return Err(RaftError::Raft("cannot remove the last voter".to_string()));
            }
            self.runtime
                .block_on(self.raft.change_membership(voters, false))
                .map_err(membership_error)?;
        } else {
            self.runtime
                .block_on(
                    self.raft
                        .change_membership(ChangeMembers::RemoveNodes(BTreeSet::from([id])), false),
                )
                .map_err(membership_error)?;
        }
        Ok(())
    }

    /// Returns the ids of the current voters, sorted.
    #[must_use]
    pub fn voters(&self) -> BTreeSet<u64> {
        let receiver = self.raft.metrics();
        let metrics = receiver.borrow_watched();
        metrics.membership_config.membership().voter_ids().collect()
    }

    /// Registers a peer's Raft handle with the in-memory network.
    pub fn register_peer(&self, id: u64, peer: &Peer) {
        self.network.register(id, Arc::clone(peer));
    }

    /// Returns the shared in-memory network.
    #[must_use]
    pub fn network(&self) -> MemoryNetwork {
        self.network.clone()
    }

    /// Returns the Raft handle, for a multi-node test that wires peers.
    #[must_use]
    pub fn raft(&self) -> Peer {
        Arc::clone(&self.raft)
    }
}

#[derive(Debug, Default)]
struct LogStoreInner {
    entries: BTreeMap<u64, EntryOf<TypeConfig>>,
    vote: Option<VoteOf<TypeConfig>>,
    committed: Option<LogIdOf<TypeConfig>>,
    last_purged: Option<LogIdOf<TypeConfig>>,
}

#[derive(Debug)]
struct LogStore {
    path: PathBuf,
    inner: Mutex<LogStoreInner>,
}

impl LogStore {
    fn open(directory: impl AsRef<Path>) -> io::Result<Self> {
        let directory = directory.as_ref();
        fs::create_dir_all(directory)?;
        let path = directory.join("entries.jsonl");
        let mut inner = LogStoreInner::default();
        let mut good = 0;
        match fs::read(&path) {
            Ok(bytes) => {
                for line in bytes.split(|&byte| byte == b'\n') {
                    if line.is_empty() {
                        continue;
                    }
                    let Ok(entry) = serde_json::from_slice::<EntryOf<TypeConfig>>(line) else {
                        break;
                    };
                    inner.entries.insert(entry.log_id.index, entry);
                    good += line.len() + 1;
                }
                if good < bytes.len() {
                    let file = OpenOptions::new().write(true).open(&path)?;
                    file.set_len(good as u64)?;
                    file.sync_all()?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let meta = directory.join("meta.json");
        match fs::read(&meta) {
            Ok(bytes) => {
                let saved: SavedMeta = serde_json::from_slice(&bytes)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                inner.vote = saved.vote;
                inner.committed = saved.committed;
                inner.last_purged = saved.last_purged;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        Ok(Self {
            path,
            inner: Mutex::new(inner),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LogStoreInner> {
        self.inner.lock().expect("raft log store")
    }

    fn rewrite(inner: &LogStoreInner, path: &Path) -> io::Result<()> {
        let mut bytes = Vec::new();
        for entry in inner.entries.values() {
            serde_json::to_writer(&mut bytes, entry)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            bytes.push(b'\n');
        }
        etymon_storage::atomic_write_relaxed(path, &bytes)?;
        Ok(())
    }

    fn save_meta(&self, inner: &LogStoreInner) -> io::Result<()> {
        let meta = SavedMeta {
            vote: inner.vote,
            committed: inner.committed,
            last_purged: inner.last_purged,
        };
        let bytes = serde_json::to_vec(&meta)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        etymon_storage::atomic_write_relaxed(&self.path.with_file_name("meta.json"), &bytes)?;
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedMeta {
    vote: Option<VoteOf<TypeConfig>>,
    committed: Option<LogIdOf<TypeConfig>>,
    last_purged: Option<LogIdOf<TypeConfig>>,
}

impl RaftLogReader<TypeConfig> for Arc<LogStore> {
    async fn try_get_log_entries<RB: RangeBounds<u64> + Clone + fmt::Debug + Send>(
        &mut self,
        range: RB,
    ) -> Result<Vec<EntryOf<TypeConfig>>, io::Error> {
        let inner = self.lock();
        Ok(inner
            .entries
            .range(range)
            .map(|(_, entry)| entry.clone())
            .collect())
    }

    async fn read_vote(&mut self) -> Result<Option<VoteOf<TypeConfig>>, io::Error> {
        Ok(self.lock().vote)
    }
}

impl RaftLogStorage<TypeConfig> for Arc<LogStore> {
    type LogReader = Self;

    async fn get_log_state(&mut self) -> Result<LogState<TypeConfig>, io::Error> {
        let inner = self.lock();
        let last = inner
            .entries
            .values()
            .next_back()
            .map(|entry| entry.log_id)
            .or(inner.last_purged);
        Ok(LogState {
            last_purged_log_id: inner.last_purged,
            last_log_id: last,
        })
    }

    async fn get_log_reader(&mut self) -> Self::LogReader {
        Arc::clone(self)
    }

    async fn save_vote(&mut self, vote: &VoteOf<TypeConfig>) -> Result<(), io::Error> {
        let mut inner = self.lock();
        inner.vote = Some(*vote);
        self.save_meta(&inner)
    }

    async fn save_committed(
        &mut self,
        committed: Option<LogIdOf<TypeConfig>>,
    ) -> Result<(), io::Error> {
        let mut inner = self.lock();
        inner.committed = committed;
        self.save_meta(&inner)
    }

    async fn read_committed(&mut self) -> Result<Option<LogIdOf<TypeConfig>>, io::Error> {
        Ok(self.lock().committed)
    }

    async fn append<I>(
        &mut self,
        entries: I,
        callback: IOFlushed<TypeConfig>,
    ) -> Result<(), io::Error>
    where
        I: IntoIterator<Item = EntryOf<TypeConfig>> + Send,
        I::IntoIter: Send,
    {
        let mut inner = self.lock();
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        for entry in entries {
            let mut line = serde_json::to_vec(&entry)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            line.push(b'\n');
            file.write_all(&line)?;
            inner.entries.insert(entry.log_id.index, entry);
        }
        file.sync_data()?;
        drop(inner);
        callback.io_completed(Ok(()));
        Ok(())
    }

    async fn truncate_after(
        &mut self,
        last_log_id: Option<LogIdOf<TypeConfig>>,
    ) -> Result<(), io::Error> {
        let mut inner = self.lock();
        let start = last_log_id.map_or(0, |log_id| log_id.index + 1);
        inner.entries.split_off(&start);
        LogStore::rewrite(&inner, &self.path)
    }

    async fn purge(&mut self, log_id: LogIdOf<TypeConfig>) -> Result<(), io::Error> {
        let mut inner = self.lock();
        let keep = inner.entries.split_off(&(log_id.index + 1));
        inner.entries = keep;
        inner.last_purged = Some(log_id);
        LogStore::rewrite(&inner, &self.path)?;
        self.save_meta(&inner)
    }
}

#[derive(Debug)]
/// The Raft state machine, which appends committed entries to the application log.
pub struct StateMachine {
    log: Arc<Mutex<crate::Log>>,
    state: Mutex<SavedState>,
    path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SavedState {
    applied: Option<LogIdOf<TypeConfig>>,
    membership: StoredMembershipOf<TypeConfig>,
}

impl StateMachine {
    fn open(directory: &Path, log: Arc<Mutex<crate::Log>>) -> io::Result<Self> {
        let path = directory.join("raft").join("applied.json");
        let (applied, membership) = match fs::read(&path) {
            Ok(bytes) => {
                let saved: SavedState = serde_json::from_slice(&bytes)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                (saved.applied, saved.membership)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                (None, StoredMembership::default())
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            log,
            state: Mutex::new(SavedState {
                applied,
                membership,
            }),
            path,
        })
    }

    fn save(&self, state: &SavedState) -> io::Result<()> {
        let bytes = serde_json::to_vec(state)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        etymon_storage::atomic_write_relaxed(&self.path, &bytes)
    }
}

impl StateMachine {
    fn current_snapshot(&self) -> Result<SnapshotOf<TypeConfig, Vec<u8>>, io::Error> {
        let state = self.state.lock().expect("raft state");
        let log = self.log.lock().expect("application log");
        let data = log.snapshot().encode();
        Ok(SnapshotOf::<TypeConfig, Vec<u8>> {
            meta: SnapshotMetaOf::<TypeConfig> {
                last_log_id: state.applied,
                last_membership: state.membership.clone(),
            },
            snapshot: data,
        })
    }

    fn build_and_compact_snapshot(&self) -> Result<SnapshotOf<TypeConfig, Vec<u8>>, io::Error> {
        let state = self.state.lock().expect("raft state");
        let mut log = self.log.lock().expect("application log");
        let snapshot = log
            .compact()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        Ok(SnapshotOf::<TypeConfig, Vec<u8>> {
            meta: SnapshotMetaOf::<TypeConfig> {
                last_log_id: state.applied,
                last_membership: state.membership.clone(),
            },
            snapshot: snapshot.encode(),
        })
    }
}

impl RaftStateMachine<TypeConfig> for Arc<StateMachine> {
    type SnapshotData = Vec<u8>;
    type SnapshotBuilder = Self;

    async fn applied_state(
        &mut self,
    ) -> Result<(Option<LogIdOf<TypeConfig>>, StoredMembershipOf<TypeConfig>), io::Error> {
        let state = self.state.lock().expect("raft state");
        Ok((state.applied, state.membership.clone()))
    }

    async fn apply<Strm>(&mut self, mut entries: Strm) -> Result<(), io::Error>
    where
        Strm: Stream<Item = Result<EntryResponder<TypeConfig>, io::Error>> + Unpin + Send,
    {
        use futures::TryStreamExt;
        while let Some((entry, responder)) = entries.try_next().await? {
            let mut state = self.state.lock().expect("raft state");
            state.applied = Some(entry.log_id);
            match &entry.payload {
                EntryPayload::Blank => {}
                EntryPayload::Normal(command) => {
                    let mut decoded = Entry::decode(&command.entry).map_err(|error| {
                        io::Error::new(io::ErrorKind::InvalidData, error.to_string())
                    })?;
                    let mut log = self.log.lock().expect("application log");
                    if !log.contains(decoded.id) {
                        decoded.sequence = log.state().sequence + 1;
                        log.append(decoded).map_err(|error| {
                            io::Error::new(io::ErrorKind::InvalidData, error.to_string())
                        })?;
                    }
                }
                EntryPayload::Membership(membership) => {
                    state.membership = StoredMembershipOf::<TypeConfig>::new(
                        Some(entry.log_id),
                        membership.clone(),
                    );
                }
            }
            let saved = state.clone();
            drop(state);
            self.save(&saved)?;
            if let Some(responder) = responder {
                responder.send(RaftResponse);
            }
        }
        Ok(())
    }

    async fn try_create_snapshot_builder(&mut self, _force: bool) -> Option<Self::SnapshotBuilder> {
        Some(Arc::clone(self))
    }

    async fn get_snapshot_builder(&mut self) -> Self::SnapshotBuilder {
        Arc::clone(self)
    }

    async fn install_snapshot(
        &mut self,
        meta: &SnapshotMetaOf<TypeConfig>,
        snapshot: Self::SnapshotData,
    ) -> Result<(), io::Error> {
        let decoded = crate::Snapshot::decode(&snapshot)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        let mut state = self.state.lock().expect("raft state");
        let mut log = self.log.lock().expect("application log");
        log.install_snapshot(&decoded)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        state.applied = meta.last_log_id;
        state.membership = meta.last_membership.clone();
        self.save(&state)?;
        Ok(())
    }

    async fn get_current_snapshot(
        &mut self,
    ) -> Result<Option<SnapshotOf<TypeConfig, Self::SnapshotData>>, io::Error> {
        self.current_snapshot().map(Some)
    }
}

impl RaftSnapshotBuilder<TypeConfig> for Arc<StateMachine> {
    type SnapshotData = Vec<u8>;

    async fn build_snapshot(
        &mut self,
    ) -> Result<SnapshotOf<TypeConfig, Self::SnapshotData>, io::Error> {
        self.build_and_compact_snapshot()
    }
}

/// An in-process network between Raft nodes, used by tests and single-node mode.
#[derive(Clone, Default)]
pub struct MemoryNetwork {
    peers: Peers,
}

impl MemoryNetwork {
    fn register(&self, id: u64, raft: Peer) {
        self.peers.lock().expect("peer map").insert(id, raft);
    }

    fn peer(&self, id: u64) -> Result<Peer, openraft::errors::RPCError<TypeConfig>> {
        self.peers
            .lock()
            .expect("peer map")
            .get(&id)
            .cloned()
            .ok_or_else(|| {
                openraft::errors::RPCError::Unreachable(openraft::errors::Unreachable::from_string(
                    format!("peer {id} is not registered"),
                ))
            })
    }
}

impl RaftNetworkFactory<TypeConfig> for MemoryNetwork {
    type Network = MemoryClient;

    async fn new_client(&mut self, target: u64, _node: &BasicNode) -> Self::Network {
        MemoryClient {
            target,
            peers: Arc::clone(&self.peers),
        }
    }
}

/// One in-process Raft connection.
pub struct MemoryClient {
    target: u64,
    peers: Peers,
}

impl MemoryClient {
    fn peer(&self) -> Result<Peer, openraft::errors::RPCError<TypeConfig>> {
        self.peers
            .lock()
            .expect("peer map")
            .get(&self.target)
            .cloned()
            .ok_or_else(|| {
                openraft::errors::RPCError::Unreachable(openraft::errors::Unreachable::from_string(
                    format!("peer {} is not registered", self.target),
                ))
            })
    }
}

impl RaftNetworkV2<TypeConfig> for MemoryClient {
    type SnapshotData = Vec<u8>;

    async fn append_entries(
        &mut self,
        rpc: openraft::raft::AppendEntriesRequest<TypeConfig>,
        _option: openraft::network::RPCOption,
    ) -> Result<openraft::raft::AppendResult<TypeConfig>, openraft::errors::RPCError<TypeConfig>>
    {
        let peer = self.peer()?;
        peer.append_entries(rpc).await.map_err(|error| {
            openraft::errors::RPCError::Unreachable(openraft::errors::Unreachable::from_string(
                error.to_string(),
            ))
        })
    }

    async fn vote(
        &mut self,
        rpc: openraft::raft::VoteRequest<TypeConfig>,
        _option: openraft::network::RPCOption,
    ) -> Result<openraft::raft::VoteResponse<TypeConfig>, openraft::errors::RPCError<TypeConfig>>
    {
        let peer = self.peer()?;
        peer.vote(rpc).await.map_err(|error| {
            openraft::errors::RPCError::Unreachable(openraft::errors::Unreachable::from_string(
                error.to_string(),
            ))
        })
    }

    async fn full_snapshot(
        &mut self,
        vote: VoteOf<TypeConfig>,
        snapshot: SnapshotOf<TypeConfig, Self::SnapshotData>,
        _cancel: impl std::future::Future<Output = openraft::errors::ReplicationClosed> + Send + 'static,
        _option: openraft::network::RPCOption,
    ) -> Result<
        openraft::raft::SnapshotResponse<TypeConfig>,
        openraft::errors::StreamingError<TypeConfig>,
    > {
        let peer = self.peer()?;
        peer.install_full_snapshot(vote, snapshot)
            .await
            .map_err(|error| {
                openraft::errors::StreamingError::Unreachable(
                    openraft::errors::Unreachable::from_string(error.to_string()),
                )
            })
    }
}

/// A Raft request on the TCP wire.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum WireRequest {
    AppendEntries(AppendEntriesRequest<TypeConfig>),
    Vote(VoteRequest<TypeConfig>),
    FullSnapshot {
        vote: VoteOf<TypeConfig>,
        meta: SnapshotMetaOf<TypeConfig>,
        data: Vec<u8>,
    },
    ClientWrite(RaftCommand),
}

/// A Raft response on the TCP wire.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum WireResponse {
    Append(Result<Option<LogIdOf<TypeConfig>>, StreamAppendError<TypeConfig>>),
    Vote(VoteResponse<TypeConfig>),
    FullSnapshot(openraft::raft::SnapshotResponse<TypeConfig>),
    ClientWrite(Result<(), WireWriteError>),
    Error(String),
}

/// A failed forwarded client write.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum WireWriteError {
    NotLeader { leader: Option<u64> },
    Error(String),
}

const RAFT_FRAME_LIMIT: usize = 64 * 1024 * 1024;

fn auth_key(secret: Option<&[u8]>) -> Option<[u8; 32]> {
    secret.map(|secret| *blake3::hash(secret).as_bytes())
}

fn auth_for(payload: &[u8], key: Option<&[u8; 32]>) -> [u8; 32] {
    key.map_or([0; 32], |key| *blake3::keyed_hash(key, payload).as_bytes())
}

async fn write_wire<S>(stream: &mut S, payload: &[u8], key: Option<&[u8; 32]>) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    if payload.len() > RAFT_FRAME_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "raft frame is too large",
        ));
    }
    let length = (payload.len() as u32).to_be_bytes();
    let auth = auth_for(payload, key);
    stream.write_all(&length).await?;
    stream.write_all(&auth).await?;
    stream.write_all(payload).await?;
    stream.flush().await
}

async fn read_wire<S>(stream: &mut S, key: Option<&[u8; 32]>) -> io::Result<Vec<u8>>
where
    S: AsyncRead + Unpin,
{
    let mut length = [0u8; 4];
    stream.read_exact(&mut length).await?;
    let length = u32::from_be_bytes(length) as usize;
    if length > RAFT_FRAME_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "raft frame is too large",
        ));
    }
    let mut auth = [0u8; 32];
    stream.read_exact(&mut auth).await?;
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload).await?;
    if key.is_some() && auth != auth_for(&payload, key) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "raft frame authentication failed",
        ));
    }
    Ok(payload)
}

fn unreachable(message: impl ToString) -> openraft::errors::RPCError<TypeConfig> {
    openraft::errors::RPCError::Unreachable(openraft::errors::Unreachable::from_string(
        message.to_string(),
    ))
}

fn peer_server_name(
    address: &str,
) -> Result<ServerName<'static>, openraft::errors::RPCError<TypeConfig>> {
    let host = address
        .rsplit_once(':')
        .map_or(address, |(host, _)| host)
        .trim_start_matches('[')
        .trim_end_matches(']');
    ServerName::try_from(host.to_string())
        .map_err(|_| unreachable(format!("{host:?} is not a TLS server name")))
}

/// Keeps the TCP peer addresses in step with the committed membership.
fn spawn_membership_sync(raft: &Peer, network: &TcpNetwork) {
    let weak = Arc::downgrade(raft);
    let peers = Arc::clone(&network.peers);
    thread::spawn(move || {
        loop {
            let Some(raft) = weak.upgrade() else {
                break;
            };
            let members: HashMap<u64, String> = {
                let receiver = raft.metrics();
                let metrics = receiver.borrow_watched();
                metrics
                    .membership_config
                    .membership()
                    .nodes()
                    .map(|(id, node)| (*id, node.addr.clone()))
                    .collect()
            };
            *peers.write().expect("peer map") = members;
            drop(raft);
            thread::sleep(Duration::from_millis(500));
        }
    });
}

/// A Raft network over TCP.
#[derive(Clone, Default)]
pub struct TcpNetwork {
    peers: Arc<RwLock<HashMap<u64, String>>>,
    key: Option<[u8; 32]>,
    tls: Option<Arc<ClientConfig>>,
}

impl TcpNetwork {
    /// Builds a network that verifies peers against `tls`.
    #[must_use]
    fn new_with_tls(
        members: &BTreeMap<u64, BasicNode>,
        secret: Option<&[u8]>,
        tls: Option<Arc<ClientConfig>>,
    ) -> Self {
        Self {
            peers: Arc::new(RwLock::new(
                members
                    .iter()
                    .map(|(id, node)| (*id, node.addr.clone()))
                    .collect(),
            )),
            key: auth_key(secret),
            tls,
        }
    }

    fn address(&self, target: u64) -> Result<String, openraft::errors::RPCError<TypeConfig>> {
        self.peers
            .read()
            .expect("peer map")
            .get(&target)
            .cloned()
            .ok_or_else(|| unreachable(format!("peer {target} is not in the cluster")))
    }

    fn set_peer(&self, id: u64, address: &str) {
        self.peers
            .write()
            .expect("peer map")
            .insert(id, address.to_string());
    }

    fn remove_peer(&self, id: u64) {
        self.peers.write().expect("peer map").remove(&id);
    }

    async fn send(
        &self,
        target: u64,
        request: &WireRequest,
    ) -> Result<WireResponse, openraft::errors::RPCError<TypeConfig>> {
        let address = self.address(target)?;
        let stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(&address))
            .await
            .map_err(|_| unreachable(format!("connecting to {address} timed out")))?
            .map_err(unreachable)?;
        if let Some(config) = &self.tls {
            let name = peer_server_name(&address)?;
            let stream = tokio::time::timeout(
                Duration::from_secs(5),
                TlsConnector::from(Arc::clone(config)).connect(name, stream),
            )
            .await
            .map_err(|_| unreachable(format!("TLS handshake with {address} timed out")))?
            .map_err(unreachable)?;
            self.exchange(stream, request).await
        } else {
            self.exchange(stream, request).await
        }
    }

    async fn exchange<S>(
        &self,
        mut stream: S,
        request: &WireRequest,
    ) -> Result<WireResponse, openraft::errors::RPCError<TypeConfig>>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let payload = serde_json::to_vec(request).map_err(unreachable)?;
        tokio::time::timeout(
            Duration::from_secs(5),
            write_wire(&mut stream, &payload, self.key.as_ref()),
        )
        .await
        .map_err(|_| unreachable("writing a raft frame timed out"))?
        .map_err(unreachable)?;
        let response = tokio::time::timeout(
            Duration::from_secs(10),
            read_wire(&mut stream, self.key.as_ref()),
        )
        .await
        .map_err(|_| unreachable("reading a raft frame timed out"))?
        .map_err(unreachable)?;
        serde_json::from_slice(&response).map_err(unreachable)
    }

    /// Sends a client write to `target`, which must be the leader.
    pub async fn client_write(&self, target: u64, command: RaftCommand) -> Result<(), RaftError> {
        match self.send(target, &WireRequest::ClientWrite(command)).await {
            Ok(WireResponse::ClientWrite(Ok(()))) => Ok(()),
            Ok(WireResponse::ClientWrite(Err(WireWriteError::NotLeader { leader }))) => {
                Err(RaftError::NotLeader { leader })
            }
            Ok(WireResponse::ClientWrite(Err(WireWriteError::Error(error)))) => {
                Err(RaftError::Raft(error))
            }
            Ok(WireResponse::Error(error)) => Err(RaftError::Raft(error)),
            Ok(other) => Err(RaftError::Raft(format!(
                "unexpected raft response: {other:?}"
            ))),
            Err(error) => Err(RaftError::Raft(error.to_string())),
        }
    }
}

impl RaftNetworkFactory<TypeConfig> for TcpNetwork {
    type Network = TcpClient;

    async fn new_client(&mut self, target: u64, _node: &BasicNode) -> Self::Network {
        TcpClient {
            target,
            network: self.clone(),
        }
    }
}

/// One TCP Raft connection.
pub struct TcpClient {
    target: u64,
    network: TcpNetwork,
}

impl RaftNetworkV2<TypeConfig> for TcpClient {
    type SnapshotData = Vec<u8>;

    async fn append_entries(
        &mut self,
        rpc: AppendEntriesRequest<TypeConfig>,
        _option: openraft::network::RPCOption,
    ) -> Result<openraft::raft::AppendResult<TypeConfig>, openraft::errors::RPCError<TypeConfig>>
    {
        match self
            .network
            .send(self.target, &WireRequest::AppendEntries(rpc))
            .await?
        {
            WireResponse::Append(result) => Ok(result.map_err(Into::into)),
            WireResponse::Error(error) => Err(unreachable(error)),
            other => Err(unreachable(format!("unexpected raft response: {other:?}"))),
        }
    }

    async fn vote(
        &mut self,
        rpc: VoteRequest<TypeConfig>,
        _option: openraft::network::RPCOption,
    ) -> Result<VoteResponse<TypeConfig>, openraft::errors::RPCError<TypeConfig>> {
        match self
            .network
            .send(self.target, &WireRequest::Vote(rpc))
            .await?
        {
            WireResponse::Vote(response) => Ok(response),
            WireResponse::Error(error) => Err(unreachable(error)),
            other => Err(unreachable(format!("unexpected raft response: {other:?}"))),
        }
    }

    async fn full_snapshot(
        &mut self,
        vote: VoteOf<TypeConfig>,
        snapshot: SnapshotOf<TypeConfig, Self::SnapshotData>,
        _cancel: impl std::future::Future<Output = openraft::errors::ReplicationClosed> + Send + 'static,
        _option: openraft::network::RPCOption,
    ) -> Result<
        openraft::raft::SnapshotResponse<TypeConfig>,
        openraft::errors::StreamingError<TypeConfig>,
    > {
        let request = WireRequest::FullSnapshot {
            vote,
            meta: snapshot.meta,
            data: snapshot.snapshot,
        };
        match self.network.send(self.target, &request).await {
            Ok(WireResponse::FullSnapshot(response)) => Ok(response),
            Ok(WireResponse::Error(error)) => Err(openraft::errors::StreamingError::Unreachable(
                openraft::errors::Unreachable::from_string(error),
            )),
            Ok(other) => Err(openraft::errors::StreamingError::Unreachable(
                openraft::errors::Unreachable::from_string(format!(
                    "unexpected raft response: {other:?}"
                )),
            )),
            Err(error) => Err(openraft::errors::StreamingError::Unreachable(
                openraft::errors::Unreachable::from_string(error.to_string()),
            )),
        }
    }
}

/// The TCP listener that answers Raft RPCs for one node.
pub struct TcpServer {
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl TcpServer {
    fn start_with_tls(
        address: SocketAddr,
        raft: Arc<Raft<TypeConfig, Arc<StateMachine>>>,
        key: Option<[u8; 32]>,
        tls: Option<Arc<ServerConfig>>,
    ) -> io::Result<Self> {
        let listener = StdTcpListener::bind(address)?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let acceptor = tls.map(TlsAcceptor::from);
        let handle = thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    eprintln!("etymon: raft listener runtime: {error}");
                    return;
                }
            };
            runtime.block_on(async move {
                let listener = match TcpListener::from_std(listener) {
                    Ok(listener) => listener,
                    Err(error) => {
                        eprintln!("etymon: raft listener: {error}");
                        return;
                    }
                };
                while !thread_stop.load(Ordering::Relaxed) {
                    match tokio::time::timeout(Duration::from_millis(50), listener.accept()).await {
                        Ok(Ok((stream, _))) => {
                            let raft = Arc::clone(&raft);
                            let acceptor = acceptor.clone();
                            tokio::spawn(async move {
                                let result = match acceptor {
                                    Some(acceptor) => match tokio::time::timeout(
                                        Duration::from_secs(10),
                                        acceptor.accept(stream),
                                    )
                                    .await
                                    {
                                        Ok(Ok(stream)) => handle_wire(stream, raft, key).await,
                                        Ok(Err(error)) => Err(error),
                                        Err(_) => Err(io::Error::new(
                                            io::ErrorKind::TimedOut,
                                            "TLS handshake timed out",
                                        )),
                                    },
                                    None => handle_wire(stream, raft, key).await,
                                };
                                if let Err(error) = result {
                                    eprintln!("etymon: raft peer connection: {error}");
                                }
                            });
                        }
                        Ok(Err(error)) => {
                            eprintln!("etymon: raft listener accept: {error}");
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        Err(_) => {}
                    }
                }
            });
        });
        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }
}

impl Drop for TcpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

async fn handle_wire<S>(
    mut stream: S,
    raft: Arc<Raft<TypeConfig, Arc<StateMachine>>>,
    key: Option<[u8; 32]>,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let payload = tokio::time::timeout(
        Duration::from_secs(10),
        read_wire(&mut stream, key.as_ref()),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "raft frame read timed out"))??;
    let request: WireRequest = serde_json::from_slice(&payload)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let response = match request {
        WireRequest::AppendEntries(rpc) => match raft.append_entries(rpc).await {
            Ok(result) => WireResponse::Append(result.map_err(StreamAppendError::from)),
            Err(error) => WireResponse::Error(error.to_string()),
        },
        WireRequest::Vote(rpc) => match raft.vote(rpc).await {
            Ok(response) => WireResponse::Vote(response),
            Err(error) => WireResponse::Error(error.to_string()),
        },
        WireRequest::FullSnapshot { vote, meta, data } => {
            let snapshot = SnapshotOf::<TypeConfig, Vec<u8>> {
                meta,
                snapshot: data,
            };
            match raft.install_full_snapshot(vote, snapshot).await {
                Ok(response) => WireResponse::FullSnapshot(response),
                Err(error) => WireResponse::Error(error.to_string()),
            }
        }
        WireRequest::ClientWrite(command) => match raft.client_write(command).await {
            Ok(_) => WireResponse::ClientWrite(Ok(())),
            Err(openraft::errors::RaftError::APIError(
                openraft::errors::ClientWriteError::ForwardToLeader(forward),
            )) => WireResponse::ClientWrite(Err(WireWriteError::NotLeader {
                leader: forward.leader_id,
            })),
            Err(error) => WireResponse::ClientWrite(Err(WireWriteError::Error(error.to_string()))),
        },
    };
    let payload = serde_json::to_vec(&response)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    tokio::time::timeout(
        Duration::from_secs(10),
        write_wire(&mut stream, &payload, key.as_ref()),
    )
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "raft frame write timed out"))?
}
