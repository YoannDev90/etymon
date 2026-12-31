//! Functions nothing calls.
//!
//! The call graph `map` builds already knows which symbols are reached by a
//! resolved call edge. What is left is a candidate list: a function called
//! through a trait object, a macro or an external crate has no edge here, so the
//! answer is "no caller in this repository's call graph", never "unused".

use std::collections::BTreeSet;

use anyhow::Result;
use etymon_semantic::Kind;
use serde_json::json;

use crate::json;
use crate::semantic::{cache_for, collect, collect_tests, graph, resolve};

/// One function with no caller.
struct Candidate {
    path: String,
    name: String,
    kind: &'static str,
    line: usize,
}

/// Lists the functions and methods no resolved call edge reaches.
pub fn run(rev: &str, path: Option<&str>, json_output: bool) -> Result<()> {
    let repo = crate::discover()?;
    let cache = cache_for(&repo)?;
    let commit = resolve(&repo, rev)?;
    let files = collect(&repo, &cache, commit)?;
    let tests = collect_tests(&repo, &cache, commit)?;
    let edges = graph(&files, &tests);

    let called: BTreeSet<(String, String)> = edges
        .iter()
        .map(|edge| (edge.to_path.clone(), edge.to.clone()))
        .collect();

    let mut candidates = Vec::new();
    for (file, _, extract) in &files {
        if path.is_some_and(|wanted| !file.starts_with(wanted)) {
            continue;
        }
        for symbol in &extract.symbols {
            if !matches!(symbol.kind, Kind::Function | Kind::Method) {
                continue;
            }
            if excluded(&symbol.name) {
                continue;
            }
            if called.contains(&(file.clone(), symbol.name.clone())) {
                continue;
            }
            candidates.push(Candidate {
                path: file.clone(),
                name: symbol.name.clone(),
                kind: symbol.kind.as_str(),
                line: symbol.start_line,
            });
        }
    }
    candidates.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.line.cmp(&right.line))
    });

    if json_output {
        json::emit(&json::value(
            "dead-code",
            json!({
                "revision": commit.to_hex(),
                "candidates": candidates.iter().map(|candidate| json!({
                    "path": candidate.path,
                    "name": candidate.name,
                    "kind": candidate.kind,
                    "line": candidate.line,
                })).collect::<Vec<_>>(),
            }),
        ))?;
        return Ok(());
    }

    if candidates.is_empty() {
        println!("no function without a caller");
        return Ok(());
    }
    for candidate in &candidates {
        println!(
            "{}:{}  {}  {}",
            candidate.path, candidate.line, candidate.kind, candidate.name
        );
    }
    println!(
        "{} candidate(s): no caller in this repository's call graph",
        candidates.len()
    );
    Ok(())
}

/// Names that are never dead by construction.
fn excluded(name: &str) -> bool {
    let last = name.rsplit("::").next().unwrap_or(name);
    if last == "main" || last.starts_with('_') {
        return true;
    }
    // An in-file test module: the harness calls these, not the program.
    name.split("::").any(|segment| segment == "tests")
}
