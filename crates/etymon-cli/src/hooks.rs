//! Running repository hooks from the commands that have them.
//!
//! An aborting hook stops the operation and its exit status becomes the command's
//! failure; an advisory hook is reported and the operation stands. `--no-verify`
//! and `ETYMON_NO_HOOKS` skip every hook.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use etymon_hooks::{Hook, Outcome, Runner};
use etymon_repo::Repo;
use serde_json::json;

use crate::{HookAction, discover, json};

fn hook(name: &str) -> &'static Hook {
    etymon_hooks::find(name).expect("hook is in the table")
}

/// Builds the runner for a repository.
pub fn runner(repo: &Repo) -> Runner {
    Runner::discover(repo.root())
}

/// Runs an aborting hook; a non-zero exit becomes an error naming the hook.
pub fn aborting(
    runner: &Runner,
    name: &str,
    cwd: &Path,
    args: &[String],
    env: &[(&str, String)],
    verify: bool,
) -> Result<()> {
    if !verify {
        return Ok(());
    }
    let Some(outcome) = runner
        .run(hook(name), cwd, args, env)
        .with_context(|| format!("run {name} hook"))?
    else {
        return Ok(());
    };
    relay(&outcome);
    if !outcome.success() {
        bail!("{name} hook failed ({})", status_text(&outcome));
    }
    Ok(())
}

/// Runs an advisory hook; a non-zero exit is reported and the operation stands.
pub fn advisory(runner: &Runner, name: &str, cwd: &Path, args: &[String], env: &[(&str, String)]) {
    let outcome = runner.run(hook(name), cwd, args, env);
    match outcome {
        Ok(Some(outcome)) => {
            relay(&outcome);
            if !outcome.success() {
                eprintln!("warning: {name} hook failed ({})", status_text(&outcome));
            }
        }
        Ok(None) => {}
        Err(error) => eprintln!("warning: {error}"),
    }
}

/// Writes the message where the `commit-msg` hook can read and rewrite it, runs the
/// hook, and returns the message it left behind.
pub fn commit_msg(
    runner: &Runner,
    cwd: &Path,
    message: &str,
    path: &Path,
    env: &[(&str, String)],
    verify: bool,
) -> Result<String> {
    if !verify || !runner.installed("commit-msg") {
        return Ok(message.to_string());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, message)?;
    let args = vec![path.to_string_lossy().into_owned()];
    aborting(runner, "commit-msg", cwd, &args, env, verify)?;
    std::fs::read_to_string(path).context("read the message the hook left")
}

fn relay(outcome: &Outcome) {
    for line in outcome.stdout.lines() {
        println!("{line}");
    }
    for line in outcome.stderr.lines() {
        eprintln!("{line}");
    }
}

fn status_text(outcome: &Outcome) -> String {
    match outcome.code() {
        Some(code) => format!("exit {code}"),
        None => "killed by a signal".to_string(),
    }
}

/// `etymon hook`: lists the hooks and runs one by hand.
pub fn run(action: Option<HookAction>, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let runner = runner(&repo);
    let Some(HookAction::Run { name, args }) = action else {
        let hooks: Vec<_> = etymon_hooks::HOOKS
            .iter()
            .map(|hook| {
                json!({
                    "name": hook.name,
                    "kind": match hook.kind {
                        etymon_hooks::Kind::Aborting => "aborting",
                        etymon_hooks::Kind::Advisory => "advisory",
                    },
                    "summary": hook.summary,
                    "installed": runner.installed(hook.name),
                    "path": runner.path(hook.name).to_string_lossy(),
                })
            })
            .collect();
        if json_output {
            json::emit(&json::value(
                "hook",
                json!({"hooks": hooks, "disabled": runner.disabled(), "dir": runner.dir().to_string_lossy()}),
            ))?;
        } else {
            for hook in etymon_hooks::HOOKS {
                let mark = if runner.installed(hook.name) {
                    "installed"
                } else {
                    "-"
                };
                let kind = match hook.kind {
                    etymon_hooks::Kind::Aborting => "aborting",
                    etymon_hooks::Kind::Advisory => "advisory",
                };
                println!("{:<12} {:<9} {:<9} {}", hook.name, kind, mark, hook.summary);
            }
            if runner.disabled() {
                println!("hooks are off: ETYMON_NO_HOOKS is set");
            }
            println!("directory: {}", runner.dir().display());
        }
        return Ok(());
    };

    let Some(hook) = etymon_hooks::find(&name) else {
        let known: Vec<&str> = etymon_hooks::HOOKS.iter().map(|hook| hook.name).collect();
        bail!("unknown hook {name:?}; known hooks: {}", known.join(", "));
    };
    if !runner.installed(hook.name) {
        bail!(
            "{} is not installed at {}",
            hook.name,
            runner.path(hook.name).display()
        );
    }
    if runner.disabled() {
        bail!("hooks are off: ETYMON_NO_HOOKS is set");
    }
    let outcome = runner
        .run(hook, repo.root(), &args, &[])
        .with_context(|| format!("run {} hook", hook.name))?
        .expect("installed and enabled");
    relay(&outcome);
    if !outcome.success() {
        bail!("{} hook failed ({})", hook.name, status_text(&outcome));
    }
    Ok(())
}

/// The message file a `commit-msg` hook edits.
#[must_use]
pub fn message_path(repo: &Repo) -> PathBuf {
    Repo::metadata_dir(repo.root()).join("COMMIT_EDITMSG")
}
