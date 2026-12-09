//! Three daemons over the real Raft transport.

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use etymon_core::oid::Oid;
use etymon_daemon::{Request, Response, call};
use etymon_log::{Entry, EntryId, Log, Operation};
use etymon_repo::Repo;

fn free_addr() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("addr")
}

fn entry(name: &str) -> Entry {
    Entry {
        previous: None,
        id: EntryId::now(),
        actor: "cluster-test".to_string(),
        epoch: 1,
        sequence: 0,
        time: 0,
        operations: vec![Operation::RefUpdated {
            name: name.to_string(),
            old: Oid::ZERO,
            new: Oid::from_bytes([7; 32]),
        }],
    }
}

struct Node {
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

struct TlsFiles {
    certificate: PathBuf,
    key: PathBuf,
    _dir: tempfile::TempDir,
}

fn certificate() -> TlsFiles {
    let dir = tempfile::tempdir().expect("tempdir");
    let generated =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("certificate");
    let certificate = dir.path().join("cert.pem");
    let key = dir.path().join("key.pem");
    std::fs::write(&certificate, generated.cert.pem()).expect("certificate");
    std::fs::write(&key, generated.key_pair.serialize_pem()).expect("key");
    TlsFiles {
        certificate,
        key,
        _dir: dir,
    }
}

fn replicate(tls: bool) {
    let dir = tempfile::tempdir().expect("tempdir");
    let addrs: Vec<SocketAddr> = (0..3).map(|_| free_addr()).collect();
    let peers = addrs
        .iter()
        .enumerate()
        .map(|(index, addr)| {
            let host = if tls {
                format!("localhost:{}", addr.port())
            } else {
                addr.to_string()
            };
            format!("{}@{host}", index + 1)
        })
        .collect::<Vec<_>>()
        .join(",");
    let secret = "daemon-cluster-secret";
    let certificates = tls.then(certificate);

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
            .env("ETYMON_RAFT_SECRET", secret)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(certificates) = &certificates {
            command
                .env("ETYMON_RAFT_TLS_CERT", &certificates.certificate)
                .env("ETYMON_RAFT_TLS_KEY", &certificates.key)
                .env("ETYMON_RAFT_TLS_CA", &certificates.certificate);
        }
        if index == 0 {
            command.env("ETYMON_RAFT_BOOTSTRAP", "1");
        }
        nodes.push(Node {
            root,
            socket,
            child: command.spawn().expect("spawn etyemond"),
        });
    }

    for node in &nodes {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !node.socket.exists() {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            node.socket.exists(),
            "daemon {} did not start",
            node.root.display()
        );
    }

    let entry = entry("refs/heads/cluster");
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut appended = false;
    while Instant::now() < deadline {
        for node in &nodes {
            let request = Request::Append {
                token: None,
                entry: entry.encode().expect("encode"),
            };
            if let Ok(Response::Appended) = call(&node.socket, &request) {
                appended = true;
                break;
            }
        }
        if appended {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(appended, "no daemon accepted the append");

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let all = nodes.iter().all(|node| {
            let repo = Repo::open(&node.root).expect("repo");
            Log::open(repo.log_dir())
                .map(|log| log.state().refs.contains_key("refs/heads/cluster"))
                .unwrap_or(false)
        });
        if all {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    for node in &nodes {
        let repo = Repo::open(&node.root).expect("repo");
        let log = Log::open(repo.log_dir()).expect("log");
        assert!(
            log.state().refs.contains_key("refs/heads/cluster"),
            "node {} did not apply the entry",
            node.root.display()
        );
    }

    for node in &mut nodes {
        let _ = call(&node.socket, &Request::Shutdown);
        let _ = node.child.wait();
    }
}

#[test]
fn three_daemons_elect_a_leader_and_replicate_an_append() {
    replicate(false);
}

#[test]
fn three_daemons_replicate_an_append_over_tls() {
    replicate(true);
}
