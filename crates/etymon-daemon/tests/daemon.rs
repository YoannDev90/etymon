//! The daemon over a real socket.

use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use etymon_core::oid::Oid;
use etymon_daemon::{
    Authority, Policy, Principal, Request, Response, Scope, call, call_authenticated, current_uid,
};
use etymon_log::{Entry, EntryId, Log, Operation};
use etymon_repo::Repo;

fn start(dir: &Path) -> (PathBuf, JoinHandle<()>) {
    let repo = Repo::init(dir).expect("init");
    let socket = repo.socket_path();
    let root = repo.root().to_path_buf();

    let bound = socket.clone();
    let handle = std::thread::spawn(move || {
        let repo = Repo::open(&root).expect("open");
        etymon_daemon::serve(&repo, &bound).expect("serve");
    });

    wait_until_ready(&socket);
    (socket, handle)
}

fn wait_until_ready(socket: &Path) {
    for _ in 0..200 {
        if call(socket, &Request::Ping).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the daemon did not start");
}

fn start_existing(dir: &Path) -> (PathBuf, JoinHandle<()>) {
    let repo = Repo::open(dir).expect("open");
    let socket = repo.socket_path();
    let root = repo.root().to_path_buf();

    let bound = socket.clone();
    let handle = std::thread::spawn(move || {
        let repo = Repo::open(&root).expect("open");
        etymon_daemon::serve(&repo, &bound).expect("serve");
    });

    wait_until_ready(&socket);
    (socket, handle)
}

fn start_with_policy(dir: &Path, policy: Policy) -> (PathBuf, JoinHandle<()>) {
    let repo = Repo::init(dir).expect("init");
    let socket = repo.socket_path();
    let root = repo.root().to_path_buf();

    let bound = socket.clone();
    let handle = std::thread::spawn(move || {
        let repo = Repo::open(&root).expect("open");
        etymon_daemon::serve_with_policy(&repo, &bound, policy).expect("serve");
    });

    wait_until_ready(&socket);
    (socket, handle)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64
}

fn entry(name: &str, new: u8) -> Entry {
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
            new: Oid::from_bytes([new; 32]),
        }],
    }
}

fn stop(socket: &Path, handle: JoinHandle<()>) {
    let _ = call(socket, &Request::Shutdown);
    handle.join().expect("daemon thread");
}

#[test]
fn the_daemon_answers_a_ping() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (socket, handle) = start(dir.path());

    assert_eq!(call(&socket, &Request::Ping).expect("ping"), Response::Pong);

    stop(&socket, handle);
}

#[test]
fn concurrent_appends_are_ordered_by_the_daemon() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (socket, handle) = start(dir.path());

    let mut writers = Vec::new();
    for index in 0..8u8 {
        let socket = socket.clone();
        writers.push(std::thread::spawn(move || {
            let response = call(
                &socket,
                &Request::Append {
                    token: None,
                    entry: entry(&format!("refs/heads/b{index}"), index + 1)
                        .encode()
                        .expect("encode"),
                },
            )
            .expect("call");
            assert_eq!(response, Response::Appended);
        }));
    }
    for writer in writers {
        writer.join().expect("writer");
    }

    stop(&socket, handle);

    let log = Log::open(Repo::open(dir.path()).expect("open").log_dir()).expect("log");
    assert_eq!(log.entries().len(), 8);
    let sequences: Vec<u64> = log.entries().iter().map(|entry| entry.sequence).collect();
    assert_eq!(sequences, (1..=8).collect::<Vec<_>>());
    assert_eq!(log.state().refs.len(), 8);
}

#[test]
fn a_restart_preserves_the_raft_log() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (socket, handle) = start(dir.path());
    assert_eq!(
        call(
            &socket,
            &Request::Append {
                token: None,
                entry: entry("refs/heads/first", 1).encode().expect("encode"),
            },
        )
        .expect("append"),
        Response::Appended
    );
    stop(&socket, handle);

    let (socket, handle) = start_existing(dir.path());
    assert_eq!(
        call(
            &socket,
            &Request::Append {
                token: None,
                entry: entry("refs/heads/second", 2).encode().expect("encode"),
            },
        )
        .expect("append"),
        Response::Appended
    );
    stop(&socket, handle);

    let log = Log::open(Repo::open(dir.path()).expect("open").log_dir()).expect("log");
    assert_eq!(log.entries().len(), 2);
    assert_eq!(
        log.entries()
            .iter()
            .map(|entry| entry.sequence)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(log.state().refs.len(), 2);
}

#[test]
fn a_snapshot_request_compacts_the_log() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (socket, handle) = start(dir.path());
    assert_eq!(
        call(
            &socket,
            &Request::Append {
                token: None,
                entry: entry("refs/heads/main", 1).encode().expect("encode"),
            },
        )
        .expect("append"),
        Response::Appended
    );
    assert_eq!(
        call(&socket, &Request::Snapshot).expect("snapshot"),
        Response::Snapshot { sequence: 1 }
    );
    assert_eq!(
        call(
            &socket,
            &Request::Append {
                token: None,
                entry: entry("refs/heads/next", 2).encode().expect("encode"),
            },
        )
        .expect("append"),
        Response::Appended
    );
    stop(&socket, handle);
    let log = Log::open(Repo::open(dir.path()).expect("open").log_dir()).expect("log");
    assert_eq!(log.state().sequence, 2);
    assert!(log.state().refs.contains_key("refs/heads/main"));
}

#[test]
fn a_replayed_entry_is_not_written_twice() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (socket, handle) = start(dir.path());

    let bytes = entry("refs/heads/main", 1).encode().expect("encode");
    for _ in 0..2 {
        assert_eq!(
            call(
                &socket,
                &Request::Append {
                    token: None,
                    entry: bytes.clone(),
                },
            )
            .expect("append"),
            Response::Appended
        );
    }

    stop(&socket, handle);

    let log = Log::open(Repo::open(dir.path()).expect("open").log_dir()).expect("log");
    assert_eq!(log.entries().len(), 1);
    assert_eq!(log.state().sequence, 1);
}

#[test]
fn a_lease_keeps_other_holders_out() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (socket, handle) = start(dir.path());

    let granted = call(
        &socket,
        &Request::Acquire {
            name: "refs/heads/main".to_string(),
            holder: "alice".to_string(),
            ttl: 60,
        },
    )
    .expect("acquire");
    let Response::Granted { token, .. } = granted else {
        panic!("expected a lease, got {granted:?}");
    };

    let refused = call(
        &socket,
        &Request::Acquire {
            name: "refs/heads/main".to_string(),
            holder: "bob".to_string(),
            ttl: 60,
        },
    )
    .expect("acquire");
    assert!(matches!(refused, Response::Error(_)), "{refused:?}");

    let without = call(
        &socket,
        &Request::Append {
            token: None,
            entry: entry("refs/heads/main", 1).encode().expect("encode"),
        },
    )
    .expect("append");
    assert!(matches!(without, Response::Error(_)), "{without:?}");

    let with = call(
        &socket,
        &Request::Append {
            token: Some(token.clone()),
            entry: entry("refs/heads/main", 1).encode().expect("encode"),
        },
    )
    .expect("append");
    assert_eq!(with, Response::Appended);

    let holders = call(&socket, &Request::Holders).expect("holders");
    let Response::Holders(holders) = holders else {
        panic!("expected holders");
    };
    assert_eq!(holders.len(), 1);
    assert_eq!(holders[0].holder, "alice");

    assert_eq!(
        call(&socket, &Request::Release { token }).expect("release"),
        Response::Released
    );

    stop(&socket, handle);
}

#[test]
fn advancing_the_epoch_invalidates_old_leases_and_claims() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (socket, handle) = start(dir.path());

    let Response::Granted { token, .. } = call(
        &socket,
        &Request::Acquire {
            name: "refs/heads/main".to_string(),
            holder: "alice".to_string(),
            ttl: 60,
        },
    )
    .expect("acquire") else {
        panic!("expected a lease");
    };
    let Response::Claimed { token: claim, .. } = call(
        &socket,
        &Request::Claim {
            prefix: "src".to_string(),
            holder: "alice".to_string(),
            ttl: 60,
        },
    )
    .expect("claim") else {
        panic!("expected a claim");
    };

    assert_eq!(
        call(&socket, &Request::Epoch).expect("epoch"),
        Response::Epoch { epoch: 1 }
    );
    assert_eq!(
        call(&socket, &Request::Advance { epoch: 2 }).expect("advance"),
        Response::Advanced { epoch: 2 }
    );
    assert_eq!(
        call(&socket, &Request::Epoch).expect("epoch"),
        Response::Epoch { epoch: 2 }
    );

    let Response::Granted {
        token: fresh_token, ..
    } = call(
        &socket,
        &Request::Acquire {
            name: "refs/heads/main".to_string(),
            holder: "bob".to_string(),
            ttl: 60,
        },
    )
    .expect("acquire")
    else {
        panic!("expected a lease in the new epoch");
    };

    let stale = call(
        &socket,
        &Request::Append {
            token: Some(token),
            entry: entry("refs/heads/main", 1).encode().expect("encode"),
        },
    )
    .expect("append");
    assert!(matches!(stale, Response::Error(_)), "{stale:?}");

    let stale_claim = call(&socket, &Request::ReleaseClaim { token: claim }).expect("release");
    assert!(matches!(stale_claim, Response::Error(_)), "{stale_claim:?}");

    let backwards = call(&socket, &Request::Advance { epoch: 1 }).expect("advance");
    assert!(matches!(backwards, Response::Error(_)), "{backwards:?}");

    assert_eq!(
        call(
            &socket,
            &Request::Append {
                token: Some(fresh_token),
                entry: entry("refs/heads/main", 2).encode().expect("encode"),
            },
        )
        .expect("append"),
        Response::Appended
    );

    stop(&socket, handle);
}

#[test]
fn claims_are_advisory_and_visible() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (socket, handle) = start(dir.path());

    let claimed = call(
        &socket,
        &Request::Claim {
            prefix: "src".to_string(),
            holder: "alice".to_string(),
            ttl: 60,
        },
    )
    .expect("claim");
    let Response::Claimed { token, .. } = claimed else {
        panic!("expected a claim, got {claimed:?}");
    };

    let refused = call(
        &socket,
        &Request::Claim {
            prefix: "src/lib.rs".to_string(),
            holder: "bob".to_string(),
            ttl: 60,
        },
    )
    .expect("claim");
    assert!(matches!(refused, Response::Error(_)), "{refused:?}");

    let again = call(
        &socket,
        &Request::Claim {
            prefix: "src/main.rs".to_string(),
            holder: "alice".to_string(),
            ttl: 60,
        },
    )
    .expect("claim");
    assert_eq!(
        again,
        Response::Claimed {
            token: token.clone(),
            ttl: 60
        }
    );

    let listed = call(&socket, &Request::Claims).expect("claims");
    let Response::Claims(claims) = listed else {
        panic!("expected claims");
    };
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].prefix, "src");
    assert_eq!(claims[0].holder, "alice");

    // A claim is advisory: it never blocks an append the way a lease does.
    let appended = call(
        &socket,
        &Request::Append {
            token: None,
            entry: entry("refs/heads/main", 1).encode().expect("encode"),
        },
    )
    .expect("append");
    assert_eq!(appended, Response::Appended);

    assert_eq!(
        call(&socket, &Request::ReleaseClaim { token }).expect("release"),
        Response::ClaimReleased
    );
    let allowed = call(
        &socket,
        &Request::Claim {
            prefix: "src/lib.rs".to_string(),
            holder: "bob".to_string(),
            ttl: 60,
        },
    )
    .expect("claim");
    assert!(matches!(allowed, Response::Claimed { .. }));

    stop(&socket, handle);
}

#[test]
fn an_expired_lease_stops_protecting() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (socket, handle) = start(dir.path());

    let granted = call(
        &socket,
        &Request::Acquire {
            name: "refs/heads/main".to_string(),
            holder: "alice".to_string(),
            ttl: 1,
        },
    )
    .expect("acquire");
    assert!(matches!(granted, Response::Granted { .. }));

    std::thread::sleep(Duration::from_millis(1200));

    let free = call(
        &socket,
        &Request::Append {
            token: None,
            entry: entry("refs/heads/main", 1).encode().expect("encode"),
        },
    )
    .expect("append");
    assert_eq!(free, Response::Appended);

    stop(&socket, handle);
}

#[test]
fn the_daemon_writes_the_index_and_checks_the_marker() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let mut daemon = etymon_daemon::Daemon::open(&repo).expect("open");

    let stamps = etymon_repo::Index::default().encode();

    // A marker from some other watch is not this daemon's to vouch for.
    let stranger = daemon.handle(Request::Record {
        stamps: stamps.clone(),
        watcher: Some((1, 9)),
    });
    assert!(matches!(stranger, Response::Recorded));
    let written = etymon_repo::Index::read(&repo.index_path());
    assert_eq!(written.watcher(), None, "a stranger's marker was kept");

    let Response::Watching { started, version } =
        daemon.handle(Request::Watching { root: Vec::new() })
    else {
        panic!("no watcher");
    };
    assert!(version <= 1);

    let recorded = daemon.handle(Request::Record {
        stamps,
        watcher: Some((started, 7)),
    });
    assert!(matches!(recorded, Response::Recorded));
    let written = etymon_repo::Index::read(&repo.index_path());
    assert_eq!(written.watcher(), Some((started, 7)));
}

#[test]
fn a_token_without_the_append_scope_cannot_append() {
    let dir = tempfile::tempdir().expect("tempdir");
    let authority = Authority::new([9; 32]);
    let policy = Policy::new(current_uid()).with_authority(authority.clone());
    let (socket, handle) = start_with_policy(dir.path(), policy);
    let token = authority
        .issue(&Principal::new("reader", [Scope::Read]), 60, now())
        .expect("token");

    let refused = call_authenticated(
        &socket,
        &token,
        &Request::Append {
            token: None,
            entry: entry("refs/heads/main", 1).encode().expect("encode"),
        },
    )
    .expect("call");
    assert_eq!(refused, Response::Error("not authorized".to_string()));

    let lease = call_authenticated(
        &socket,
        &token,
        &Request::Acquire {
            name: "refs/heads/main".to_string(),
            holder: "reader".to_string(),
            ttl: 60,
        },
    )
    .expect("acquire");
    assert_eq!(lease, Response::Error("not authorized".to_string()));

    stop(&socket, handle);
}

#[test]
fn an_append_token_cannot_advance_or_stop_the_daemon() {
    let dir = tempfile::tempdir().expect("tempdir");
    let authority = Authority::new([10; 32]);
    let policy = Policy::new(current_uid()).with_authority(authority.clone());
    let (socket, handle) = start_with_policy(dir.path(), policy);
    let token = authority
        .issue(&Principal::new("writer", [Scope::Append]), 60, now())
        .expect("token");

    let advance =
        call_authenticated(&socket, &token, &Request::Advance { epoch: 2 }).expect("advance call");
    assert_eq!(advance, Response::Error("not authorized".to_string()));

    let shutdown = call_authenticated(&socket, &token, &Request::Shutdown).expect("shutdown call");
    assert_eq!(shutdown, Response::Error("not authorized".to_string()));

    let record = call_authenticated(
        &socket,
        &token,
        &Request::Record {
            stamps: Vec::new(),
            watcher: None,
        },
    )
    .expect("record call");
    assert_eq!(record, Response::Error("not authorized".to_string()));

    stop(&socket, handle);
}

#[test]
fn an_admin_token_can_advance_and_the_entry_records_its_principal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let authority = Authority::new([11; 32]);
    let policy = Policy::new(current_uid()).with_authority(authority.clone());
    let (socket, handle) = start_with_policy(dir.path(), policy);
    let token = authority
        .issue(
            &Principal::new("agent-a", [Scope::Append, Scope::Admin]),
            60,
            now(),
        )
        .expect("token");

    assert_eq!(
        call_authenticated(
            &socket,
            &token,
            &Request::Append {
                token: None,
                entry: entry("refs/heads/main", 1).encode().expect("encode"),
            },
        )
        .expect("append"),
        Response::Appended
    );
    assert_eq!(
        call_authenticated(&socket, &token, &Request::Advance { epoch: 2 }).expect("advance"),
        Response::Advanced { epoch: 2 }
    );

    stop(&socket, handle);

    let log = Log::open(Repo::open(dir.path()).expect("open").log_dir()).expect("log");
    assert_eq!(log.entries().len(), 1);
    assert_eq!(log.entries()[0].actor, "agent-a");
}

#[test]
fn a_token_from_another_uid_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let authority = Authority::new([12; 32]);
    let policy = Policy::new(current_uid()).with_authority(authority.clone());
    let (socket, handle) = start_with_policy(dir.path(), policy);
    let other_uid = current_uid().saturating_add(1);
    let token = authority
        .issue(&Principal::with_uid(other_uid, [Scope::Admin]), 60, now())
        .expect("token");

    let refused = call_authenticated(&socket, &token, &Request::Ping).expect("ping");
    assert_eq!(refused, Response::Error("not authorized".to_string()));

    stop(&socket, handle);
}

#[test]
fn a_token_whose_lease_expired_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (socket, handle) = start(dir.path());

    let Response::Granted { token, .. } = call(
        &socket,
        &Request::Acquire {
            name: "refs/heads/main".to_string(),
            holder: "agent".to_string(),
            ttl: 1,
        },
    )
    .expect("acquire") else {
        panic!("expected a lease");
    };

    std::thread::sleep(Duration::from_millis(1200));

    let stale = call(
        &socket,
        &Request::Append {
            token: Some(token),
            entry: entry("refs/heads/main", 1).encode().expect("encode"),
        },
    )
    .expect("append");
    assert!(matches!(stale, Response::Error(_)), "{stale:?}");

    let log = Log::open(Repo::open(dir.path()).expect("open").log_dir()).expect("log");
    assert!(log.entries().is_empty());

    stop(&socket, handle);
}

#[test]
fn an_expired_token_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let authority = Authority::new([13; 32]);
    let policy = Policy::new(current_uid()).with_authority(authority.clone());
    let (socket, handle) = start_with_policy(dir.path(), policy);
    let token = authority
        .issue(&Principal::new("old", [Scope::Admin]), 1, now() - 10)
        .expect("token");

    let refused = call_authenticated(&socket, &token, &Request::Ping).expect("ping");
    assert_eq!(refused, Response::Error("not authorized".to_string()));

    stop(&socket, handle);
}

#[test]
fn a_peer_with_another_uid_is_not_authorized() {
    let dir = tempfile::tempdir().expect("tempdir");
    let authority = Authority::new([14; 32]);
    let policy = Policy::new(current_uid().wrapping_add(1)).with_authority(authority.clone());
    let (socket, handle) = start_with_policy(dir.path(), policy);

    let refused = call(&socket, &Request::Ping).expect("ping");
    assert_eq!(refused, Response::Error("not authorized".to_string()));

    let token = authority
        .issue(
            &Principal::with_uid(current_uid(), [Scope::Admin]),
            60,
            now(),
        )
        .expect("token");
    assert_eq!(
        call_authenticated(&socket, &token, &Request::Shutdown).expect("shutdown"),
        Response::Bye
    );
    handle.join().expect("daemon thread");
}

/// A tree from `path=body` pairs, creating the directories a slash names.
fn files(repo: &Repo, paths: &[(&str, &str)]) -> Oid {
    use etymon_core::object::Object;
    use etymon_core::tree::{EntryMode, Tree, TreeEntry};

    let mut entries: Vec<(String, Oid, bool)> = Vec::new();
    for (path, body) in paths {
        match path.split_once('/') {
            Some((directory, _)) => {
                if entries.iter().any(|(name, _, _)| name == directory) {
                    continue;
                }
                let prefix = format!("{directory}/");
                let nested: Vec<(&str, &str)> = paths
                    .iter()
                    .filter_map(|(other, body)| {
                        other.strip_prefix(&prefix).map(|tail| (tail, *body))
                    })
                    .collect();
                entries.push((directory.to_string(), files(repo, &nested), true));
            }
            None => {
                let blob = repo
                    .write_object(&Object::Blob(body.as_bytes().to_vec()))
                    .expect("blob");
                entries.push((path.to_string(), blob, false));
            }
        }
    }
    let entries: Vec<TreeEntry> = entries
        .into_iter()
        .map(|(name, oid, is_directory)| {
            let mode = if is_directory {
                EntryMode::Tree
            } else {
                EntryMode::File
            };
            TreeEntry::new(mode, name, oid).expect("entry")
        })
        .collect();
    repo.write_object(&Object::Tree(Tree::new(entries).expect("tree")))
        .expect("tree oid")
}

fn commit(repo: &Repo, tree: Oid, parents: &[Oid], message: &str) -> Oid {
    let identity =
        etymon_core::commit::Identity::new("t", "t@example.com", 0, "+0000").expect("identity");
    etymon_repo::create_commit(
        repo,
        tree,
        parents,
        &identity,
        &identity,
        message.as_bytes(),
        Vec::new(),
    )
    .expect("commit")
}

fn moving(name: &str, old: Oid, new: Oid) -> Entry {
    Entry {
        previous: None,
        id: EntryId::now(),
        actor: "test".to_string(),
        epoch: 1,
        sequence: 0,
        time: 0,
        operations: vec![Operation::RefUpdated {
            name: name.to_string(),
            old,
            new,
        }],
    }
}

fn append(socket: &Path, entry: Entry) -> Response {
    call(
        socket,
        &Request::Append {
            token: None,
            entry: entry.encode().expect("encode"),
        },
    )
    .expect("call")
}

#[test]
fn the_daemon_refuses_a_forbidden_change_on_a_protected_ref() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let policy = "[[rule]]\nname = \"keys\"\npath = \"*.pem\"\naction = \"forbidden\"\nreason = \"never in history\"\n";
    let base = commit(&repo, files(&repo, &[("OWNERS.toml", policy)]), &[], "base");
    let bad = commit(
        &repo,
        files(&repo, &[("OWNERS.toml", policy), ("key.pem", "secret\n")]),
        &[base],
        "leak a key",
    );
    let clean = commit(
        &repo,
        files(
            &repo,
            &[("OWNERS.toml", policy), ("src.rs", "fn main() {}\n")],
        ),
        &[base],
        "harmless",
    );

    let (socket, handle) = start_existing(dir.path());

    // A ref that appears is not judged: the gate is about a change reaching a
    // shared branch, and `clone` or `git import` would otherwise be refused by the
    // history they carry.
    assert_eq!(
        append(&socket, moving("refs/heads/main", Oid::ZERO, base)),
        Response::Appended
    );
    assert_eq!(
        append(&socket, moving("refs/heads/work", Oid::ZERO, base)),
        Response::Appended
    );

    // `main` is guarded by default: the same commit the client would have refused
    // at commit time is refused here, whoever sends it.
    let refused = append(&socket, moving("refs/heads/main", base, bad));
    let Response::Error(reason) = refused else {
        panic!("expected a refusal, got {refused:?}");
    };
    assert!(reason.contains("forbidden"), "{reason}");
    assert!(reason.contains("key.pem"), "{reason}");

    // A branch nobody protected still takes it, so the gate is about the ref and
    // not about the change.
    assert_eq!(
        append(&socket, moving("refs/heads/work", base, bad)),
        Response::Appended
    );

    // A change no rule names lands on `main` as before.
    assert_eq!(
        append(&socket, moving("refs/heads/main", base, clean)),
        Response::Appended
    );

    stop(&socket, handle);
    let log = Log::open(Repo::open(dir.path()).expect("open").log_dir()).expect("log");
    assert_eq!(
        log.state().refs.get("refs/heads/main").copied(),
        Some(clean)
    );
    assert_eq!(log.state().refs.get("refs/heads/work").copied(), Some(bad));
}

#[test]
fn the_daemon_judges_a_merge_by_the_integration_gate_and_a_commit_by_the_commit_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let policy = "[[rule]]\nname = \"api\"\npath = \"src/**\"\naction = \"review\"\nowners = [\"uid:12345\"]\n";
    let base = commit(
        &repo,
        files(
            &repo,
            &[("OWNERS.toml", policy), ("src/lib.rs", "pub fn api() {}\n")],
        ),
        &[],
        "base",
    );
    let side = commit(
        &repo,
        files(
            &repo,
            &[
                ("OWNERS.toml", policy),
                ("src/lib.rs", "pub fn api() { 1 }\n"),
            ],
        ),
        &[base],
        "side",
    );
    // What `integrate` writes: a merge that brings the reviewed change into `main`.
    let merge = commit(
        &repo,
        files(
            &repo,
            &[
                ("OWNERS.toml", policy),
                ("src/lib.rs", "pub fn api() { 1 }\n"),
            ],
        ),
        &[base, side],
        "merge side into main",
    );

    let (socket, handle) = start_existing(dir.path());
    for name in ["refs/heads/main", "refs/heads/work"] {
        assert_eq!(
            append(&socket, moving(name, Oid::ZERO, base)),
            Response::Appended
        );
    }

    // Nobody approved `side`, so the merge cannot land on the protected branch.
    let refused = append(&socket, moving("refs/heads/main", base, merge));
    let Response::Error(reason) = refused else {
        panic!("expected a refusal, got {refused:?}");
    };
    assert!(reason.contains("approval"), "{reason}");

    // The same change committed straight onto an unprotected branch is what the
    // commit gate allows: `review` decides what is merged in, not what is written.
    assert_eq!(
        append(&socket, moving("refs/heads/work", base, side)),
        Response::Appended
    );

    stop(&socket, handle);
}
