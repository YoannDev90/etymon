//! End-to-end tests of the CLI against the multi-repository server.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use etymon_auth::Scope;
use etymon_server::auth::{StaticTokens, token_entry};
use etymon_server::config::TokenFile;
use etymon_server::route::RepositoryName;
use etymon_server::server::{Repositories, Server};

fn run(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_etymon"));
    command
        .current_dir(dir)
        .env("ETYMON_NO_DAEMON", "1")
        .env("ETYMON_NAME", "Test")
        .env("ETYMON_EMAIL", "test@example.com")
        .args(args);
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run etymon")
}

fn assert_ok(output: &Output) {
    assert!(
        output.status.success(),
        "status: {:?}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn demo(repositories: &Repositories) {
    repositories
        .create(&RepositoryName::parse("demo").expect("name"))
        .expect("create repository");
}

#[test]
fn push_clone_and_pull_through_a_url_remote() {
    let data = tempfile::tempdir().expect("data");
    let repositories = Repositories::new(data.path());
    demo(&repositories);
    let server = Server::bind(repositories, "127.0.0.1:0").expect("server");
    let url = format!("http://127.0.0.1:{}/v1/repos/demo", server.addr().port());

    let source = tempfile::tempdir().expect("source");
    assert_ok(&run(source.path(), &["init"], &[]));
    fs::write(source.path().join("a.txt"), b"first\n").expect("write");
    assert_ok(&run(source.path(), &["commit", "-m", "first"], &[]));
    assert_ok(&run(
        source.path(),
        &["push", "--server", &url, "--branch", "main"],
        &[],
    ));

    let clone = tempfile::tempdir().expect("clone");
    assert_ok(&run(
        source.path(),
        &["clone", &url, clone.path().to_str().expect("path")],
        &[],
    ));
    assert_eq!(
        fs::read(clone.path().join("a.txt")).expect("read"),
        b"first\n"
    );

    fs::write(clone.path().join("b.txt"), b"second\n").expect("write");
    assert_ok(&run(clone.path(), &["commit", "-m", "second"], &[]));
    assert_ok(&run(clone.path(), &["push"], &[]));

    assert_ok(&run(source.path(), &["pull", "--server", &url], &[]));
    assert_eq!(
        fs::read(source.path().join("b.txt")).expect("read"),
        b"second\n"
    );
}

#[test]
fn a_token_is_required_over_tls_and_read_from_the_environment() {
    let data = tempfile::tempdir().expect("data");
    let repositories = Repositories::new(data.path());
    demo(&repositories);
    let tokens = StaticTokens::from_file_value(TokenFile {
        token: vec![token_entry(
            "agent",
            "secret",
            vec![RepositoryName::parse("demo").expect("name")],
            vec![Scope::Read, Scope::Append],
        )],
    })
    .expect("tokens");
    let generated =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("certificate");
    let cert = data.path().join("cert.pem");
    let key = data.path().join("key.pem");
    fs::write(&cert, generated.cert.pem()).expect("cert");
    fs::write(&key, generated.key_pair.serialize_pem()).expect("key");
    let server = Server::bind_authorized_tls(repositories, "127.0.0.1:0", tokens, &cert, &key)
        .expect("server");
    let url = format!("https://127.0.0.1:{}/v1/repos/demo", server.addr().port());
    let ca = cert.to_str().expect("cert path").to_string();

    let source = tempfile::tempdir().expect("source");
    assert_ok(&run(source.path(), &["init"], &[]));
    fs::write(source.path().join("a.txt"), b"secret\n").expect("write");
    assert_ok(&run(source.path(), &["commit", "-m", "first"], &[]));
    assert_ok(&run(
        source.path(),
        &[
            "push",
            "--server",
            &url,
            "--tls-ca",
            &ca,
            "--tls-server-name",
            "localhost",
        ],
        &[("ETYMON_TOKEN", "secret")],
    ));

    let clone = tempfile::tempdir().expect("clone");
    let denied = run(
        source.path(),
        &[
            "clone",
            &url,
            clone.path().to_str().expect("path"),
            "--tls-ca",
            &ca,
            "--tls-server-name",
            "localhost",
        ],
        &[],
    );
    assert!(!denied.status.success());
    assert_ok(&run(
        source.path(),
        &[
            "clone",
            &url,
            clone.path().to_str().expect("path"),
            "--tls-ca",
            &ca,
            "--tls-server-name",
            "localhost",
        ],
        &[("ETYMON_TOKEN", "secret")],
    ));
    assert_eq!(
        fs::read(clone.path().join("a.txt")).expect("read"),
        b"secret\n"
    );
}
