//! A Raft-backed log, using OpenRaft for consensus.
//!
//! The application log stays the canonical file format. Raft stores its own
//! entries and vote, and its state machine appends committed entries to the
//! application log through the same `Log` encoder. A single node uses the same
//! path as a three-node cluster; only the membership differs.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::ops::RangeBounds;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::Stream;
use openraft::storage::{
    EntryResponder, IOFlushed, LogState, RaftLogReader, RaftLogStorage, RaftSnapshotBuilder,
    RaftStateMachine,
};
use openraft::type_config::alias::{
    EntryOf, LogIdOf, SnapshotMetaOf, SnapshotOf, StoredMembershipOf, VoteOf,
};
use openraft::type_config::async_runtime::WatchReceiver;
use openraft::{
    BasicNode, Config, EntryPayload, Raft, RaftNetworkFactory, RaftNetworkV2, ServerState,
    StoredMembership,
};
use serde::{Deserialize, Serialize};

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

/// A Raft node and its local application log.
pub struct RaftNode {
    runtime: tokio::runtime::Runtime,
    raft: Peer,
    log: Arc<Mutex<crate::Log>>,
    network: MemoryNetwork,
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
            id,
        })
    }

    /// Returns this node's id.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Returns the current application state.
    #[must_use]
    pub fn state(&self) -> State {
        self.log.lock().expect("application log").state().clone()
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
                let Some(leader) = forward.leader_id else {
                    return Err(RaftError::NotLeader { leader: None });
                };
                let peer = self
                    .network
                    .peer(leader)
                    .map_err(|error| RaftError::Raft(error.to_string()))?;
                self.runtime
                    .block_on(peer.client_write(command))
                    .map(|_| ())
                    .map_err(|error| RaftError::Raft(error.to_string()))
            }
            Err(error) => Err(RaftError::Raft(error.to_string())),
        }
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
                        decoded.epoch = decoded.epoch.max(log.state().epoch.max(1));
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
