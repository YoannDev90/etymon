//! The replicated log through OpenRaft.

use openraft::async_runtime::WatchReceiver;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use etymon_core::oid::Oid;
use etymon_log::{Entry, EntryId, Log, Operation, RaftNode};
use openraft::{BasicNode, ServerState};

fn entry(name: &str, value: u8) -> Entry {
    Entry {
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
        node.wait_for_leader(Duration::from_secs(5))
            .expect("leader");
    }

    let leader = nodes
        .iter()
        .find(|node| node.raft().metrics().borrow_watched().state == ServerState::Leader)
        .expect("a leader");
    leader.append(entry("refs/heads/main", 3)).expect("append");

    let follower = nodes
        .iter()
        .find(|node| node.raft().metrics().borrow_watched().state != ServerState::Leader)
        .expect("a follower");
    follower
        .append(entry("refs/heads/forwarded", 4))
        .expect("forward to leader");

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline
        && nodes.iter().any(|node| {
            !node.state().refs.contains_key("refs/heads/main")
                || !node.state().refs.contains_key("refs/heads/forwarded")
        })
    {
        std::thread::sleep(Duration::from_millis(20));
    }

    let states: Vec<_> = nodes.iter().map(RaftNode::state).collect();
    assert!(states[0].refs.contains_key("refs/heads/main"));
    assert!(states[0].refs.contains_key("refs/heads/forwarded"));
    assert_eq!(states[0], states[1]);
    assert_eq!(states[0], states[2]);
}
