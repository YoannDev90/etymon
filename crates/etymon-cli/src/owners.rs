//! `OWNERS.toml`: who may change what, decided over symbols.
//!
//! `docs/OWNERS.md` is normative. A rule matches a changed symbol through three
//! optional globs — the path it lives in, its qualified name and its normalized
//! signature — combined with AND, and the first matching rule wins. The subject
//! is the actor the log records, so a human and an agent are matched by the same
//! string.

use anyhow::{Result, bail};
use etymon_core::oid::Oid;
use etymon_repo::Repo;
use etymon_semantic::Symbol;
use serde_json::{Value, json};

pub use etymon_owners::{
    Action, FILE, Rule, Rules, Subjects, Violation, approvers, authors, commits_between, describe,
    evaluate_approved, evaluate_trees, first_match, load_tree, load_worktree, refuse_all,
    refuse_forbidden,
};

use crate::json;
use crate::semantic;

/// The actor this process appends as.
pub fn actor() -> String {
    crate::actor()
}

/// `etymon owners check`: the violations a revision carries.
pub fn check(
    rev: &str,
    base: Option<&str>,
    worktree: bool,
    limit: usize,
    json_output: bool,
) -> Result<()> {
    let repo = crate::discover()?;
    let cache = semantic::cache_for(&repo)?;
    let actor = actor();

    // The authors are what a `review` rule compares an approver against. In the
    // working tree the caller is the author, because nobody else has written it.
    let (rules, old_tree, new_tree, authors) = if worktree {
        let rules = load_worktree(repo.root())?;
        let (_, base_tree, tree) = semantic::worktree_trees(&repo, base)?;
        (rules, Some(base_tree), tree, vec![actor.clone()])
    } else {
        let new_commit = semantic::resolve(&repo, rev)?;
        let new_tree = semantic::tree_of(&repo, new_commit)?;
        let rules = load_tree(&repo, new_tree)?;
        let (old_tree, base_commit) = match base {
            Some(base) => {
                let base_commit = semantic::resolve(&repo, base)?;
                (
                    Some(semantic::tree_of(&repo, base_commit)?),
                    Some(base_commit),
                )
            }
            None => (
                parent_tree(&repo, new_commit)?,
                parent_of(&repo, new_commit)?,
            ),
        };
        let authors = match base_commit {
            Some(base_commit) => crate::history::authors_of(&repo, base_commit, new_commit)?,
            None => Vec::new(),
        };
        (rules, old_tree, new_tree, authors)
    };

    let Some(rules) = rules else {
        if json_output {
            return json::emit(&json::value(
                "owners check",
                json!({"violations": [], "rules": 0, "policy": FILE}),
            ));
        }
        println!("no {FILE} in this revision");
        return Ok(());
    };

    let changes = semantic::changes_between(&repo, &cache, old_tree, new_tree)?;
    let paths = semantic::changed_path_names(&repo, old_tree, new_tree)?;
    let approvers = [actor.clone()];
    let found = evaluate_approved(
        &rules,
        &changes,
        &paths,
        &Subjects {
            actor: &actor,
            approvers: &approvers,
            authors: &authors,
        },
    );
    let blocked = found.iter().any(|one| one.action == Action::Forbidden);
    let shown: Vec<&Violation> = found
        .iter()
        .take(if limit == 0 { found.len() } else { limit })
        .collect();
    let truncated = shown.len() < found.len();

    if json_output {
        let violations: Vec<Value> = shown
            .iter()
            .map(|one| {
                json!({
                    "rule": one.rule,
                    "action": one.action.as_str(),
                    "path": one.path,
                    "symbol": one.symbol,
                    "kind": one.kind,
                    "actor": one.actor,
                    "reason": one.reason,
                })
            })
            .collect();
        let value = json::envelope(
            "owners check",
            !blocked,
            json!({
                "violations": violations,
                "blocked": blocked,
                "truncated": truncated,
                "rules": rules.rules.len(),
            }),
        );
        json::emit(&value)?;
        if blocked {
            return Err(json::reported());
        }
        return Ok(());
    }

    for one in &shown {
        println!("{}", describe(one));
    }
    if found.is_empty() {
        println!("no ownership violations");
    }
    if blocked {
        bail!("{} change(s) are forbidden by {FILE}", found.len());
    }
    Ok(())
}

/// `etymon owners who`: the rules that apply to a path and an optional symbol.
pub fn who(path: &str, symbol: Option<&str>, rev: &str, json_output: bool) -> Result<()> {
    let repo = crate::discover()?;
    let cache = semantic::cache_for(&repo)?;
    let commit = semantic::resolve(&repo, rev)?;
    let tree = semantic::tree_of(&repo, commit)?;
    let Some(rules) = load_tree(&repo, tree)? else {
        if json_output {
            return json::emit(&json::value(
                "owners who",
                json!({"path": path, "symbol": symbol, "rules": [], "default": "auto"}),
            ));
        }
        println!("no {FILE} in {rev}");
        return Ok(());
    };

    let mut symbols: Vec<Symbol> = Vec::new();
    let mut paths = std::collections::BTreeSet::new();
    paths.insert(path.trim_start_matches("./").as_bytes().to_vec());
    if let Ok(found) = semantic::extract_paths(&repo, &cache, tree, &paths) {
        for (_, list) in found {
            symbols.extend(list);
        }
    }
    if let Some(wanted) = symbol {
        symbols.retain(|one| one.name == wanted || one.name.ends_with(&format!("::{wanted}")));
        if symbols.is_empty() {
            bail!("`{wanted}` is not a symbol of {path} at {rev}");
        }
    }
    if symbols.is_empty() {
        // No symbol named: answer for the path alone, which is what a `path`
        // rule selects and all the answer can honestly say.
        let matched: Vec<&Rule> = rules
            .rules
            .iter()
            .filter(|rule| rule.matches_path(path))
            .collect();
        return report_who(path, None, &matched, &rules, json_output);
    }

    let mut matched: Vec<&Rule> = Vec::new();
    for one in &symbols {
        if let Some(rule) = first_match(&rules, path, one)
            && !matched.iter().any(|seen| seen.name == rule.name)
        {
            matched.push(rule);
        }
    }
    report_who(path, Some(&symbols[0].name), &matched, &rules, json_output)
}

fn report_who(
    path: &str,
    symbol: Option<&str>,
    matched: &[&Rule],
    rules: &Rules,
    json_output: bool,
) -> Result<()> {
    if json_output {
        let entries: Vec<Value> = matched
            .iter()
            .map(|rule| {
                json!({
                    "rule": rule.name,
                    "action": rule.action.as_str(),
                    "owners": rule.owners,
                    "reason": rule.reason,
                })
            })
            .collect();
        return json::emit(&json::value(
            "owners who",
            json!({
                "path": path,
                "symbol": symbol,
                "rules": entries,
                "default": rules.default.as_str(),
            }),
        ));
    }
    let target = match symbol {
        Some(symbol) => format!("{path} {symbol}"),
        None => path.to_string(),
    };
    if matched.is_empty() {
        println!(
            "{target}: no rule matches; the default is {}",
            rules.default.as_str()
        );
        return Ok(());
    }
    for rule in matched {
        let owners = if rule.owners.is_empty() {
            String::new()
        } else {
            format!(" — owners: {}", rule.owners.join(", "))
        };
        println!("{target}: {} ({}){owners}", rule.name, rule.action.as_str());
    }
    Ok(())
}

/// `etymon owners list`: every rule, in the order the evaluator reads them.
pub fn list(rev: &str, json_output: bool) -> Result<()> {
    let repo = crate::discover()?;
    let commit = semantic::resolve(&repo, rev)?;
    let tree = semantic::tree_of(&repo, commit)?;
    let Some(rules) = load_tree(&repo, tree)? else {
        if json_output {
            return json::emit(&json::value(
                "owners list",
                json!({"rules": [], "policy": FILE}),
            ));
        }
        println!("no {FILE} in {rev}");
        return Ok(());
    };
    if json_output {
        let entries: Vec<Value> = rules
            .rules
            .iter()
            .map(|rule| {
                json!({
                    "name": rule.name,
                    "action": rule.action.as_str(),
                    "owners": rule.owners,
                    "reason": rule.reason,
                    "path": rule.path.as_ref().map(|_| "set"),
                    "symbol": rule.symbol,
                    "signature": rule.signature,
                })
            })
            .collect();
        return json::emit(&json::value(
            "owners list",
            json!({"rules": entries, "default": rules.default.as_str()}),
        ));
    }
    for rule in &rules.rules {
        println!(
            "{:<20} {:<10} {}{}",
            rule.name,
            rule.action.as_str(),
            rule.owners.join(", "),
            rule.reason
                .as_ref()
                .map(|reason| format!(" — {reason}"))
                .unwrap_or_default()
        );
    }
    println!("default: {}", rules.default.as_str());
    Ok(())
}

/// The tree of a commit's first parent, when it has one.
/// The first parent of a commit, which is what `check` compares against.
fn parent_of(repo: &Repo, commit: Oid) -> Result<Option<Oid>> {
    match repo.read_object(commit)? {
        etymon_core::object::Object::Commit(commit) => Ok(commit.parents.first().copied()),
        _ => bail!("{commit} is not a commit"),
    }
}

fn parent_tree(repo: &Repo, commit: Oid) -> Result<Option<Oid>> {
    match repo.read_object(commit)? {
        etymon_core::object::Object::Commit(commit) => match commit.parents.first() {
            Some(parent) => Ok(Some(semantic::tree_of(repo, *parent)?)),
            None => Ok(None),
        },
        _ => bail!("{commit} is not a commit"),
    }
}
