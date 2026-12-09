//! The replicated log through OpenRaft.

use openraft::async_runtime::WatchReceiver;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use etymon_core::oid::Oid;
use etymon_log::{Entry, EntryId, Log, Operation, RaftNode};
use openraft::{BasicNode, ServerState};

fn entry(name: &str, value: u8) -> Entry {
    Entry {
        previous: None,
        id: EntryId::now(),
        actor: "test".to_string(),
        epoch: 1,
        sequence: 0,
        time: 0,
        operations: vec![Operation::RefUpdated {
            name: name.to_string(),
            old: Oid::ZERO,
            new: Oid::from_bytes([value; 32]),
        }],
    }
}

fn single_members() -> BTreeMap<u64, BasicNode> {
    BTreeMap::from([(1, BasicNode::new("memory"))])
}

fn leader(nodes: &[RaftNode]) -> Option<u64> {
    nodes
        .iter()
        .find(|node| node.raft().metrics().borrow_watched().state == ServerState::Leader)
        .map(RaftNode::id)
}

fn append_with_retry(nodes: &[RaftNode], entry: Entry, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        for node in nodes {
            match node.append(entry.clone()) {
                Ok(()) => return,
                Err(etymon_log::RaftError::NotLeader { .. }) => {}
                Err(error) => panic!("append failed: {error}"),
            }
        }
        assert!(Instant::now() < deadline, "append found no leader");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn append_from_follower(nodes: &[RaftNode], entry: Entry, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(leader) = leader(nodes)
            && let Some(follower) = nodes.iter().find(|node| node.id() != leader)
        {
            match follower.append(entry.clone()) {
                Ok(()) => return,
                Err(etymon_log::RaftError::NotLeader { .. }) => {}
                Err(error) => panic!("forwarded append failed: {error}"),
            }
        }
        assert!(Instant::now() < deadline, "no follower with a leader");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn wait_for_convergence(nodes: &[RaftNode], timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let states: Vec<_> = nodes.iter().map(RaftNode::state).collect();
        if states.windows(2).all(|pair| pair[0] == pair[1]) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "nodes did not converge: {states:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_single_node_appends_and_replays_through_raft() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log_dir = dir.path().join("log");

    {
        let node = RaftNode::open(&log_dir, 1, single_members()).expect("open");
        node.append(entry("refs/heads/main", 1)).expect("append");
        assert_eq!(node.state().sequence, 1);
    }

    let node = RaftNode::open(&log_dir, 1, single_members()).expect("reopen");
    assert_eq!(node.state().sequence, 1);
    assert_eq!(node.state().refs.len(), 1);
    node.append(entry("refs/heads/next", 2)).expect("append");
    assert_eq!(node.state().sequence, 2);
    assert_eq!(node.state().refs.len(), 2);
}

#[test]
fn a_direct_log_is_adopted_by_the_replicated_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log_dir = dir.path().join("log");
    {
        let mut log = Log::open_writer(&log_dir).expect("direct log");
        let mut first = entry("refs/heads/direct", 1);
        first.sequence = 1;
        log.append(first).expect("append");
    }

    let node = RaftNode::open_single(&log_dir, 1).expect("open");
    assert_eq!(node.state().sequence, 1);
    node.append(entry("refs/heads/raft", 2)).expect("append");
    assert_eq!(node.state().sequence, 2);
    drop(node);

    let log = Log::open(&log_dir).expect("log");
    assert_eq!(log.entries().len(), 2);
    assert_eq!(log.entries()[1].sequence, 2);
}

#[test]
fn a_stale_epoch_append_is_rejected_before_it_is_committed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let node = RaftNode::open_single(dir.path().join("log"), 1).expect("open");
    let mut first = entry("refs/heads/main", 1);
    first.epoch = 5;
    node.append(first).expect("append");
    let mut stale = entry("refs/heads/stale", 2);
    stale.epoch = 4;
    let error = node.append(stale).expect_err("stale epoch");
    assert!(matches!(
        error,
        etymon_log::RaftError::Log(etymon_log::Error::EpochRegression {
            previous: 5,
            found: 4
        })
    ));
    assert_eq!(node.state().sequence, 1);
    assert!(!node.state().refs.contains_key("refs/heads/stale"));
}

#[test]
fn a_snapshot_compacts_the_application_log_and_survives_a_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log_dir = dir.path().join("log");
    let node = RaftNode::open_single(&log_dir, 1).expect("open");
    node.append(entry("refs/heads/main", 1)).expect("append");
    node.append(entry("refs/heads/next", 2)).expect("append");
    assert_eq!(node.state().sequence, 2);

    let index = node.snapshot().expect("snapshot");
    assert!(index > 0);
    assert_eq!(node.state().sequence, 2);
    assert!(log_dir.join("snapshot").exists());
    drop(node);

    let node = RaftNode::open_single(&log_dir, 1).expect("reopen");
    assert_eq!(node.state().sequence, 2);
    assert!(node.state().refs.contains_key("refs/heads/main"));
    node.append(entry("refs/heads/after", 3)).expect("append");
    assert_eq!(node.state().sequence, 3);
}

#[test]
fn three_nodes_elect_one_leader_and_replicate() {
    let dir = tempfile::tempdir().expect("tempdir");
    let network = etymon_log::MemoryNetwork::default();
    let members: BTreeMap<u64, BasicNode> = (1..=3)
        .map(|id| (id, BasicNode::new(format!("memory-{id}"))))
        .collect();
    let timeout = Duration::from_secs(10);

    let mut nodes = Vec::new();
    for id in 1..=3 {
        nodes.push(
            RaftNode::open_with_network(
                dir.path().join(format!("node-{id}")),
                id,
                members.clone(),
                network.clone(),
            )
            .expect("open"),
        );
    }
    for node in &nodes {
        for peer in &nodes {
            node.register_peer(peer.id(), &peer.raft());
        }
    }

    nodes[0].initialize(members.clone()).expect("initialize");
    for node in &nodes {
        node.wait_for_leader(timeout).expect("leader");
    }

    assert!(leader(&nodes).is_some(), "a leader");
    append_with_retry(&nodes, entry("refs/heads/main", 3), timeout);
    append_from_follower(&nodes, entry("refs/heads/forwarded", 4), timeout);
    wait_for_convergence(&nodes, timeout);

    let states: Vec<_> = nodes.iter().map(RaftNode::state).collect();
    assert!(states[0].refs.contains_key("refs/heads/main"));
    assert!(states[0].refs.contains_key("refs/heads/forwarded"));
}
