//! Hook discovery and execution.

use std::fs;
use std::path::Path;

use etymon_hooks::{HOOKS, Kind, Runner, find, parse_disabled};

fn install(root: &Path, name: &str, body: &str) {
    let dir = root.join(".etymon/hooks");
    fs::create_dir_all(&dir).expect("hooks dir");
    let path = dir.join(name);
    fs::write(&path, body).expect("write hook");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
}

#[test]
fn a_hook_runs_in_the_tree_with_its_environment() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("repo");
    fs::create_dir_all(root.join("work")).expect("work");
    install(
        &root,
        "pre-commit",
        "#!/bin/sh\npwd > out.txt\necho \"$ETYMON_HOOK $ETYMON_ROOT $EXTRA\" >> out.txt\n",
    );

    let runner = Runner::discover(&root);
    let hook = find("pre-commit").expect("known hook");
    let outcome = runner
        .run(
            hook,
            &root.join("work"),
            &[],
            &[("EXTRA", "value".to_string())],
        )
        .expect("run")
        .expect("installed");
    assert!(outcome.success(), "{}", outcome.stderr);

    let written = fs::read_to_string(root.join("work/out.txt")).expect("output");
    let lines: Vec<&str> = written.lines().collect();
    assert_eq!(lines[0], root.join("work").to_str().expect("path"));
    assert_eq!(
        lines[1],
        format!("pre-commit {} value", root.to_str().expect("root path"))
    );
}

#[test]
fn a_hook_that_fails_reports_its_status_and_stderr() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    install(root, "pre-commit", "#!/bin/sh\necho nope >&2\nexit 7\n");

    let outcome = Runner::discover(root)
        .run(find("pre-commit").expect("hook"), root, &[], &[])
        .expect("run")
        .expect("installed");
    assert!(!outcome.success());
    assert_eq!(outcome.code(), Some(7));
    assert_eq!(outcome.stderr.trim(), "nope");
}

#[test]
fn a_missing_or_plain_file_hook_does_not_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let runner = Runner::discover(root);
    assert!(!runner.installed("pre-commit"));
    assert!(
        runner
            .run(find("pre-commit").expect("hook"), root, &[], &[])
            .expect("run")
            .is_none()
    );

    install(root, "pre-commit", "#!/bin/sh\nexit 1\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = root.join(".etymon/hooks/pre-commit");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
        assert!(
            !runner.installed("pre-commit"),
            "a plain file is not a hook"
        );
    }
}

#[test]
fn the_hook_table_names_every_known_hook() {
    let names: Vec<&str> = HOOKS.iter().map(|hook| hook.name).collect();
    assert_eq!(
        names,
        [
            "pre-commit",
            "commit-msg",
            "post-commit",
            "pre-push",
            "post-merge"
        ]
    );
    assert_eq!(find("pre-push").map(|hook| hook.kind), Some(Kind::Aborting));
    assert_eq!(
        find("post-merge").map(|hook| hook.kind),
        Some(Kind::Advisory)
    );
    assert!(find("pre-rebase").is_none());
}

#[test]
fn no_hooks_reads_its_value_plainly() {
    for value in ["", "0", "false", "no", " NO "] {
        assert!(!parse_disabled(value), "{value:?} disables hooks");
    }
    for value in ["1", "true", "yes", "on"] {
        assert!(parse_disabled(value), "{value:?} leaves hooks on");
    }
}
