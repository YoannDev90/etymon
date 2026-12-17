//! A linear bisect over the first-parent chain.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_log::Log;
use etymon_refs::Head;
use serde_json::{Value, json};

use crate::semantic::resolve;
use crate::{BisectAction, discover};

#[derive(Clone, Debug, Default)]
struct State {
    original: Option<String>,
    good: Vec<Oid>,
    bad: Vec<Oid>,
}

fn state_path(repo: &etymon_repo::Repo) -> PathBuf {
    etymon_repo::Repo::metadata_dir(repo.root()).join("bisect")
}

impl State {
    fn read(repo: &etymon_repo::Repo) -> Result<Self> {
        let path = state_path(repo);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                bail!("no bisect in progress");
            }
            Err(error) => return Err(error.into()),
        };
        let value: Value =
            serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))?;
        let oids = |key: &str| -> Result<Vec<Oid>> {
            value[key]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|entry| {
                    let hex = entry.as_str().context("bisect oid")?;
                    Oid::from_hex(hex).map_err(|error| anyhow::anyhow!("{error}"))
                })
                .collect()
        };
        Ok(Self {
            original: value["original"].as_str().map(str::to_string),
            good: oids("good")?,
            bad: oids("bad")?,
        })
    }

    fn write(&self, repo: &etymon_repo::Repo) -> Result<()> {
        let bytes = serde_json::to_vec(&json!({
            "version": 1,
            "original": self.original,
            "good": self.good.iter().map(|oid| oid.to_hex()).collect::<Vec<_>>(),
            "bad": self.bad.iter().map(|oid| oid.to_hex()).collect::<Vec<_>>(),
        }))?;
        etymon_storage::atomic_write(&state_path(repo), &bytes)?;
        Ok(())
    }
}

fn head_oid(repo: &etymon_repo::Repo) -> Result<Oid> {
    let log = Log::open(repo.log_dir())?;
    Head::read_or_default(&repo.head_path())?
        .resolve(&log)
        .ok_or_else(|| anyhow::anyhow!("HEAD does not point at a commit"))
}

fn midpoint(repo: &etymon_repo::Repo, good: Oid, bad: Oid) -> Result<Option<Oid>> {
    let mut chain = Vec::new();
    let mut cursor = bad;
    while cursor != good {
        chain.push(cursor);
        let Object::Commit(commit) = repo.read_object(cursor)? else {
            bail!("{cursor} is not a commit");
        };
        cursor = commit
            .parents
            .first()
            .copied()
            .ok_or_else(|| anyhow::anyhow!("{good} is not a first-parent ancestor of {bad}"))?;
    }
    chain.reverse();
    // The known bad commit is the last one; the candidates are what lies
    // strictly between the good and the bad.
    chain.pop();
    if chain.is_empty() {
        return Ok(None);
    }
    Ok(Some(chain[chain.len() / 2]))
}

fn step(repo: &etymon_repo::Repo, good: Oid, bad: Oid) -> Result<bool> {
    match midpoint(repo, good, bad)? {
        Some(mid) => {
            crate::switch::detach(mid)?;
            println!("Bisecting: test {mid}");
            Ok(true)
        }
        None => {
            println!("first bad commit: {bad}");
            Ok(false)
        }
    }
}

fn start(bad: Option<&str>, good: Option<&str>) -> Result<()> {
    let repo = discover()?;
    let current = head_oid(&repo)?;
    let head = Head::read_or_default(&repo.head_path())?;
    let original = String::from_utf8_lossy(&head.encode()).into_owned();
    let bad = match bad {
        Some(bad) => resolve(&repo, bad)?,
        None => current,
    };
    let good = match good {
        Some(good) => Some(resolve(&repo, good)?),
        None => None,
    };
    let state = State {
        original: Some(original),
        good: good.into_iter().collect(),
        bad: vec![bad],
    };
    state.write(&repo)?;
    match good {
        Some(good) => {
            step(&repo, good, bad)?;
        }
        None => println!("mark a good commit with `etymon bisect good <rev>`"),
    }
    Ok(())
}

fn mark(good_mark: bool, rev: Option<&str>) -> Result<()> {
    let repo = discover()?;
    let mut state = State::read(&repo)?;
    let oid = match rev {
        Some(rev) => resolve(&repo, rev)?,
        None => head_oid(&repo)?,
    };
    if good_mark {
        state.good.push(oid);
    } else {
        state.bad.push(oid);
    }
    state.write(&repo)?;
    if let (Some(good), Some(bad)) = (state.good.last().copied(), state.bad.last().copied()) {
        step(&repo, good, bad)?;
    }
    Ok(())
}

fn reset() -> Result<()> {
    let repo = discover()?;
    let state = State::read(&repo)?;
    let _ = fs::remove_file(state_path(&repo));
    let Some(original) = state.original else {
        bail!("the bisect state has no original HEAD");
    };
    match Head::decode(original.as_bytes())? {
        Head::Symbolic(name) => {
            let branch = name
                .strip_prefix("refs/heads/")
                .unwrap_or(&name)
                .to_string();
            crate::switch::switch(Some(&branch), None, None)
        }
        Head::Detached(oid) => crate::switch::detach(oid),
    }
}

fn run(command: &str, args: &[String]) -> Result<()> {
    let repo = discover()?;
    loop {
        let status = Command::new(command)
            .args(args)
            .current_dir(repo.root())
            .status()
            .with_context(|| format!("run {command}"))?;
        if status.code() == Some(125) {
            bail!("a skipped commit is not supported; use good or bad");
        }
        let mut state = State::read(&repo)?;
        let oid = head_oid(&repo)?;
        if status.success() {
            state.good.push(oid);
        } else {
            state.bad.push(oid);
        }
        state.write(&repo)?;
        let (Some(good), Some(bad)) = (state.good.last().copied(), state.bad.last().copied())
        else {
            bail!("bisect needs a good and a bad commit");
        };
        if !step(&repo, good, bad)? {
            return Ok(());
        }
    }
}

/// Runs `etymon bisect`.
pub fn run_action(action: BisectAction) -> Result<()> {
    match action {
        BisectAction::Start { bad, good } => start(bad.as_deref(), good.as_deref()),
        BisectAction::Good { rev } => mark(true, rev.as_deref()),
        BisectAction::Bad { rev } => mark(false, rev.as_deref()),
        BisectAction::Reset => reset(),
        BisectAction::Run { command, args } => run(&command, &args),
    }
}
