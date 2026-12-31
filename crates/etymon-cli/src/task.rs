//! `etymon task open|close`: a workspace, its claims and its context in one step.
//!
//! Opening a task is the four commands an agent runs before it edits — create a
//! workspace, claim the paths, read the context, materialise — collapsed into one
//! that also writes down what it did. Closing one gives the claims back. Neither
//! writes the log: committing or discarding the branch stays an explicit choice.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use etymon_core::id::Id128;
use etymon_core::object::Object;
use etymon_daemon::{Request, Response};
use etymon_refs::Head;
use etymon_repo::{Repo, materialize_fresh};
use etymon_workspace::{
    Workspace, agent_from_env, enforce_limit, list as list_workspaces, max_from_env,
    remove as remove_workspace, tokens_of, ttl_from_env,
};
use serde_json::{Value, json};

use crate::context::{self, Budget};
use crate::json;
use crate::{TaskAction, discover};

/// How many dirty paths a refusal names.
const NAMED: usize = 3;

/// Dispatches the task subcommands.
pub fn run(action: TaskAction, json_output: bool) -> Result<()> {
    match action {
        TaskAction::Open {
            symbol,
            agent,
            branch,
            ttl,
            strict,
            rev,
        } => open(
            &symbol,
            agent.as_deref(),
            branch.as_deref(),
            ttl,
            strict,
            &rev,
            json_output,
        ),
        TaskAction::Close { id, force } => close(&id, force, json_output),
    }
}

/// Opens a task around one symbol.
pub fn open(
    symbol: &str,
    agent: Option<&str>,
    branch: Option<&str>,
    ttl: u64,
    strict: bool,
    rev: &str,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
    let agent = agent.map_or_else(agent_from_env, str::to_string);
    enforce_limit(&repo, &agent, ttl_from_env(), max_from_env())
        .context("enforce workspace limit")?;

    // The slice resolves the symbol and pins the revision, so the context file
    // and the workspace base are the same commit by construction.
    let slice = context::assemble(&repo, symbol, rev, None, false, 0, Budget::default())?;
    let base = slice.commit();
    let branch = match branch {
        Some(branch) => branch.to_string(),
        None => default_branch(&repo)?,
    };

    let id = Id128::now();
    let root = tasks_dir(&repo).join(id.to_hex());
    fs::create_dir_all(&root).with_context(|| format!("create {}", root.display()))?;
    let Object::Commit(commit) = repo.read_object(base)? else {
        bail!("{base} is not a commit");
    };
    materialize_fresh(commit.tree, &root, repo.objects())
        .with_context(|| format!("materialize {}", root.display()))?;

    let mut workspace = Workspace::create_with_id(&repo, &root, base, &branch, id)
        .with_context(|| format!("create workspace in {}", root.display()))?;
    if workspace.agent() != agent {
        workspace.set_agent(&agent);
        workspace.save()?;
    }

    let (claims, conflicts, skipped) = claim(&repo, &workspace, &slice, &agent, ttl, strict)?;

    let directory = repo.workspaces_dir().join(id.to_hex());
    let context = directory.join("context.md");
    fs::write(&context, slice.text()).with_context(|| format!("write {}", context.display()))?;
    let environment = environment(id, &agent, base, &branch, symbol);
    drop(_gc);

    if json_output {
        json::emit(&json::value(
            "task",
            json!({
                "task": id.to_hex(),
                "root": root.to_string_lossy(),
                "branch": branch,
                "base": base.to_hex(),
                "symbol": {"name": slice.symbol().name, "path": slice.path()},
                "claims": claims,
                "conflicts": conflicts,
                "claims_skipped": skipped,
                "context": context.to_string_lossy(),
                "env": environment,
            }),
        ))?;
        return Ok(());
    }

    println!("task {} open", id);
    println!("workspace {}", root.display());
    println!("branch {branch}, base {}", &base.to_hex()[..12]);
    println!("symbol {} at {}", slice.symbol().name, slice.path());
    if let Some(reason) = &skipped {
        println!("claims skipped: {reason}");
    } else if claims.is_empty() {
        println!("claims none");
    } else {
        let prefixes = claims
            .iter()
            .filter_map(|claim| claim["prefix"].as_str())
            .collect::<Vec<_>>()
            .join(", ");
        println!("claims {}: {prefixes}", claims.len());
    }
    for conflict in &conflicts {
        println!(
            "conflict {} held by {}",
            conflict["prefix"].as_str().unwrap_or("?"),
            conflict["holder"].as_str().unwrap_or("?")
        );
    }
    println!("context {}", context.display());
    for (key, value) in &environment {
        if let Some(value) = value.as_str() {
            println!("export {key}={value}");
        }
    }
    Ok(())
}

/// Closes a task: gives its claims back and removes the workspace.
pub fn close(raw: &str, force: bool, json_output: bool) -> Result<()> {
    let id = Id128::from_hex(raw).with_context(|| format!("{raw} is not a task identifier"))?;
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
    let info = list_workspaces(&repo, ttl_from_env())?
        .into_iter()
        .find(|info| info.id == id)
        .ok_or_else(|| anyhow!("unknown task {raw}"))?;

    if !force
        && let Some(root) = &info.root
        && let Some(workspace) = Workspace::find(root)?
    {
        let status = workspace.status()?;
        if !status.is_empty() {
            bail!(
                "task {raw} has uncommitted changes: {}; commit them or pass --force",
                dirty(&status)
            );
        }
    }

    let tokens = tokens_of(&repo, id)?;
    let released = release(&tokens);
    let info = remove_workspace(&repo, id, true, ttl_from_env())?;
    // The task directory belongs to the task; `workspace remove` only deletes the
    // marker and the state, because a checkout's directory is the user's.
    if let Some(root) = &info.root
        && root.starts_with(tasks_dir(&repo))
    {
        let _ = fs::remove_dir_all(root);
    }
    drop(_gc);

    if json_output {
        json::emit(&json::value(
            "task",
            json!({
                "task": id.to_hex(),
                "closed": true,
                "released": released,
                "root": info.root.map(|root| root.to_string_lossy().into_owned()),
            }),
        ))?;
        return Ok(());
    }
    println!("task {id} closed, released {released} lease/claim token(s)");
    Ok(())
}

/// Claims the declaring path, its callers and its tests.
fn claim(
    repo: &Repo,
    workspace: &Workspace,
    slice: &context::Slice,
    agent: &str,
    ttl: u64,
    strict: bool,
) -> Result<(Vec<Value>, Vec<Value>, Option<String>)> {
    let Some(socket) = crate::remote::ensure() else {
        return Ok((Vec::new(), Vec::new(), Some("no daemon".to_string())));
    };
    let mut claims = Vec::new();
    let mut conflicts = Vec::new();
    for prefix in slice.paths() {
        let request = Request::Claim {
            prefix: prefix.clone(),
            holder: agent.to_string(),
            ttl,
        };
        match etymon_daemon::call(&socket, &request)? {
            Response::Claimed { token, .. } => {
                workspace.record_token("claim", &token)?;
                claims.push(json!({"prefix": prefix, "token": token}));
            }
            Response::Error(message) => {
                let holder = overlapping_holder(&socket, prefix);
                conflicts.push(json!({
                    "prefix": prefix,
                    "holder": holder,
                    "reason": message,
                }));
            }
            other => bail!("unexpected response from the daemon: {other:?}"),
        }
    }
    if strict && !conflicts.is_empty() {
        let tokens = tokens_of(repo, workspace.id())?;
        let _ = release(&tokens);
        let list = conflicts
            .iter()
            .map(|conflict| {
                format!(
                    "{} held by {}",
                    conflict["prefix"].as_str().unwrap_or("?"),
                    conflict["holder"].as_str().unwrap_or("?")
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        bail!("claims overlap: {list}");
    }
    Ok((claims, conflicts, None))
}

/// Returns the holder of a claim that overlaps `prefix`, if the daemon knows one.
fn overlapping_holder(socket: &Path, prefix: &str) -> Option<String> {
    let Ok(Response::Claims(claims)) = etymon_daemon::call(socket, &Request::Claims) else {
        return None;
    };
    claims
        .into_iter()
        .find(|claim| overlaps(&claim.prefix, prefix))
        .map(|claim| claim.holder)
}

/// Two prefixes overlap only at a path component boundary.
fn overlaps(left: &str, right: &str) -> bool {
    let inside = |prefix: &str, path: &str| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
    };
    left == right || inside(left, right) || inside(right, left)
}

/// Releases the recorded tokens through the daemon and counts the answers.
fn release(tokens: &[(String, String)]) -> usize {
    let Some(socket) = crate::remote::socket() else {
        return 0;
    };
    let mut released = 0;
    for (kind, token) in tokens {
        let request = if kind == "lease" {
            Request::Release {
                token: token.clone(),
            }
        } else {
            Request::ReleaseClaim {
                token: token.clone(),
            }
        };
        if let Ok(Response::Released | Response::ClaimReleased) =
            etymon_daemon::call(&socket, &request)
        {
            released += 1;
        }
    }
    released
}

/// The directory that holds task working trees, as an absolute path.
fn tasks_dir(repo: &Repo) -> PathBuf {
    let root = repo
        .root()
        .canonicalize()
        .unwrap_or_else(|_| repo.root().to_path_buf());
    Repo::metadata_dir(&root).join("tasks")
}

/// Names the branch a task starts on: the one HEAD follows, or a task branch.
fn default_branch(repo: &Repo) -> Result<String> {
    let head = Head::read_or_default(&repo.head_path())?;
    Ok(head
        .ref_name()
        .and_then(|name| name.strip_prefix("refs/heads/"))
        .map_or_else(|| format!("task/{}", Id128::now()), str::to_string))
}

fn environment(
    id: Id128,
    agent: &str,
    base: etymon_core::oid::Oid,
    branch: &str,
    symbol: &str,
) -> serde_json::Map<String, Value> {
    let mut environment = serde_json::Map::new();
    environment.insert("ETYMON_WORKSPACE".to_string(), json!(id.to_hex()));
    environment.insert("ETYMON_AGENT".to_string(), json!(agent));
    environment.insert("ETYMON_BASE".to_string(), json!(base.to_hex()));
    environment.insert("ETYMON_BRANCH".to_string(), json!(branch));
    environment.insert("ETYMON_TASK_SYMBOL".to_string(), json!(symbol));
    environment
}

/// Joins the first few dirty paths into one line.
fn dirty(status: &etymon_workspace::Status) -> String {
    let mut paths: Vec<String> = status
        .added
        .iter()
        .chain(&status.modified)
        .chain(&status.deleted)
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect();
    let total = paths.len();
    paths.truncate(NAMED);
    let mut text = paths.join(", ");
    if total > NAMED {
        text.push_str(&format!(" and {} more", total - NAMED));
    }
    text
}
