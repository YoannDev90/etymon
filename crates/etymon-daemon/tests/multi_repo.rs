//! One etyemond process serving several repositories.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use etymon_daemon::{Request, Response, call};
use etymon_repo::Repo;

#[test]
fn one_daemon_serves_two_repositories() {
    let dir = tempfile::tempdir().expect("tempdir");
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    std::fs::create_dir(&first).expect("first");
    std::fs::create_dir(&second).expect("second");
    let first = Repo::init(&first).expect("init first");
    let second = Repo::init(&second).expect("init second");

    let mut child = Command::new(env!("CARGO_BIN_EXE_etyemond"))
        .arg("--repos")
        .arg(dir.path())
        .env("ETYMON_DAEMON_IDLE", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn etyemond");

    for repo in [&first, &second] {
        let socket = repo.socket_path();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !socket.exists() {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            call(&socket, &Request::Ping).expect("ping"),
            Response::Pong,
            "{}",
            repo.root().display()
        );
    }

    // `first` goes idle while `second` keeps answering: one repository leaving
    // must not take the process, and the other repository, down with it.
    let busy_until = Instant::now() + Duration::from_millis(2_500);
    while Instant::now() < busy_until {
        assert_eq!(
            call(&second.socket_path(), &Request::Ping).expect("ping second"),
            Response::Pong
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if child.try_wait().expect("wait").is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "the daemon did not leave");
        std::thread::sleep(Duration::from_millis(50));
    }
}
