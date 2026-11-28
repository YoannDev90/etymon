//! The `etyemond` command line.

use std::process::Command;

fn etyemond() -> Command {
    Command::new(env!("CARGO_BIN_EXE_etyemond"))
}

#[test]
fn version_and_help_do_not_need_a_repository() {
    let version = etyemond().arg("--version").output().expect("version");
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout),
        format!("etyemond {}\n", env!("CARGO_PKG_VERSION"))
    );

    for flag in ["--help", "-h"] {
        let help = etyemond().arg(flag).output().expect("help");
        assert!(help.status.success());
        let text = String::from_utf8_lossy(&help.stdout);
        assert!(text.contains("Usage: etyemond [REPOSITORY]"));
        assert!(text.contains("--version"));
    }
}

#[test]
fn a_missing_repository_is_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = etyemond()
        .arg(dir.path())
        .output()
        .expect("missing repository");
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("not a repository"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn extra_arguments_are_rejected() {
    let output = etyemond()
        .args(["--version", "extra"])
        .output()
        .expect("extra argument");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unexpected argument"));
}
