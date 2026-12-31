//! A canonical slice of the code around one symbol.
//!
//! The slice is what an agent reads before it edits: the declaration, its
//! signature, who calls it, what it calls, the tests that reach it and, when
//! asked, how it got here. Sections are ordered from the most stable to the most
//! volatile and every list is sorted, so two runs over the same revision produce
//! the same bytes and a series of prompts shares a prefix.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use anyhow::{Result, bail};
use etymon_codegraph::EdgeKind;
use etymon_core::oid::Oid;
use etymon_repo::Repo;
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

impl Default for Budget {
    fn default() -> Self {
        Self {
            callers: 10,
            calls: 10,
            tests: 10,
        }
    }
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

/// The slice itself, before it is printed.
pub(crate) struct Slice {
    commit: Oid,
    symbol: Symbol,
    path: String,
    definition: Option<String>,
    callers: List,
    calls: List,
    tests: List,
    steps: Vec<Step>,
    history: usize,
    paths: BTreeSet<String>,
}

impl Slice {
    /// Returns the commit the slice was read at.
    pub(crate) fn commit(&self) -> Oid {
        self.commit
    }

    /// Returns the symbol the slice is about.
    pub(crate) fn symbol(&self) -> &Symbol {
        &self.symbol
    }

    /// Returns the file that declares the symbol.
    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// Returns every file the slice mentions: the declaration, its callers and
    /// the tests that reach it, before any budget truncated the lists.
    pub(crate) fn paths(&self) -> &BTreeSet<String> {
        &self.paths
    }

    /// Renders the human form, the one that has to be stable byte for byte.
    pub(crate) fn text(&self) -> String {
        let mut text = String::new();
        let _ = writeln!(
            text,
            "symbol {} ({}) at {}:{}-{}",
            self.symbol.name,
            self.symbol.kind.as_str(),
            self.path,
            self.symbol.start_line,
            self.symbol.end_line
        );
        let _ = writeln!(text, "signature {}", self.symbol.signature);
        if let Some(definition) = &self.definition {
            text.push_str("definition\n");
            for line in definition.lines() {
                let _ = writeln!(text, "  {line}");
            }
        }
        write_list(&mut text, "callers", &self.callers);
        write_list(&mut text, "calls", &self.calls);
        write_list(&mut text, "tests", &self.tests);
        if self.history > 0 {
            let _ = writeln!(text, "history ({}):", self.steps.len());
            for step in &self.steps {
                let _ = writeln!(text, "  {} {}", short(step.commit()), detail(step));
            }
        }
        // The revision is the only field that moves when an unrelated commit
        // lands, so it goes last: everything before it is a cacheable prefix.
        let _ = writeln!(text, "revision {}", self.commit.to_hex());
        text
    }

    fn to_json(&self) -> Value {
        json!({
            "symbol": {
                "name": self.symbol.name,
                "kind": self.symbol.kind.as_str(),
                "path": self.path,
                "start_line": self.symbol.start_line,
                "end_line": self.symbol.end_line,
                "signature": self.symbol.signature,
            },
            "revision": self.commit.to_hex(),
            "definition": self.definition,
            "callers": self.callers.to_json(),
            "calls": self.calls.to_json(),
            "tests": self.tests.to_json(),
            "history": {
                "items": self
                    .steps
                    .iter()
                    .map(|step| json!({
                        "commit": step.commit().to_hex(),
                        "detail": detail(step),
                    }))
                    .collect::<Vec<_>>(),
                "total": self.steps.len(),
                "truncated": false,
            },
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
    let slice = assemble(&repo, name, rev, path, body, history, budget)?;
    if json_output {
        json::emit(&json::value("context", slice.to_json()))?;
        return Ok(());
    }
    print!("{}", slice.text());
    Ok(())
}

/// Reads one slice from the repository.
pub(crate) fn assemble(
    repo: &Repo,
    name: &str,
    rev: &str,
    path: Option<&str>,
    body: bool,
    history: usize,
    budget: Budget,
) -> Result<Slice> {
    let cache = cache_for(repo)?;
    let commit = resolve(repo, rev)?;
    let files = collect(repo, &cache, commit)?;
    let tests = collect_tests(repo, &cache, commit)?;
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
        sources(repo, commit, &paths)?
            .get(&declared_in)
            .map(|source| body_of(source, &symbol))
    } else {
        None
    };

    let caller_sites = sites(
        &edges,
        |edge| edge.kind == EdgeKind::Call && edge.to == symbol.name && edge.to_path == declared_in,
        |edge| Site {
            symbol: edge.from.clone(),
            path: edge.from_path.clone(),
            line: edge.line,
        },
    );
    let call_sites = sites(
        &edges,
        |edge| {
            edge.kind == EdgeKind::Call && edge.from == symbol.name && edge.from_path == declared_in
        },
        |edge| Site {
            symbol: edge.to.clone(),
            path: edge.to_path.clone(),
            line: edge.line,
        },
    );
    let test_sites = sites(
        &edges,
        |edge| edge.kind == EdgeKind::Test && edge.to == symbol.name && edge.to_path == declared_in,
        |edge| Site {
            symbol: edge.from.clone(),
            path: edge.from_path.clone(),
            line: edge.line,
        },
    );

    let mut paths = BTreeSet::new();
    paths.insert(declared_in.clone());
    paths.extend(caller_sites.iter().map(|site| site.path.clone()));
    paths.extend(test_sites.iter().map(|site| site.path.clone()));

    let steps: Vec<Step> = if history == 0 {
        Vec::new()
    } else {
        collect_steps(repo, &symbol.name, rev, Some(&declared_in), history)?.2
    };

    Ok(Slice {
        commit,
        symbol,
        path: declared_in,
        definition,
        callers: List::truncate(caller_sites, budget.callers),
        calls: List::truncate(call_sites, budget.calls),
        tests: List::truncate(test_sites, budget.tests),
        steps,
        history,
        paths,
    })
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

fn write_list(text: &mut String, title: &str, list: &List) {
    if list.truncated() {
        let _ = writeln!(text, "{title} ({} of {}):", list.items.len(), list.total);
    } else {
        let _ = writeln!(text, "{title} ({}):", list.total);
    }
    for site in &list.items {
        let _ = writeln!(text, "  {}  {}:{}", site.symbol, site.path, site.line);
    }
}

fn short(oid: Oid) -> String {
    let hex = oid.to_hex();
    hex[..12.min(hex.len())].to_string()
}
