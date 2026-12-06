//! The replicated log over a real TCP transport.

use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener};
use std::time::{Duration, Instant};

use etymon_core::oid::Oid;
use etymon_log::{Entry, EntryId, Operation, RaftNode, RaftTls};
use openraft::async_runtime::WatchReceiver;
use openraft::{BasicNode, ServerState};
use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};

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

fn free_addr() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("addr")
}

fn certificate() -> (std::path::PathBuf, std::path::PathBuf, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let generated =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("certificate");
    let certificate = dir.path().join("cert.pem");
    let key = dir.path().join("key.pem");
    std::fs::write(&certificate, generated.cert.pem()).expect("certificate");
    std::fs::write(&key, generated.key_pair.serialize_pem()).expect("key");
    (certificate, key, dir)
}

fn mutual_certificates() -> (
    std::path::PathBuf,
    std::path::PathBuf,
    std::path::PathBuf,
    tempfile::TempDir,
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut ca_params = CertificateParams::new(Vec::new()).expect("ca params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().expect("ca key");
    let ca = ca_params.self_signed(&ca_key).expect("ca certificate");
    let params = CertificateParams::new(vec!["localhost".to_string()]).expect("server params");
    let key = KeyPair::generate().expect("server key");
    let certificate = params
        .signed_by(&key, &ca, &ca_key)
        .expect("server certificate");
    let ca_path = dir.path().join("ca.pem");
    let certificate_path = dir.path().join("cert.pem");
    let key_path = dir.path().join("key.pem");
    std::fs::write(&ca_path, ca.pem()).expect("write ca");
    std::fs::write(&certificate_path, certificate.pem()).expect("write certificate");
    std::fs::write(&key_path, key.serialize_pem()).expect("write key");
    (certificate_path, key_path, ca_path, dir)
}

fn append(node: &RaftNode, entry: Entry) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match node.append(entry.clone()) {
            Ok(()) => return,
            Err(error) => assert!(
                Instant::now() < deadline,
                "append did not reach a leader: {error}"
            ),
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn members(addrs: &[SocketAddr]) -> BTreeMap<u64, BasicNode> {
    addrs
        .iter()
        .enumerate()
        .map(|(index, addr)| ((index + 1) as u64, BasicNode::new(addr.to_string())))
        .collect()
}

#[test]
fn three_tcp_nodes_elect_a_leader_and_replicate() {
    let dir = tempfile::tempdir().expect("tempdir");
    let addrs: Vec<SocketAddr> = (0..3).map(|_| free_addr()).collect();
    let members = members(&addrs);
    let secret = b"cluster-secret";

    let mut nodes = Vec::new();
    for (index, addr) in addrs.iter().enumerate() {
        nodes.push(
            RaftNode::open_cluster(
                dir.path().join(format!("node-{}", index + 1)),
                (index + 1) as u64,
                members.clone(),
                *addr,
                Some(secret),
            )
            .expect("open"),
        );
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
    append(leader, entry("refs/heads/main", 1));

    let follower = nodes
        .iter()
        .find(|node| node.raft().metrics().borrow_watched().state != ServerState::Leader)
        .expect("a follower");
    append(follower, entry("refs/heads/forwarded", 2));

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

#[test]
fn a_tcp_node_restart_preserves_committed_entries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let addrs: Vec<SocketAddr> = (0..3).map(|_| free_addr()).collect();
    let members = members(&addrs);
    let secret = b"restart-secret";

    let mut nodes = Vec::new();
    for (index, addr) in addrs.iter().enumerate() {
        nodes.push(
            RaftNode::open_cluster(
                dir.path().join(format!("node-{}", index + 1)),
                (index + 1) as u64,
                members.clone(),
                *addr,
                Some(secret),
            )
            .expect("open"),
        );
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
    append(leader, entry("refs/heads/main", 3));

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline
        && nodes
            .iter()
            .any(|node| !node.state().refs.contains_key("refs/heads/main"))
    {
        std::thread::sleep(Duration::from_millis(20));
    }

    let restarted = nodes.pop().expect("last node");
    let id = restarted.id();
    let addr = addrs[(id - 1) as usize];
    drop(restarted);

    let restarted = RaftNode::open_cluster(
        dir.path().join(format!("node-{id}")),
        id,
        members,
        addr,
        Some(secret),
    )
    .expect("reopen");
    restarted
        .wait_for_leader(Duration::from_secs(5))
        .expect("leader after restart");
    assert!(restarted.state().refs.contains_key("refs/heads/main"));
}

#[test]
fn three_tls_nodes_elect_a_leader_and_replicate() {
    let dir = tempfile::tempdir().expect("tempdir");
    let addrs: Vec<SocketAddr> = (0..3).map(|_| free_addr()).collect();
    let peers: BTreeMap<u64, BasicNode> = addrs
        .iter()
        .enumerate()
        .map(|(index, addr)| {
            (
                (index + 1) as u64,
                BasicNode::new(format!("localhost:{}", addr.port())),
            )
        })
        .collect();
    let (certificate, key, _certs) = certificate();
    let tls = RaftTls::from_pem(&certificate, &key, &certificate).expect("tls");

    let mut nodes = Vec::new();
    for (index, addr) in addrs.iter().enumerate() {
        nodes.push(
            RaftNode::open_cluster_tls(
                dir.path().join(format!("node-{}", index + 1)),
                (index + 1) as u64,
                peers.clone(),
                *addr,
                Some(b"tls-secret"),
                tls.clone(),
            )
            .expect("open"),
        );
    }

    nodes[0].initialize(peers).expect("initialize");
    for node in &nodes {
        node.wait_for_leader(Duration::from_secs(5))
            .expect("leader");
    }
    let leader = nodes
        .iter()
        .find(|node| node.raft().metrics().borrow_watched().state == ServerState::Leader)
        .expect("a leader");
    append(leader, entry("refs/heads/tls", 4));

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline
        && nodes
            .iter()
            .any(|node| !node.state().refs.contains_key("refs/heads/tls"))
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        nodes
            .iter()
            .all(|node| node.state().refs.contains_key("refs/heads/tls"))
    );
}

#[test]
fn three_mutual_tls_nodes_elect_a_leader_and_replicate() {
    let dir = tempfile::tempdir().expect("tempdir");
    let addrs: Vec<SocketAddr> = (0..3).map(|_| free_addr()).collect();
    let peers: BTreeMap<u64, BasicNode> = addrs
        .iter()
        .enumerate()
        .map(|(index, addr)| {
            (
                (index + 1) as u64,
                BasicNode::new(format!("localhost:{}", addr.port())),
            )
        })
        .collect();
    let (certificate, key, ca, _certs) = mutual_certificates();
    let tls = RaftTls::from_pem_mtls(&certificate, &key, &ca).expect("mtls");

    let mut nodes = Vec::new();
    for (index, addr) in addrs.iter().enumerate() {
        nodes.push(
            RaftNode::open_cluster_tls(
                dir.path().join(format!("node-{}", index + 1)),
                (index + 1) as u64,
                peers.clone(),
                *addr,
                Some(b"mtls-secret"),
                tls.clone(),
            )
            .expect("open"),
        );
    }
    nodes[0].initialize(peers).expect("initialize");
    for node in &nodes {
        node.wait_for_leader(Duration::from_secs(5))
            .expect("leader");
    }
    let leader = nodes
        .iter()
        .find(|node| node.raft().metrics().borrow_watched().state == ServerState::Leader)
        .expect("a leader");
    append(leader, entry("refs/heads/mtls", 5));

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline
        && nodes
            .iter()
            .any(|node| !node.state().refs.contains_key("refs/heads/mtls"))
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        nodes
            .iter()
            .all(|node| node.state().refs.contains_key("refs/heads/mtls"))
    );
}
