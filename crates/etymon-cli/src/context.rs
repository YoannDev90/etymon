//! A canonical slice of the code around one symbol.
//!
//! The slice is what an agent reads before it edits: the declaration, its
//! signature, who calls it, what it calls, the tests that reach it and, when
//! asked, how it got here. Sections are ordered from the most stable to the most
//! volatile and every list is sorted, so two runs over the same revision produce
//! the same bytes and a series of prompts shares a prefix.

use std::collections::BTreeSet;

use anyhow::{Result, bail};
use etymon_codegraph::EdgeKind;
use etymon_core::oid::Oid;
use etymon_semantic::{Symbol, body_of};
use serde_json::{Value, json};

use crate::json;
use crate::lineage::{Step, collect_steps, detail};
use crate::semantic::{Edge, cache_for, collect, collect_tests, graph, is_named, resolve, sources};

/// How many entries of each list a slice carries.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub callers: usize,
    pub calls: usize,
    pub tests: usize,
}

/// One end of a call, placed in the repository.
struct Site {
    symbol: String,
    path: String,
    line: usize,
}

/// A bounded list, with what it left out.
struct List {
    items: Vec<Site>,
    total: usize,
}

impl List {
    fn truncate(mut items: Vec<Site>, budget: usize) -> Self {
        let total = items.len();
        if budget > 0 && items.len() > budget {
            items.truncate(budget);
        }
        Self { items, total }
    }

    fn truncated(&self) -> bool {
        self.items.len() < self.total
    }

    fn to_json(&self) -> Value {
        json!({
            "items": self
                .items
                .iter()
                .map(|site| json!({
                    "symbol": site.symbol,
                    "path": site.path,
                    "line": site.line,
                }))
                .collect::<Vec<_>>(),
            "total": self.total,
            "truncated": self.truncated(),
        })
    }
}

/// Prints, or emits as JSON, the context slice of one symbol.
pub fn run(
    name: &str,
    rev: &str,
    path: Option<&str>,
    body: bool,
    history: usize,
    budget: Budget,
    json_output: bool,
) -> Result<()> {
    let repo = crate::discover()?;
    let cache = cache_for(&repo)?;
    let commit = resolve(&repo, rev)?;
    let files = collect(&repo, &cache, commit)?;
    let tests = collect_tests(&repo, &cache, commit)?;
    let edges = graph(&files, &tests);

    let mut candidates: Vec<(String, Symbol)> = files
        .iter()
        .flat_map(|(file, _, extract)| {
            extract
                .symbols
                .iter()
                .filter(|symbol| is_named(&symbol.name, name))
                .map(move |symbol| (file.clone(), symbol.clone()))
        })
        .filter(|(file, _)| path.is_none_or(|wanted| wanted == file))
        .collect();
    candidates.sort_by(|left, right| {
        (left.0.as_str(), left.1.start_line, left.1.name.as_str()).cmp(&(
            right.0.as_str(),
            right.1.start_line,
            right.1.name.as_str(),
        ))
    });
    let (declared_in, symbol) = match candidates.len() {
        0 => bail!("no symbol named {name} at {rev}"),
        1 => candidates.pop().expect("one candidate"),
        _ => {
            let places = candidates
                .iter()
                .map(|(file, symbol)| format!("{} at {file}:{}", symbol.name, symbol.start_line))
                .collect::<Vec<_>>()
                .join(", ");
            bail!("{name} is declared more than once: {places}; pass --path");
        }
    };

    let definition = if body {
        let mut paths = BTreeSet::new();
        paths.insert(declared_in.clone());
        sources(&repo, commit, &paths)?
            .get(&declared_in)
            .map(|source| body_of(source, &symbol))
    } else {
        None
    };

    let callers = List::truncate(
        sites(
            &edges,
            |edge| {
                edge.kind == EdgeKind::Call && edge.to == symbol.name && edge.to_path == declared_in
            },
            |edge| Site {
                symbol: edge.from.clone(),
                path: edge.from_path.clone(),
                line: edge.line,
            },
        ),
        budget.callers,
    );
    let calls = List::truncate(
        sites(
            &edges,
            |edge| {
                edge.kind == EdgeKind::Call
                    && edge.from == symbol.name
                    && edge.from_path == declared_in
            },
            |edge| Site {
                symbol: edge.to.clone(),
                path: edge.to_path.clone(),
                line: edge.line,
            },
        ),
        budget.calls,
    );
    let tests = List::truncate(
        sites(
            &edges,
            |edge| {
                edge.kind == EdgeKind::Test && edge.to == symbol.name && edge.to_path == declared_in
            },
            |edge| Site {
                symbol: edge.from.clone(),
                path: edge.from_path.clone(),
                line: edge.line,
            },
        ),
        budget.tests,
    );
    let steps: Vec<Step> = if history == 0 {
        Vec::new()
    } else {
        collect_steps(&repo, &symbol.name, rev, Some(&declared_in), history)?.2
    };

    if json_output {
        json::emit(&json::value(
            "context",
            json!({
                "symbol": {
                    "name": symbol.name,
                    "kind": symbol.kind.as_str(),
                    "path": declared_in,
                    "start_line": symbol.start_line,
                    "end_line": symbol.end_line,
                    "signature": symbol.signature,
                },
                "revision": commit.to_hex(),
                "definition": definition,
                "callers": callers.to_json(),
                "calls": calls.to_json(),
                "tests": tests.to_json(),
                "history": {
                    "items": steps
                        .iter()
                        .map(|step| json!({
                            "commit": step.commit().to_hex(),
                            "detail": detail(step),
                        }))
                        .collect::<Vec<_>>(),
                    "total": steps.len(),
                    "truncated": false,
                },
            }),
        ))?;
        return Ok(());
    }

    println!(
        "symbol {} ({}) at {}:{}-{}",
        symbol.name,
        symbol.kind.as_str(),
        declared_in,
        symbol.start_line,
        symbol.end_line
    );
    println!("signature {}", symbol.signature);
    if let Some(definition) = &definition {
        println!("definition");
        for line in definition.lines() {
            println!("  {line}");
        }
    }
    print_list("callers", &callers);
    print_list("calls", &calls);
    print_list("tests", &tests);
    if history > 0 {
        println!("history ({}):", steps.len());
        for step in &steps {
            println!("  {} {}", short(step.commit()), detail(step));
        }
    }
    // The revision is the only field that moves when an unrelated commit lands, so
    // it goes last: everything before it is a cacheable prefix.
    println!("revision {}", commit.to_hex());
    Ok(())
}

/// Collects the sites the matching edges name, sorted and deduplicated.
fn sites(edges: &[Edge], keep: impl Fn(&Edge) -> bool, place: impl Fn(&Edge) -> Site) -> Vec<Site> {
    let mut found = BTreeSet::new();
    for edge in edges.iter().filter(|edge| keep(edge)) {
        let site = place(edge);
        found.insert((site.path, site.symbol, site.line));
    }
    found
        .into_iter()
        .map(|(path, symbol, line)| Site { symbol, path, line })
        .collect()
}

fn print_list(title: &str, list: &List) {
    if list.truncated() {
        println!("{title} ({} of {}):", list.items.len(), list.total);
    } else {
        println!("{title} ({}):", list.total);
    }
    for site in &list.items {
        println!("  {}  {}:{}", site.symbol, site.path, site.line);
    }
}

fn short(oid: Oid) -> String {
    let hex = oid.to_hex();
    hex[..12.min(hex.len())].to_string()
}
