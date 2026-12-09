//! Real-process chaos and failover, behind the `chaos` feature.
#![cfg(feature = "chaos")]

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use etymon_core::oid::Oid;
use etymon_daemon::{Request, Response, call};
use etymon_log::{Entry, EntryId, Log, Operation};
use etymon_repo::Repo;

fn free_addr() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("addr")
}

fn entry(name: &str, value: u8, epoch: u64) -> Entry {
    Entry {
        previous: None,
        id: EntryId::now(),
        actor: "chaos".to_string(),
        epoch,
        sequence: 0,
        time: 0,
        operations: vec![Operation::RefUpdated {
            name: name.to_string(),
            old: Oid::ZERO,
            new: Oid::from_bytes([value; 32]),
        }],
    }
}

struct Node {
    id: u64,
    addr: SocketAddr,
    root: PathBuf,
    socket: PathBuf,
    child: Child,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Cluster {
    _dir: tempfile::TempDir,
    peers: String,
    nodes: Vec<Node>,
}

impl Cluster {
    fn start() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let addrs: Vec<SocketAddr> = (0..3).map(|_| free_addr()).collect();
        let peers = addrs
            .iter()
            .enumerate()
            .map(|(index, addr)| format!("{}@{addr}", index + 1))
            .collect::<Vec<_>>()
            .join(",");

        let mut nodes = Vec::new();
        for (index, addr) in addrs.iter().enumerate() {
            let root = dir.path().join(format!("node-{}", index + 1));
            std::fs::create_dir_all(&root).expect("root");
            let repo = Repo::init(&root).expect("init");
            let socket = repo.socket_path();
            let mut command = Command::new(env!("CARGO_BIN_EXE_etyemond"));
            command
                .current_dir(&root)
                .env("ETYMON_DAEMON_IDLE", "0")
                .env("ETYMON_RAFT_PEERS", &peers)
                .env("ETYMON_RAFT_NODE_ID", (index + 1).to_string())
                .env("ETYMON_RAFT_LISTEN", addr.to_string())
                .env("ETYMON_RAFT_SECRET", "chaos-secret")
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if index == 0 {
                command.env("ETYMON_RAFT_BOOTSTRAP", "1");
            }
            nodes.push(Node {
                id: (index + 1) as u64,
                addr: *addr,
                root,
                socket,
                child: command.spawn().expect("spawn etyemond"),
            });
        }

        let cluster = Self {
            _dir: dir,
            peers,
            nodes,
        };
        for node in &cluster.nodes {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline && !node.socket.exists() {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(node.socket.exists(), "daemon {} did not start", node.id);
        }
        cluster.wait_for_leader(Duration::from_secs(10));
        cluster
    }

    fn signal(&self, index: usize, signal: &str) {
        let status = Command::new("kill")
            .arg(format!("-{signal}"))
            .arg(self.nodes[index].child.id().to_string())
            .status()
            .expect("kill");
        assert!(status.success(), "kill -{signal} failed");
    }

    fn leader(&self) -> Option<(usize, u64)> {
        for (index, node) in self.nodes.iter().enumerate() {
            let Ok(Response::Leader { id: Some(id) }) = call(&node.socket, &Request::Leader) else {
                continue;
            };
            if id == node.id {
                return Some((index, id));
            }
        }
        None
    }

    fn wait_for_leader(&self, timeout: Duration) -> (usize, u64) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(leader) = self.leader() {
                return leader;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no leader within {timeout:?}");
    }

    fn append(&self, index: usize, entry: &Entry) -> Response {
        call(
            &self.nodes[index].socket,
            &Request::Append {
                token: None,
                entry: entry.encode().expect("encode"),
            },
        )
        .expect("append")
    }

    fn append_until(&self, index: usize, entry: &Entry, timeout: Duration) -> Duration {
        let started = Instant::now();
        let deadline = started + timeout;
        while Instant::now() < deadline {
            match self.append(index, entry) {
                Response::Appended => return started.elapsed(),
                Response::Error(error) if error.contains("not the leader") => {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("append did not succeed within {timeout:?}");
    }

    fn state(&self, index: usize) -> etymon_log::State {
        let repo = Repo::open(&self.nodes[index].root).expect("repo");
        Log::open(repo.log_dir()).expect("log").state().clone()
    }

    fn wait_for_ref(&self, name: &str, timeout: Duration) {
        self.wait_for_ref_on(&[0, 1, 2], name, timeout);
    }

    fn wait_for_ref_on(&self, indices: &[usize], name: &str, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if indices
                .iter()
                .all(|index| self.state(*index).refs.contains_key(name))
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("not every surviving node applied {name}");
    }
}

#[test]
fn a_paused_quorum_accepts_no_write() {
    let cluster = Cluster::start();
    let (leader, _) = cluster.wait_for_leader(Duration::from_secs(5));
    let first = entry("refs/heads/main", 1, 1);
    assert_eq!(cluster.append(leader, &first), Response::Appended);

    let followers: Vec<usize> = (0..3).filter(|index| *index != leader).collect();
    for index in &followers {
        cluster.signal(*index, "STOP");
    }

    let blocked = entry("refs/heads/blocked", 2, 1);
    let socket = cluster.nodes[leader].socket.clone();
    let bytes = blocked.encode().expect("encode");
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let response = call(
            &socket,
            &Request::Append {
                token: None,
                entry: bytes,
            },
        );
        let _ = sender.send(response);
    });

    if let Ok(Ok(Response::Appended)) = receiver.recv_timeout(Duration::from_secs(1)) {
        panic!("the leader committed without a quorum");
    }
    assert_eq!(cluster.state(leader).sequence, 1);

    for index in &followers {
        cluster.signal(*index, "CONT");
    }
    let _ = receiver.recv_timeout(Duration::from_secs(10));
    let (leader, _) = cluster.wait_for_leader(Duration::from_secs(10));
    cluster.append_until(leader, &blocked, Duration::from_secs(10));
    cluster.wait_for_ref("refs/heads/blocked", Duration::from_secs(10));
    for index in 0..3 {
        assert_eq!(cluster.state(index).sequence, 2);
    }
}

#[test]
fn leader_failover_stays_under_two_seconds_and_rejects_stale_epoch() {
    let cluster = Cluster::start();
    let (leader, _) = cluster.wait_for_leader(Duration::from_secs(5));
    let first = entry("refs/heads/main", 3, 5);
    cluster.append_until(leader, &first, Duration::from_secs(5));
    cluster.wait_for_ref("refs/heads/main", Duration::from_secs(10));

    cluster.signal(leader, "KILL");
    let started = Instant::now();
    let survivors: Vec<usize> = (0..3).filter(|index| *index != leader).collect();
    let deadline = started + Duration::from_secs(5);
    let new_leader = 'leader: loop {
        for index in &survivors {
            if let Ok(Response::Leader { id: Some(id) }) =
                call(&cluster.nodes[*index].socket, &Request::Leader)
                && id != cluster.nodes[leader].id
            {
                break 'leader (index, id);
            }
        }
        assert!(Instant::now() < deadline, "no new leader");
        std::thread::sleep(Duration::from_millis(10));
    };

    let second = entry("refs/heads/after", 4, 5);
    cluster.append_until(*new_leader.0, &second, Duration::from_secs(5));
    let elapsed = started.elapsed();
    eprintln!("failover to first append: {elapsed:?}");
    assert!(
        elapsed < Duration::from_secs(2),
        "failover took {elapsed:?}"
    );
    cluster.wait_for_ref_on(&survivors, "refs/heads/after", Duration::from_secs(10));

    let stale = entry("refs/heads/stale", 5, 4);
    assert!(matches!(
        cluster.append(*new_leader.0, &stale),
        Response::Error(_)
    ));
    assert!(
        !cluster
            .state(*new_leader.0)
            .refs
            .contains_key("refs/heads/stale")
    );
}

#[test]
fn a_resumed_follower_forwards_writes_and_catches_up() {
    let cluster = Cluster::start();
    let (leader, _) = cluster.wait_for_leader(Duration::from_secs(5));
    let first = entry("refs/heads/main", 6, 1);
    cluster.append_until(leader, &first, Duration::from_secs(5));
    cluster.wait_for_ref("refs/heads/main", Duration::from_secs(10));

    let paused = (0..3)
        .find(|index| *index != leader)
        .expect("a follower to pause");
    cluster.signal(paused, "STOP");
    let missed = entry("refs/heads/while-paused", 7, 1);
    cluster.append_until(leader, &missed, Duration::from_secs(10));
    cluster.signal(paused, "CONT");

    // The follower missed an entry while it was stopped. A write sent to it must
    // reach the leader and come back committed, not be applied at the follower's
    // stale sequence, and the follower must end up holding both entries.
    let after = entry("refs/heads/after-resume", 8, 1);
    cluster.append_until(paused, &after, Duration::from_secs(15));
    cluster.wait_for_ref("refs/heads/after-resume", Duration::from_secs(15));
    for index in 0..3 {
        let state = cluster.state(index);
        assert_eq!(state.sequence, 3, "node {} fell behind", index + 1);
        assert!(
            state.refs.contains_key("refs/heads/while-paused"),
            "node {} lost the entry it missed",
            index + 1
        );
    }
}

#[test]
fn a_restarted_follower_catches_up() {
    let mut cluster = Cluster::start();
    let (leader, _) = cluster.wait_for_leader(Duration::from_secs(5));
    let first = entry("refs/heads/main", 7, 1);
    cluster.append_until(leader, &first, Duration::from_secs(5));
    cluster.wait_for_ref("refs/heads/main", Duration::from_secs(10));

    let follower = (0..3).find(|index| *index != leader).expect("follower");
    cluster.signal(follower, "KILL");
    let _ = cluster.nodes[follower].child.wait();
    let second = entry("refs/heads/after-restart", 8, 1);
    cluster.append_until(leader, &second, Duration::from_secs(5));
    let survivors: Vec<usize> = (0..3).filter(|index| *index != follower).collect();
    cluster.wait_for_ref_on(
        &survivors,
        "refs/heads/after-restart",
        Duration::from_secs(10),
    );

    let (root, socket, id, addr) = {
        let node = &cluster.nodes[follower];
        (node.root.clone(), node.socket.clone(), node.id, node.addr)
    };
    let mut command = Command::new(env!("CARGO_BIN_EXE_etyemond"));
    command
        .current_dir(&root)
        .env("ETYMON_DAEMON_IDLE", "0")
        .env("ETYMON_RAFT_PEERS", &cluster.peers)
        .env("ETYMON_RAFT_NODE_ID", id.to_string())
        .env("ETYMON_RAFT_LISTEN", addr.to_string())
        .env("ETYMON_RAFT_SECRET", "chaos-secret")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cluster.nodes[follower].child = command.spawn().expect("restart etyemond");

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if call(&socket, &Request::Ping).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    cluster.wait_for_ref("refs/heads/after-restart", Duration::from_secs(10));
}

#[test]
fn a_token_from_a_dead_agent_cannot_write() {
    let cluster = Cluster::start();
    let (leader, _) = cluster.wait_for_leader(Duration::from_secs(5));
    let Response::Granted { token, .. } = call(
        &cluster.nodes[leader].socket,
        &Request::Acquire {
            name: "refs/heads/leased".to_string(),
            holder: "agent".to_string(),
            ttl: 1,
        },
    )
    .expect("acquire") else {
        panic!("expected a lease");
    };
    std::thread::sleep(Duration::from_millis(1200));
    let stale = entry("refs/heads/leased", 6, 1);
    let response = call(
        &cluster.nodes[leader].socket,
        &Request::Append {
            token: Some(token),
            entry: stale.encode().expect("encode"),
        },
    )
    .expect("append");
    assert!(matches!(response, Response::Error(_)), "{response:?}");
    assert!(!cluster.state(leader).refs.contains_key("refs/heads/leased"));
}
