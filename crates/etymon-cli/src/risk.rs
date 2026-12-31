//! A deterministic risk score for a symbol or a file.
//!
//! Every point comes from a named factor with a documented weight, so the number
//! can be argued with instead of trusted: how many callers a symbol has, how far
//! a change reaches, whether it is exported, whether a test reaches it, how often
//! the file changes and whether it is brand new. The weights live in this file and
//! in `docs/RISK.md`; changing one is a documented change with a test.

use std::collections::{BTreeSet, HashMap};

use anyhow::{Result, anyhow};
use etymon_codegraph::EdgeKind;
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_repo::Repo;
use serde_json::{Value, json};

use crate::json;
use crate::semantic::{
    Edge, cache_for, changed_paths_between, collect, collect_tests, extract_paths, graph, is_named,
    resolve, tree_cache_for, tree_of,
};

/// How many callers the fan-in factor counts.
const FAN_IN_CAP: usize = 50;
/// What one caller is worth.
const FAN_IN_POINTS: i64 = 3;
/// How many symbols the reach factor counts.
const REACH_CAP: usize = 200;
/// How many symbols one reach point buys.
const REACH_STEP: usize = 10;
/// How far the reach factor walks.
const REACH_HOPS: usize = 2;
/// What an exported declaration is worth.
const EXPORTED: i64 = 20;
/// What a symbol no test reaches is worth.
const UNTESTED: i64 = 25;
/// How far the untested factor walks before it gives up.
const TEST_HOPS: usize = 3;
/// What one commit touching the path is worth.
const CHURN_POINTS: i64 = 2;
/// The most the churn factor can add.
const CHURN_CAP: i64 = 20;
/// What a symbol declared in the newest commit only is worth.
const YOUNG: i64 = 10;

/// One named contribution to the score.
struct Factor {
    name: &'static str,
    value: i64,
    points: i64,
    cap: Option<i64>,
}

impl Factor {
    fn to_json(&self) -> Value {
        let mut factor = json!({
            "name": self.name,
            "value": self.value,
            "points": self.points,
        });
        if let Some(cap) = self.cap {
            factor["cap"] = json!(cap);
        }
        factor
    }
}

/// Scores a symbol, or a file when `target` names one, at a revision.
pub fn run(target: &str, rev: &str, churn: usize, json_output: bool) -> Result<()> {
    let repo = crate::discover()?;
    let cache = cache_for(&repo)?;
    let commit = resolve(&repo, rev)?;
    let files = collect(&repo, &cache, commit)?;
    let tests = collect_tests(&repo, &cache, commit)?;
    let edges = graph(&files, &tests);

    let symbols = files
        .iter()
        .flat_map(|(path, _, extract)| {
            extract
                .symbols
                .iter()
                .map(move |symbol| (path.clone(), symbol.clone()))
        })
        .collect::<Vec<_>>();

    // A path wins over a symbol: `risk src/lib.rs` is a question about the file,
    // and a symbol is only looked for when no file carries the name.
    let (mode, factors) = if files.iter().any(|(path, _, _)| path == target) {
        let factors = file_factors(&repo, &edges, &cache, commit, &files, target, churn)?;
        ("file", factors)
    } else if let Some((path, symbol)) = symbols
        .iter()
        .filter(|(_, symbol)| is_named(&symbol.name, target))
        .min_by(|left, right| {
            (left.0.as_str(), left.1.start_line).cmp(&(right.0.as_str(), right.1.start_line))
        })
    {
        let factors = symbol_factors(&repo, &edges, &cache, commit, path, symbol, churn)?;
        ("symbol", factors)
    } else {
        return Err(anyhow!("no symbol or file named {target} at {rev}"));
    };

    let score = factors.iter().map(|factor| factor.points).sum::<i64>();
    if json_output {
        json::emit(&json::value(
            "risk",
            json!({
                "target": target,
                "mode": mode,
                "revision": commit.to_hex(),
                "score": score,
                "factors": factors.iter().map(Factor::to_json).collect::<Vec<_>>(),
            }),
        ))?;
        return Ok(());
    }

    println!(
        "risk {target} ({mode}) at {}: {score}",
        &commit.to_hex()[..12]
    );
    for factor in &factors {
        let cap = factor
            .cap
            .map_or_else(String::new, |cap| format!(", cap {cap}"));
        println!(
            "  {:<9} {:>5}{cap}  +{}",
            factor.name,
            shown(factor),
            factor.points
        );
    }
    Ok(())
}

/// Renders a factor's value: a flag reads `yes`/`no`, a count reads as itself.
fn shown(factor: &Factor) -> String {
    match factor.name {
        "exported" | "untested" | "young" => {
            if factor.value == 1 {
                "yes".to_string()
            } else {
                "no".to_string()
            }
        }
        _ => factor.value.to_string(),
    }
}

fn symbol_factors(
    repo: &Repo,
    edges: &[Edge],
    cache: &etymon_semantic::Cache,
    commit: Oid,
    path: &str,
    symbol: &etymon_semantic::Symbol,
    churn: usize,
) -> Result<Vec<Factor>> {
    let start = (symbol.name.as_str(), path);
    let callers = callers_of(edges, start);
    let fan_in = callers.len().min(FAN_IN_CAP) as i64;
    let reach = reverse_hops(edges, start, REACH_HOPS).len().min(REACH_CAP) as i64;
    let commits = churn_of(repo, commit, path, churn)?;
    let exported = symbol.signature.trim_start().starts_with("pub");
    let tested = tested(edges, start);
    let young = young(repo, cache, commit, path, &symbol.name)?;
    Ok(vec![
        Factor {
            name: "fan-in",
            value: fan_in,
            points: fan_in * FAN_IN_POINTS,
            cap: Some(FAN_IN_CAP as i64),
        },
        Factor {
            name: "reach",
            value: reach,
            points: reach / REACH_STEP as i64,
            cap: Some(REACH_CAP as i64),
        },
        Factor {
            name: "exported",
            value: i64::from(exported),
            points: if exported { EXPORTED } else { 0 },
            cap: None,
        },
        Factor {
            name: "untested",
            value: i64::from(!tested),
            points: if tested { 0 } else { UNTESTED },
            cap: None,
        },
        Factor {
            name: "churn",
            value: commits as i64,
            points: (commits as i64 * CHURN_POINTS).min(CHURN_CAP),
            cap: Some(CHURN_CAP / CHURN_POINTS),
        },
        Factor {
            name: "young",
            value: i64::from(young),
            points: if young { YOUNG } else { 0 },
            cap: None,
        },
    ])
}

fn file_factors(
    repo: &Repo,
    edges: &[Edge],
    _cache: &etymon_semantic::Cache,
    commit: Oid,
    files: &[(String, String, etymon_semantic::Extract)],
    path: &str,
    churn: usize,
) -> Result<Vec<Factor>> {
    let declared = files
        .iter()
        .find(|(file, _, _)| file == path)
        .map(|(_, _, extract)| extract.symbols.clone())
        .unwrap_or_default();

    let fan_in = declared
        .iter()
        .map(|symbol| {
            callers_of(edges, (&symbol.name, path))
                .len()
                .min(FAN_IN_CAP)
        })
        .sum::<usize>()
        .min(FAN_IN_CAP) as i64;
    let reached = declared
        .iter()
        .any(|symbol| tested(edges, (&symbol.name, path)));
    let commits = churn_of(repo, commit, path, churn)?;
    Ok(vec![
        Factor {
            name: "fan-in",
            value: fan_in,
            points: fan_in * FAN_IN_POINTS,
            cap: Some(FAN_IN_CAP as i64),
        },
        Factor {
            name: "untested",
            value: i64::from(!reached),
            points: if reached { 0 } else { UNTESTED },
            cap: None,
        },
        Factor {
            name: "churn",
            value: commits as i64,
            points: (commits as i64 * CHURN_POINTS).min(CHURN_CAP),
            cap: Some(CHURN_CAP / CHURN_POINTS),
        },
    ])
}

/// The callers of one node, as distinct `(symbol, path)` pairs.
fn callers_of(edges: &[Edge], node: (&str, &str)) -> BTreeSet<(String, String)> {
    edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Call && edge.to == node.0 && edge.to_path == node.1)
        .map(|edge| (edge.from.clone(), edge.from_path.clone()))
        .collect()
}

/// Every node within `hops` reverse call edges of `start`, excluding `start`.
fn reverse_hops(edges: &[Edge], start: (&str, &str), hops: usize) -> BTreeSet<(String, String)> {
    let mut seen = BTreeSet::new();
    let mut frontier = vec![(start.0.to_string(), start.1.to_string())];
    for _ in 0..hops {
        let mut next = Vec::new();
        for (name, path) in &frontier {
            for caller in callers_of(edges, (name, path)) {
                if seen.insert(caller.clone()) {
                    next.push(caller);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    seen
}

/// Whether a test edge reaches the node, itself included.
fn tested(edges: &[Edge], start: (&str, &str)) -> bool {
    let mut nodes = reverse_hops(edges, start, TEST_HOPS);
    nodes.insert((start.0.to_string(), start.1.to_string()));
    edges.iter().any(|edge| {
        edge.kind == EdgeKind::Test
            && nodes
                .iter()
                .any(|(name, path)| edge.to == *name && edge.to_path == *path)
    })
}

/// Whether the symbol exists only in the newest commit.
fn young(
    repo: &Repo,
    cache: &etymon_semantic::Cache,
    commit: Oid,
    path: &str,
    name: &str,
) -> Result<bool> {
    let Object::Commit(commit) = repo.read_object(commit)? else {
        return Ok(false);
    };
    let Some(parent) = commit.parents.first() else {
        return Ok(true);
    };
    let tree = tree_of(repo, *parent)?;
    let mut paths = BTreeSet::new();
    paths.insert(path.as_bytes().to_vec());
    let before = extract_paths(repo, cache, tree, &paths)?;
    Ok(!before
        .iter()
        .any(|(_, symbols)| symbols.iter().any(|symbol| symbol.name == name)))
}

/// How many of the last `window` commits touched the path.
fn churn_of(repo: &Repo, rev: Oid, path: &str, window: usize) -> Result<usize> {
    let mut memo = HashMap::new();
    let mut count = 0;
    let mut current = Some(rev);
    for _ in 0..window {
        let Some(oid) = current else {
            break;
        };
        let Object::Commit(commit) = repo.read_object(oid)? else {
            break;
        };
        let touched = match commit.parents.first() {
            Some(parent) => {
                changed_paths_between(repo, tree_of(repo, *parent)?, commit.tree, &mut memo)?
                    .iter()
                    .any(|changed| changed == path.as_bytes())
            }
            None => holds(repo, commit.tree, path)?,
        };
        if touched {
            count += 1;
        }
        current = commit.parents.first().copied();
    }
    Ok(count)
}

/// Whether one tree holds the path.
fn holds(repo: &Repo, tree: Oid, path: &str) -> Result<bool> {
    let trees = tree_cache_for(repo)?;
    Ok(trees
        .flatten(tree, repo.objects())?
        .contains_key(path.as_bytes()))
}
