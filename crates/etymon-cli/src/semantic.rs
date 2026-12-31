//! Symbols, for looking at code rather than at lines.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::IsTerminal;
use std::path::Path;

use anyhow::{Context, Result, bail};
use etymon_codegraph::{Confidence, Edge as GraphEdge, EdgeKind, Graph, Node, NodeId, NodeKind};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_log::Log;
use etymon_refs::Head;
use etymon_repo::tree_builder::fold;
use etymon_repo::worktree::diff_reusing_with;
use etymon_repo::{ObjectStore, PathChanges, Repo, TreeCache, merge_base};
use etymon_review::{
    App, Body, Call, Caller, Candidate, Outcome, Overlap, View, key, render_once, run,
    terminal_size,
};
use etymon_semantic::{
    Cache, Change, Extract, Noise, SemanticExtractor, Symbol, Symbols, Verdict, body_of, for_path,
};
use etymon_workspace::{Stats, Workspace};
use serde_json::{Value, json};

use crate::history::MAIN;
use crate::json;
use crate::remote;
use crate::{discover, now_seconds, parse_oid};

/// A call, with both ends placed in the repository.
pub(crate) struct Edge {
    pub(crate) from_path: String,
    pub(crate) from: String,
    pub(crate) to_path: String,
    pub(crate) to: String,
    pub(crate) line: usize,
    pub(crate) kind: EdgeKind,
}

/// Lists the symbols a source file declares.
pub fn symbols(path: &Path) -> Result<()> {
    let Some(extractor) = for_path(path) else {
        bail!("no extractor for {}", path.display());
    };

    let source = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let extract = extractor.extract(&source)?;

    for symbol in &extract.symbols {
        println!(
            "{:<9} {:<36} {:>4}-{:<4}",
            symbol.kind.as_str(),
            symbol.name,
            symbol.start_line,
            symbol.end_line
        );
    }
    Ok(())
}

/// A call neighbourhood to keep the map around.
#[derive(Clone, Copy)]
pub struct Around<'a> {
    /// Symbol name, bare or qualified.
    pub symbol: &'a str,
    /// How many call hops to keep.
    pub depth: usize,
    /// `callers`, `callees` or `both`.
    pub direction: &'a str,
}

/// Exports the code map of a revision, around a symbol or between revisions.
pub fn map(
    rev: Option<&str>,
    changed: Option<&[String]>,
    around: Option<Around<'_>>,
    html: Option<&Path>,
    limit: usize,
    json_output: bool,
) -> Result<()> {
    if let Some(changed) = changed {
        return map_changed(changed, html, limit, json_output);
    }
    map_one(rev.unwrap_or("HEAD"), around, html, limit, json_output)
}

/// Keeps the first `limit` nodes and the edges between them, and says how many
/// nodes there were. An edge with a dropped endpoint is dropped with it.
fn truncate(document: &mut Value, limit: usize) -> bool {
    if limit == 0 {
        return false;
    }
    let nodes = document["nodes"].as_array().cloned().unwrap_or_default();
    if nodes.len() <= limit {
        return false;
    }
    let kept: Vec<Value> = nodes[..limit].to_vec();
    let ids: HashSet<u64> = kept.iter().filter_map(|node| node["id"].as_u64()).collect();
    let edges: Vec<Value> = document["edges"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|edge| {
            let endpoint = |key: &str| edge[key].as_u64().is_some_and(|id| ids.contains(&id));
            endpoint("from") && endpoint("to")
        })
        .collect();
    document["nodes"] = json!(kept);
    document["edges"] = json!(edges);
    document["truncated"] = json!(true);
    document["total_nodes"] = json!(nodes.len());
    true
}

fn map_one(
    rev: &str,
    around: Option<Around<'_>>,
    html: Option<&Path>,
    limit: usize,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let cache = cache_for(&repo)?;
    let commit = resolve(&repo, rev)?;
    let files = collect(&repo, &cache, commit)?;
    let tests = collect_tests(&repo, &cache, commit)?;
    let name = repo
        .root()
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("repository");
    let map = Graph::build(name, &files, &tests);
    let direction = Direction::parse(around.map_or("both", |around| around.direction))?;
    let depth = around.map_or(0, |around| around.depth);
    let focused = around
        .map(|around| focus(&map, around.symbol, depth, direction))
        .transpose()?;

    let (nodes, edges) = match &focused {
        Some(focused) => focused.json(),
        None => full_json(&map),
    };
    let mut document = json!({
        "revision": commit.to_hex(),
        "nodes": nodes,
        "edges": edges,
        "truncated": false,
    });
    if let Some(around) = around {
        let object = document.as_object_mut().expect("object");
        object.insert("focus".to_string(), json!(around.symbol));
        object.insert("depth".to_string(), json!(depth));
        object.insert("direction".to_string(), json!(direction.as_str()));
    }
    let truncated = truncate(&mut document, limit);

    if let Some(path) = html {
        if json_output {
            bail!("--html and --json cannot be combined");
        }
        write_html(path, &document)?;
        println!("{}", path.display());
        return Ok(());
    }

    if json_output {
        json::emit(&json::value("map", document))?;
        return Ok(());
    }

    if let Some(focused) = &focused {
        println!(
            "around {} depth {depth} ({}): {} nodes, {} calls",
            focused.name,
            direction.as_str(),
            focused.nodes.len(),
            focused.edges.len()
        );
        for (node, distance, _) in &focused.nodes {
            println!(
                "{distance} {:<9} {:<28} {}:{}",
                node.kind.as_str(),
                node.name,
                node.path.as_deref().unwrap_or(""),
                node.line.unwrap_or(0)
            );
        }
        return Ok(());
    }

    let modules = map
        .nodes()
        .iter()
        .filter(|node| node.kind == NodeKind::Module)
        .count();
    let files = map
        .nodes()
        .iter()
        .filter(|node| node.kind == NodeKind::File)
        .count();
    let symbols = map
        .nodes()
        .iter()
        .filter(|node| node.kind == NodeKind::Symbol)
        .count();
    let tests = map
        .nodes()
        .iter()
        .filter(|node| node.kind == NodeKind::Test)
        .count();
    let contains = map
        .edges()
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Contains)
        .count();
    let imports = map
        .edges()
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Import)
        .count();
    let calls = map
        .edges()
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Call)
        .count();
    let test_calls = map
        .edges()
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Test)
        .count();
    let candidates = map
        .edges()
        .iter()
        .filter(|edge| edge.confidence == Some(Confidence::Candidate))
        .count();

    println!("revision {}", commit.to_hex());
    println!("crate {name}");
    println!(
        "{} nodes: {modules} modules, {files} files, {symbols} symbols, {tests} tests",
        map.nodes().len()
    );
    println!(
        "{} edges: {contains} contains, {imports} imports, {calls} calls, {test_calls} test calls",
        map.edges().len()
    );
    if candidates > 0 {
        println!("{candidates} candidate call(s) to a module, not to a symbol");
    }
    if truncated {
        let shown = document["nodes"].as_array().map_or(0, Vec::len);
        let total = document["total_nodes"].as_u64().unwrap_or(0);
        println!("--limit: {shown} of {total} nodes, edges between them only");
    }
    Ok(())
}

fn map_changed(
    range: &[String],
    html: Option<&Path>,
    limit: usize,
    json_output: bool,
) -> Result<()> {
    let [old, new] = range else {
        bail!("--changed needs OLD and NEW");
    };
    let repo = discover()?;
    let cache = cache_for(&repo)?;
    let old_commit = resolve(&repo, old)?;
    let new_commit = resolve(&repo, new)?;
    let old_files = collect(&repo, &cache, old_commit)?;
    let old_tests = collect_tests(&repo, &cache, old_commit)?;
    let new_files = collect(&repo, &cache, new_commit)?;
    let new_tests = collect_tests(&repo, &cache, new_commit)?;
    let name = repo
        .root()
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("repository");
    let before = symbols_of_all(&old_files, &old_tests);
    let after = symbols_of_all(&new_files, &new_tests);
    let changes = etymon_semantic::compare(&before, &after);
    let old_map = Graph::build(name, &old_files, &old_tests);
    let new_map = Graph::build(name, &new_files, &new_tests);
    let view = ChangedView::build(&old_map, &new_map, &changes);
    let mut document = view.document(&old_commit.to_hex(), &new_commit.to_hex());
    truncate(&mut document, limit);

    if let Some(path) = html {
        if json_output {
            bail!("--html and --json cannot be combined");
        }
        write_html(path, &document)?;
        println!("{}", path.display());
        return Ok(());
    }
    if json_output {
        json::emit(&json::value("map", document))?;
        return Ok(());
    }

    println!("base {}", old_commit.to_hex());
    println!("revision {}", new_commit.to_hex());
    println!(
        "{} changed symbols, {} callers",
        view.changes,
        view.callers()
    );
    for node in &view.nodes {
        let role = node
            .status
            .unwrap_or(if node.test { "test" } else { "caller" });
        println!(
            "{:<9} {:<9} {:<28} {}:{}",
            node.distance,
            role,
            node.node.name,
            node.node.path.as_deref().unwrap_or(""),
            node.node.line.unwrap_or(0)
        );
    }
    Ok(())
}

struct ChangedNode {
    id: NodeId,
    node: Node,
    distance: usize,
    status: Option<&'static str>,
    test: bool,
    similarity: Option<f32>,
}

struct ChangedEdge {
    edge: GraphEdge,
    from: NodeId,
    to: NodeId,
}

struct ChangedView {
    nodes: Vec<ChangedNode>,
    edges: Vec<ChangedEdge>,
    changes: usize,
}

impl ChangedView {
    fn build(old: &Graph, new: &Graph, changes: &[Change]) -> Self {
        let old_index = symbol_index(old);
        let new_index = symbol_index(new);
        let mut selected: BTreeMap<(String, String), ChangedNode> = BTreeMap::new();

        for change in changes {
            let (symbol, path, status, similarity, removed) = change_target(change);
            let (graph, index) = if removed {
                (old, &old_index)
            } else {
                (new, &new_index)
            };
            let key = (path.clone(), symbol.name.clone());
            let Some(id) = index.get(&key) else {
                continue;
            };
            let node = graph.node(*id).expect("changed node").clone();
            let changed = ChangedNode {
                id: 0,
                node,
                distance: 0,
                status: Some(status),
                test: false,
                similarity,
            };
            match selected.entry(key) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(changed);
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    if slot.get().status == Some("removed") && status != "removed" {
                        slot.insert(changed);
                    }
                }
            }
        }

        let mut impact = Vec::new();
        let targets: Vec<(String, String)> = selected.keys().cloned().collect();
        for key in targets {
            let removed = selected
                .get(&key)
                .is_some_and(|node| node.status == Some("removed"));
            let (graph, index) = if removed {
                (old, &old_index)
            } else {
                (new, &new_index)
            };
            let Some(target) = index.get(&key) else {
                continue;
            };
            for edge in graph
                .edges()
                .iter()
                .filter(|edge| matches!(edge.kind, EdgeKind::Call | EdgeKind::Test))
                .filter(|edge| edge.confidence == Some(Confidence::Resolved))
                .filter(|edge| edge.to == *target)
            {
                let Some(caller) = graph.node(edge.from) else {
                    continue;
                };
                let Some(caller_path) = &caller.path else {
                    continue;
                };
                let caller_key = (caller_path.clone(), caller.name.clone());
                let Some(caller_id) = new_index.get(&caller_key) else {
                    continue;
                };
                let caller = new.node(*caller_id).expect("caller node");
                let is_test = edge.kind == EdgeKind::Test;
                let entry = selected
                    .entry(caller_key.clone())
                    .or_insert_with(|| ChangedNode {
                        id: 0,
                        node: caller.clone(),
                        distance: 1,
                        status: None,
                        test: false,
                        similarity: None,
                    });
                entry.test |= is_test;
                impact.push((caller_key, key.clone(), edge.clone()));
            }
        }

        let mut items: Vec<((String, String), ChangedNode)> = selected.into_iter().collect();
        items.sort_by(|a, b| (a.1.distance, &a.0).cmp(&(b.1.distance, &b.0)));
        let remap: HashMap<(String, String), NodeId> = items
            .iter()
            .enumerate()
            .map(|(id, (key, _))| (key.clone(), id as NodeId))
            .collect();
        let mut nodes = Vec::with_capacity(items.len());
        for (key, mut node) in items {
            node.id = remap[&key];
            nodes.push(node);
        }

        let mut seen = BTreeSet::new();
        let mut edges = Vec::new();
        for (from_key, to_key, edge) in impact {
            let (Some(from), Some(to)) = (remap.get(&from_key), remap.get(&to_key)) else {
                continue;
            };
            if seen.insert((*from, *to, edge.kind, edge.line)) {
                edges.push(ChangedEdge {
                    edge,
                    from: *from,
                    to: *to,
                });
            }
        }

        Self {
            nodes,
            edges,
            changes: changes.len(),
        }
    }

    fn callers(&self) -> usize {
        self.nodes.iter().filter(|node| node.distance > 0).count()
    }

    fn document(&self, base: &str, revision: &str) -> Value {
        let nodes: Vec<Value> = self
            .nodes
            .iter()
            .map(|changed| {
                let mut value = node_json(&changed.node, changed.id);
                let object = value.as_object_mut().expect("object");
                object.insert("distance".to_string(), json!(changed.distance));
                if let Some(status) = changed.status {
                    object.insert("status".to_string(), json!(status));
                }
                if changed.test {
                    object.insert("test".to_string(), json!(true));
                }
                if let Some(similarity) = changed.similarity {
                    object.insert("similarity".to_string(), json!(similarity));
                }
                value
            })
            .collect();
        let edges: Vec<Value> = self
            .edges
            .iter()
            .map(|changed| edge_json(&changed.edge, changed.from, changed.to))
            .collect();
        json!({
            "base": base,
            "revision": revision,
            "changes": self.changes,
            "nodes": nodes,
            "edges": edges,
            "truncated": false,
        })
    }
}

fn symbol_index(graph: &Graph) -> HashMap<(String, String), NodeId> {
    graph
        .nodes()
        .iter()
        .filter(|node| node.kind == NodeKind::Symbol)
        .filter_map(|node| Some(((node.path.clone()?, node.name.clone()), node.id)))
        .collect()
}

fn is_breaking(change: &Change) -> bool {
    match change {
        Change::Modified {
            signature_changed, ..
        }
        | Change::Shifted {
            signature_changed, ..
        } => *signature_changed,
        Change::Removed { .. } => true,
        Change::Moved { .. } | Change::Renamed { .. } | Change::Added { .. } => false,
    }
}

fn change_target(change: &Change) -> (&Symbol, String, &'static str, Option<f32>, bool) {
    match change {
        Change::Moved { symbol, to, .. } => (symbol, to.clone(), "moved", None, false),
        Change::Renamed { symbol, path, .. } => (symbol, path.clone(), "renamed", None, false),
        Change::Shifted {
            symbol,
            from_path,
            to_path,
            similarity,
            ..
        } => {
            let status = if from_path == to_path {
                "renamed"
            } else {
                "moved"
            };
            (symbol, to_path.clone(), status, Some(*similarity), false)
        }
        Change::Modified { symbol, path, .. } => (symbol, path.clone(), "changed", None, false),
        Change::Added { symbol, path } => (symbol, path.clone(), "added", None, false),
        Change::Removed { symbol, path } => (symbol, path.clone(), "removed", None, true),
    }
}

#[derive(Clone, Copy)]
enum Direction {
    Callers,
    Callees,
    Both,
}

impl Direction {
    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "callers" => Ok(Self::Callers),
            "callees" => Ok(Self::Callees),
            "both" => Ok(Self::Both),
            other => bail!("unknown direction {other}"),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Callers => "callers",
            Self::Callees => "callees",
            Self::Both => "both",
        }
    }

    fn steps(self, edge: &GraphEdge) -> Vec<(NodeId, NodeId)> {
        match self {
            Self::Callees => vec![(edge.from, edge.to)],
            Self::Callers => vec![(edge.to, edge.from)],
            Self::Both => vec![(edge.from, edge.to), (edge.to, edge.from)],
        }
    }
}

struct Focus<'a> {
    name: String,
    nodes: Vec<(&'a Node, usize, NodeId)>,
    edges: Vec<(&'a GraphEdge, NodeId, NodeId)>,
}

impl Focus<'_> {
    fn json(&self) -> (Vec<Value>, Vec<Value>) {
        let nodes = self
            .nodes
            .iter()
            .map(|(node, distance, id)| {
                let mut value = node_json(node, *id);
                value
                    .as_object_mut()
                    .expect("object")
                    .insert("distance".to_string(), json!(distance));
                value
            })
            .collect();
        let edges = self
            .edges
            .iter()
            .map(|(edge, from, to)| edge_json(edge, *from, *to))
            .collect();
        (nodes, edges)
    }
}

fn focus<'a>(map: &'a Graph, name: &str, depth: usize, direction: Direction) -> Result<Focus<'a>> {
    let mut seeds: Vec<NodeId> = map
        .nodes()
        .iter()
        .filter(|node| node.kind == NodeKind::Symbol && is_named(&node.name, name))
        .map(|node| node.id)
        .collect();
    seeds.sort_unstable();
    if seeds.is_empty() {
        bail!("no symbol named {name}");
    }

    let mut distances: BTreeMap<NodeId, usize> = seeds.iter().map(|id| (*id, 0)).collect();
    let mut frontier: BTreeSet<NodeId> = seeds.into_iter().collect();
    for level in 1..=depth {
        let mut next = BTreeSet::new();
        for edge in map
            .edges()
            .iter()
            .filter(|edge| matches!(edge.kind, EdgeKind::Call | EdgeKind::Test))
            .filter(|edge| edge.confidence == Some(Confidence::Resolved))
        {
            for (from, to) in direction.steps(edge) {
                if frontier.contains(&from) && !distances.contains_key(&to) {
                    distances.insert(to, level);
                    next.insert(to);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }

    let mut selected: Vec<(NodeId, usize)> = distances.into_iter().collect();
    selected.sort_by_key(|(id, distance)| (*distance, *id));
    let remap: HashMap<NodeId, NodeId> = selected
        .iter()
        .enumerate()
        .map(|(new, (old, _))| (*old, new as NodeId))
        .collect();
    let nodes = selected
        .iter()
        .map(|(id, distance)| (map.node(*id).expect("selected node"), *distance, remap[id]))
        .collect();
    let edges = map
        .edges()
        .iter()
        .filter(|edge| matches!(edge.kind, EdgeKind::Call | EdgeKind::Test))
        .filter(|edge| edge.confidence == Some(Confidence::Resolved))
        .filter_map(|edge| Some((edge, *remap.get(&edge.from)?, *remap.get(&edge.to)?)))
        .collect();

    Ok(Focus {
        name: name.to_string(),
        nodes,
        edges,
    })
}

fn full_json(map: &Graph) -> (Vec<Value>, Vec<Value>) {
    let nodes = map
        .nodes()
        .iter()
        .map(|node| node_json(node, node.id))
        .collect();
    let edges = map
        .edges()
        .iter()
        .map(|edge| edge_json(edge, edge.from, edge.to))
        .collect();
    (nodes, edges)
}

fn node_json(node: &Node, id: NodeId) -> Value {
    let mut value = json!({
        "id": id,
        "kind": node.kind.as_str(),
        "name": node.name,
    });
    let object = value.as_object_mut().expect("object");
    if let Some(path) = &node.path {
        object.insert("path".to_string(), json!(path));
    }
    if let Some(module) = &node.module {
        object.insert("module".to_string(), json!(module));
    }
    if let Some(line) = node.line {
        object.insert("line".to_string(), json!(line));
    }
    if let Some(end_line) = node.end_line {
        object.insert("end_line".to_string(), json!(end_line));
    }
    if let Some(symbol_kind) = &node.symbol_kind {
        object.insert("symbol_kind".to_string(), json!(symbol_kind));
    }
    if let Some(language) = &node.language {
        object.insert("language".to_string(), json!(language));
    }
    value
}

fn edge_json(edge: &GraphEdge, from: NodeId, to: NodeId) -> Value {
    let mut value = json!({
        "from": from,
        "to": to,
        "kind": edge.kind.as_str(),
    });
    let object = value.as_object_mut().expect("object");
    if let Some(line) = edge.line {
        object.insert("line".to_string(), json!(line));
    }
    if let Some(confidence) = edge.confidence {
        object.insert("confidence".to_string(), json!(confidence.as_str()));
    }
    value
}

/// Reports what changed between two revisions, in symbols.
pub fn diff(
    old: &str,
    new: &str,
    limit: usize,
    report_noise: bool,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let cache = cache_for(&repo)?;
    let old_commit = resolve(&repo, old)?;
    let new_commit = resolve(&repo, new)?;
    let old_tree = tree_of(&repo, old_commit)?;
    let new_tree = tree_of(&repo, new_commit)?;
    let old_label = old_commit.to_hex();
    let new_label = new_commit.to_hex();
    let comparison = Comparison {
        old_tree,
        new_tree,
        old_label: &old_label,
        new_label: &new_label,
        limit,
        noise: report_noise,
        json: json_output,
        worktree: false,
    };
    diff_trees(&repo, &cache, &comparison)
}

/// Compares the working tree, or a workspace overlay, with a base revision.
pub fn diff_worktree(
    base: Option<&str>,
    limit: usize,
    report_noise: bool,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let cache = cache_for(&repo)?;
    let (base_commit, base_tree, tree) = worktree_trees(&repo, base)?;
    let base_label = base_commit.to_hex();
    let comparison = Comparison {
        old_tree: base_tree,
        new_tree: tree,
        old_label: &base_label,
        new_label: "worktree",
        limit,
        noise: report_noise,
        json: json_output,
        worktree: true,
    };
    diff_trees(&repo, &cache, &comparison)
}

struct Comparison<'a> {
    old_tree: Oid,
    new_tree: Oid,
    old_label: &'a str,
    new_label: &'a str,
    limit: usize,
    noise: bool,
    json: bool,
    worktree: bool,
}

/// The paths that differ between two trees. A missing old tree means every path
/// of the newer one is new, which is what a root commit carries.
pub(crate) fn changed_path_names(
    repo: &Repo,
    old_tree: Option<Oid>,
    new_tree: Oid,
) -> Result<Vec<String>> {
    let paths = match old_tree {
        Some(old) => changed_paths_between(repo, old, new_tree, &mut HashMap::new())?,
        None => {
            let trees = tree_cache_for(repo)?;
            trees
                .flatten(new_tree, repo.objects())?
                .into_keys()
                .collect()
        }
    };
    Ok(paths
        .into_iter()
        .map(|path| String::from_utf8_lossy(&path).into_owned())
        .collect())
}

/// What changed between two trees, in symbols. A missing old tree means the
/// newer one is the whole change, which is what a root commit carries.
pub(crate) fn changes_between(
    repo: &Repo,
    cache: &Cache,
    old_tree: Option<Oid>,
    new_tree: Oid,
) -> Result<Vec<Change>> {
    let before = match old_tree {
        Some(tree) => symbols_of(&collect_files_tree(repo, cache, tree, module_of, None)?),
        None => Symbols::new(),
    };
    let after = symbols_of(&collect_files_tree(repo, cache, new_tree, module_of, None)?);
    Ok(etymon_semantic::compare(&before, &after))
}

fn diff_trees(repo: &Repo, cache: &Cache, comparison: &Comparison<'_>) -> Result<()> {
    let changes = changes_between(repo, cache, Some(comparison.old_tree), comparison.new_tree)?;
    let noise = if comparison.noise {
        noise_files_trees(repo, comparison.old_tree, comparison.new_tree)?
    } else {
        Vec::new()
    };
    if comparison.json {
        let total = changes.len();
        let reported: Vec<Value> = changes
            .iter()
            .take(if comparison.limit == 0 {
                total
            } else {
                comparison.limit
            })
            .map(change_json)
            .collect();
        let mut result = json!({"changes": reported, "truncated": total > reported.len()});
        if comparison.worktree {
            let object = result.as_object_mut().expect("object");
            object.insert("base".to_string(), json!(comparison.old_label));
            object.insert("revision".to_string(), json!(comparison.new_label));
            object.insert("worktree".to_string(), json!(true));
        }
        if comparison.noise {
            let entries: Vec<Value> = noise
                .iter()
                .map(|(path, kind)| json!({"path": path, "kind": kind.as_str()}))
                .collect();
            result
                .as_object_mut()
                .expect("object")
                .insert("noise".to_string(), json!(entries));
        }
        json::emit(&json::value("semantic-diff", result))?;
        return Ok(());
    }
    for change in changes.iter().take(if comparison.limit == 0 {
        usize::MAX
    } else {
        comparison.limit
    }) {
        match change {
            Change::Moved { symbol, from, to } => {
                println!("{:<9} {:<24} {from} → {to}", "moved", label(symbol));
            }
            Change::Renamed {
                symbol, from, to, ..
            } => {
                println!("{:<9} {:<24} {from} → {to}", "renamed", label(symbol));
            }
            Change::Shifted {
                symbol,
                from_path,
                from_name,
                to_path,
                similarity,
                signature_changed,
                from_signature,
            } => {
                let percent = (similarity * 100.0).round() as u32;
                if from_path == to_path {
                    println!(
                        "{:<9} {:<24} {to_path} (was {from_name}) ({percent}% similar)",
                        "renamed",
                        label(symbol)
                    );
                } else {
                    println!(
                        "{:<9} {:<24} {from_path} → {to_path} ({percent}% similar)",
                        "moved",
                        label(symbol)
                    );
                }
                if *signature_changed {
                    println!(
                        "          (signature) {from_signature} → {}",
                        symbol.signature
                    );
                }
            }
            Change::Modified {
                symbol,
                path,
                signature_changed,
                from_signature,
            } => {
                if *signature_changed {
                    println!(
                        "{:<18} {:<24} {path}",
                        "modified (signature)",
                        label(symbol)
                    );
                    println!(
                        "          (signature) {from_signature} → {}",
                        symbol.signature
                    );
                } else {
                    println!("{:<9} {:<24} {path}", "modified", label(symbol));
                }
            }
            Change::Added { symbol, path } => {
                println!("{:<9} {:<24} {path}", "added", label(symbol));
            }
            Change::Removed { symbol, path } => {
                println!("{:<9} {:<24} {path}", "removed", label(symbol));
            }
        }
    }
    if !noise.is_empty() {
        if !changes.is_empty() {
            println!();
        }
        for (path, kind) in &noise {
            println!("{:<9} {:<24} {path}", "noise", kind.as_str());
        }
    }
    Ok(())
}

/// The tree pair a `--worktree` comparison reads.
pub(crate) fn worktree_trees(repo: &Repo, base: Option<&str>) -> Result<(Oid, Oid, Oid)> {
    if let Some(mut workspace) = Workspace::find(&std::env::current_dir()?)? {
        if base.is_some() {
            bail!(
                "--base is not supported inside a workspace; the overlay is relative to its own base"
            );
        }
        // The overlay is written by a commit; a read has to refresh it first, or
        // an edit made since the last commit would be invisible. Use the daemon's
        // watcher when it has one, and fall back to a full scan otherwise.
        let watching = remote::watching(Some(workspace.root()));
        let dirty = match (watching, workspace.watcher()) {
            (Some((started, _)), Some((known, version))) if started == known => {
                remote::dirty(version, Some(workspace.root())).filter(|(at, _, _)| *at == started)
            }
            _ => None,
        };
        let _ = match dirty {
            Some((started, version, paths)) => {
                workspace.prepare_watching(Some(&paths), Some((started, version)))?
            }
            None => workspace.prepare_watching(None, watching)?,
        };
        let base_commit = workspace.base();
        let base_tree = if base_commit == Oid::ZERO {
            fold(None, &PathChanges::new(), repo.objects())?
        } else {
            tree_of(repo, base_commit)?
        };
        let tree = fold(Some(base_tree), &workspace.changes(), repo.objects())?;
        return Ok((base_commit, base_tree, tree));
    }

    let base_commit = match base {
        Some(raw) => resolve(repo, raw)?,
        None => resolve(repo, "HEAD")?,
    };
    let base_tree = tree_of(repo, base_commit)?;
    let index = repo.index_path();
    let now = now_seconds();
    let all = Stats::read(&index);
    let known = all.trusted_before(now);
    let (changes, _) = diff_reusing_with(
        repo.root(),
        Some(base_tree),
        repo.objects(),
        &known,
        &repo.ignore()?,
    )?;
    let tree = fold(Some(base_tree), &changes, repo.objects())?;
    Ok((base_commit, base_tree, tree))
}

/// The changed files whose only difference is layout, comments or order.
fn noise_files_trees(repo: &Repo, old_tree: Oid, new_tree: Oid) -> Result<Vec<(String, Noise)>> {
    let before = flatten_tree_oid(repo, old_tree)?;
    let after = flatten_tree_oid(repo, new_tree)?;
    let mut out = Vec::new();
    for (path, blob) in &before {
        let Some(new_blob) = after.get(path) else {
            continue;
        };
        if new_blob == blob {
            continue;
        }
        let path = String::from_utf8_lossy(path).into_owned();
        if for_path(Path::new(&path)).is_none() {
            continue;
        }
        let old_source = repo.objects().read_blob(*blob)?;
        let new_source = repo.objects().read_blob(*new_blob)?;
        if let Some(kind) =
            etymon_semantic::noise::classify(Path::new(&path), &old_source, &new_source)
        {
            out.push((path, kind));
        }
    }
    Ok(out)
}

fn flatten_tree_oid(repo: &Repo, tree: Oid) -> Result<BTreeMap<Vec<u8>, Oid>> {
    let trees = tree_cache_for(repo)?;
    Ok(trees
        .flatten(tree, repo.objects())?
        .into_iter()
        .map(|(path, (blob, _))| (path, blob))
        .collect())
}

fn change_json(change: &Change) -> Value {
    match change {
        Change::Moved { symbol, from, to } => json!({
            "kind": "moved",
            "symbol": symbol.name,
            "symbol_kind": symbol.kind.as_str(),
            "from": from,
            "to": to,
        }),
        Change::Renamed {
            symbol,
            path,
            from,
            to,
        } => json!({
            "kind": "renamed",
            "symbol": symbol.name,
            "symbol_kind": symbol.kind.as_str(),
            "path": path,
            "from": from,
            "to": to,
        }),
        Change::Shifted {
            symbol,
            from_path,
            from_name,
            to_path,
            similarity,
            signature_changed,
            from_signature,
        } => json!({
            "kind": "shifted",
            "symbol": symbol.name,
            "symbol_kind": symbol.kind.as_str(),
            "from_path": from_path,
            "from_name": from_name,
            "to_path": to_path,
            "similarity": similarity,
            "signature_changed": signature_changed,
            "from_signature": from_signature,
            "to_signature": symbol.signature,
        }),
        Change::Modified {
            symbol,
            path,
            signature_changed,
            from_signature,
        } => json!({
            "kind": "modified",
            "symbol": symbol.name,
            "symbol_kind": symbol.kind.as_str(),
            "path": path,
            "signature_changed": signature_changed,
            "from_signature": from_signature,
            "to_signature": symbol.signature,
        }),
        Change::Added { symbol, path } => json!({
            "kind": "added",
            "symbol": symbol.name,
            "symbol_kind": symbol.kind.as_str(),
            "path": path,
        }),
        Change::Removed { symbol, path } => json!({
            "kind": "removed",
            "symbol": symbol.name,
            "symbol_kind": symbol.kind.as_str(),
            "path": path,
        }),
    }
}

/// Lists the symbols that call a name.
pub fn callers(name: &str, rev: &str, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let cache = cache_for(&repo)?;
    let commit = resolve(&repo, rev)?;
    let files = collect(&repo, &cache, commit)?;
    let tests = collect_tests(&repo, &cache, commit)?;
    let edges = graph(&files, &tests);

    let mut seen = BTreeSet::new();
    let mut callers = Vec::new();
    for edge in &edges {
        if is_named(&edge.to, name) && seen.insert((edge.from.clone(), edge.from_path.clone())) {
            if json_output {
                callers.push(json!({
                    "symbol": edge.from,
                    "path": edge.from_path,
                    "line": edge.line,
                }));
            } else {
                println!("{:<28} {}:{}", edge.from, edge.from_path, edge.line);
            }
        }
    }
    if json_output {
        json::emit(&json::value("callers", json!({"callers": callers})))?;
    }
    Ok(())
}

/// Lists every symbol a change to a name could reach, nearest first.
pub fn impact(name: &str, rev: &str, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let files = collect(&repo, &cache_for(&repo)?, resolve(&repo, rev)?)?;
    let tests = collect_tests(&repo, &cache_for(&repo)?, resolve(&repo, rev)?)?;
    let edges = graph(&files, &tests);

    let mut frontier: BTreeSet<(String, String)> = files
        .iter()
        .flat_map(|(path, _, extract)| {
            extract
                .symbols
                .iter()
                .map(|symbol| (path.clone(), symbol.name.clone()))
        })
        .filter(|(_, symbol)| is_named(symbol, name))
        .collect();

    let mut reached = BTreeSet::new();
    let mut impacted = Vec::new();
    while !frontier.is_empty() {
        let mut next = BTreeSet::new();
        for edge in &edges {
            let target = (edge.to_path.clone(), edge.to.clone());
            if !frontier.contains(&target) {
                continue;
            }
            let caller = (edge.from_path.clone(), edge.from.clone());
            if reached.insert(caller.clone()) {
                if json_output {
                    impacted.push(json!({
                        "symbol": caller.1,
                        "path": caller.0,
                        "line": edge.line,
                    }));
                } else {
                    println!("{:<28} {}:{}", caller.1, caller.0, edge.line);
                }
                next.insert(caller);
            }
        }
        frontier = next;
    }
    if json_output {
        json::emit(&json::value("impact", json!({"impact": impacted})))?;
    }
    Ok(())
}

/// Lists the test files a change between two revisions reaches.
///
/// The traversal starts at every symbol the semantic diff changed and walks the
/// reverse call graph, including `Test` edges. A test is reported once, with the
/// symbols that made it relevant. Only test files that still exist in the newer
/// revision are reported: a deleted test is not a test to run.
struct Labels {
    base: String,
    revision: String,
    worktree: bool,
}

pub fn affected_tests(old: &str, new: &str, breaking: bool, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let cache = cache_for(&repo)?;
    let old_commit = resolve(&repo, old)?;
    let new_commit = resolve(&repo, new)?;
    let labels = Labels {
        base: old_commit.to_hex(),
        revision: new_commit.to_hex(),
        worktree: false,
    };
    affected_trees(
        &repo,
        &cache,
        tree_of(&repo, old_commit)?,
        tree_of(&repo, new_commit)?,
        &labels,
        breaking,
        json_output,
    )
}

/// Lists the tests an uncommitted change reaches.
pub fn affected_tests_worktree(
    base: Option<&str>,
    breaking: bool,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let cache = cache_for(&repo)?;
    let (base_commit, base_tree, tree) = worktree_trees(&repo, base)?;
    let labels = Labels {
        base: base_commit.to_hex(),
        revision: "worktree".to_string(),
        worktree: true,
    };
    affected_trees(
        &repo,
        &cache,
        base_tree,
        tree,
        &labels,
        breaking,
        json_output,
    )
}

fn affected_trees(
    repo: &Repo,
    cache: &Cache,
    old_tree: Oid,
    new_tree: Oid,
    labels: &Labels,
    breaking: bool,
    json_output: bool,
) -> Result<()> {
    let old_files = collect_files_tree(repo, cache, old_tree, module_of, None)?;
    let old_tests = collect_files_tree(repo, cache, old_tree, test_module_of, None)?;
    let new_files = collect_files_tree(repo, cache, new_tree, module_of, None)?;
    let new_tests = collect_files_tree(repo, cache, new_tree, test_module_of, None)?;

    let before = symbols_of_all(&old_files, &old_tests);
    let after = symbols_of_all(&new_files, &new_tests);
    let changes = etymon_semantic::compare(&before, &after);

    let name = repo
        .root()
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("repository");
    let old_map = Graph::build(name, &old_files, &old_tests);
    let new_map = Graph::build(name, &new_files, &new_tests);
    let old_index = symbol_index(&old_map);
    let new_index = symbol_index(&new_map);
    let old_reverse = reverse_calls(&old_map);
    let new_reverse = reverse_calls(&new_map);
    let existing_tests: BTreeSet<String> =
        new_tests.iter().map(|(path, _, _)| path.clone()).collect();

    let considered: Vec<&Change> = changes
        .iter()
        .filter(|change| !breaking || is_breaking(change))
        .collect();

    let mut selected: BTreeMap<(String, String), bool> = BTreeMap::new();
    for change in &considered {
        let (symbol, path, _, _, removed) = change_target(change);
        selected.insert((path, symbol.name.clone()), removed);
    }

    let mut tests: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for ((path, symbol), removed) in selected {
        let (graph, index, reverse) = if removed {
            (&old_map, &old_index, &old_reverse)
        } else {
            (&new_map, &new_index, &new_reverse)
        };
        let Some(&target) = index.get(&(path.clone(), symbol.clone())) else {
            continue;
        };
        if is_test_path(&path) && existing_tests.contains(&path) {
            tests
                .entry(path.clone())
                .or_default()
                .insert(symbol.clone());
        }

        let mut stack = vec![target];
        let mut seen = HashSet::from([target]);
        while let Some(current) = stack.pop() {
            let Some(callers) = reverse.get(&current) else {
                continue;
            };
            for &caller in callers {
                if !seen.insert(caller) {
                    continue;
                }
                let Some(node) = graph.node(caller) else {
                    continue;
                };
                let Some(caller_path) = node.path.clone() else {
                    continue;
                };
                if is_test_path(&caller_path) && existing_tests.contains(&caller_path) {
                    tests
                        .entry(caller_path.clone())
                        .or_default()
                        .insert(node.name.clone());
                }
                stack.push(caller);
            }
        }
    }

    if json_output {
        let entries: Vec<Value> = tests
            .iter()
            .map(|(path, symbols)| {
                json!({
                    "path": path,
                    "symbols": symbols.iter().collect::<Vec<_>>(),
                })
            })
            .collect();
        json::emit(&json::value(
            "affected-tests",
            json!({
                "base": labels.base,
                "revision": labels.revision,
                "worktree": labels.worktree,
                "changes": considered.len(),
                "breaking": breaking,
                "tests": entries,
            }),
        ))?;
        return Ok(());
    }

    println!("base {}", labels.base);
    println!("revision {}", labels.revision);
    let label = if breaking {
        "breaking change(s)"
    } else {
        "changed symbol(s)"
    };
    println!("{} {label}, {} test file(s)", considered.len(), tests.len());
    for (path, symbols) in &tests {
        println!(
            "{path}  {}",
            symbols
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(())
}

fn reverse_calls(graph: &Graph) -> HashMap<NodeId, Vec<NodeId>> {
    let mut reverse: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    for edge in graph.edges() {
        if matches!(edge.kind, EdgeKind::Call | EdgeKind::Test)
            && edge.confidence == Some(Confidence::Resolved)
        {
            reverse.entry(edge.to).or_default().push(edge.from);
        }
    }
    reverse
}

fn is_test_path(path: &str) -> bool {
    path.strip_prefix("./")
        .unwrap_or(path)
        .starts_with("tests/")
}

/// The file that declares a symbol at a revision.
///
/// Used by `claim take --symbol`: the caller knows the symbol, the claim layer
/// knows only paths, and an ambiguous name must be refused rather than guessed.
pub(crate) fn file_of_symbol(name: &str, rev: &str, path: Option<&str>) -> Result<String> {
    let repo = crate::discover()?;
    let cache = cache_for(&repo)?;
    let commit = resolve(&repo, rev)?;
    let symbols = symbols_at(&repo, &cache, commit)?;
    let mut found: Vec<(&str, &etymon_semantic::Symbol)> = symbols
        .iter()
        .flat_map(|(path, list)| list.iter().map(move |symbol| (path.as_str(), symbol)))
        .filter(|(_, symbol)| is_named(&symbol.name, name))
        .collect();
    if let Some(path) = path {
        found.retain(|(candidate, _)| *candidate == path);
    }
    match found.as_slice() {
        [] => bail!("no symbol {name} in {rev}"),
        [(path, _)] => Ok((*path).to_string()),
        many => {
            let places: Vec<String> = many
                .iter()
                .map(|(path, symbol)| format!("{path} ({})", symbol.name))
                .collect();
            bail!(
                "{name} is declared more than once ({}); pass --path",
                places.join(", ")
            )
        }
    }
}

/// Whether a qualified name answers to a name typed by hand.
pub(crate) fn is_named(qualified: &str, name: &str) -> bool {
    qualified == name || qualified.ends_with(&format!("::{name}"))
}

fn label(symbol: &etymon_semantic::Symbol) -> String {
    format!("{} {}", symbol.kind.as_str(), symbol.name)
}

pub(crate) fn cache_for(repo: &Repo) -> Result<Cache> {
    Ok(Cache::open_with_artifacts(
        Repo::metadata_dir(repo.root()).join("semantic"),
        Some(repo.artifacts_dir()),
    )?)
}

pub(crate) fn tree_cache_for(repo: &Repo) -> Result<TreeCache> {
    Ok(TreeCache::open_with_artifacts(
        Repo::metadata_dir(repo.root()).join("trees-v1"),
        Some(repo.artifacts_dir()),
    )?)
}

/// Extracts every supported file of a commit, through the cache.
pub(crate) fn collect(
    repo: &Repo,
    cache: &Cache,
    commit: Oid,
) -> Result<Vec<(String, String, Extract)>> {
    collect_files(repo, cache, commit, module_of, None)
}

fn collect_where(
    repo: &Repo,
    cache: &Cache,
    commit: Oid,
    module_of: fn(&str) -> Option<String>,
) -> Result<Vec<(String, String, Extract)>> {
    collect_files(repo, cache, commit, module_of, None)
}

/// The files of a commit, or only those named.
///
/// Reading a whole repository to answer a question about two files is the cost this
/// avoids; the cache makes it affordable, not free.
fn collect_files(
    repo: &Repo,
    cache: &Cache,
    commit: Oid,
    module_of: fn(&str) -> Option<String>,
    only: Option<&BTreeSet<Vec<u8>>>,
) -> Result<Vec<(String, String, Extract)>> {
    let tree = tree_of(repo, commit)?;
    collect_files_tree(repo, cache, tree, module_of, only)
}

/// The files of one tree, or only those named.
fn collect_files_tree(
    repo: &Repo,
    cache: &Cache,
    tree: Oid,
    module_of: fn(&str) -> Option<String>,
    only: Option<&BTreeSet<Vec<u8>>>,
) -> Result<Vec<(String, String, Extract)>> {
    let mut files = Vec::new();
    let trees = tree_cache_for(repo)?;

    for (path, (blob, _)) in trees.flatten(tree, repo.objects())? {
        if let Some(only) = only
            && !only.contains(&path)
        {
            continue;
        }
        let path = String::from_utf8_lossy(&path).into_owned();
        let Some(extractor) = for_path(Path::new(&path)) else {
            continue;
        };
        let Some(module) = module_of(&path) else {
            continue;
        };

        let extract = match cache.get(blob, extractor.language(), extractor.version()) {
            Some(extract) => extract,
            None => {
                let source = repo.objects().read_blob(blob)?;
                // A file that does not parse is a file, not an error.
                let Ok(extract) = extractor.extract(&source) else {
                    continue;
                };
                cache.put(blob, extractor.version(), &extract)?;
                extract
            }
        };

        files.push((path, module, extract));
    }

    Ok(files)
}

/// The symbols of a revision, through the cache.
pub(crate) fn symbols_at(repo: &Repo, cache: &Cache, commit: Oid) -> Result<Symbols> {
    Ok(symbols_of(&collect(repo, cache, commit)?))
}

/// The symbols of a tree, including test files.
pub(crate) fn symbols_at_tree(repo: &Repo, cache: &Cache, tree: Oid) -> Result<Symbols> {
    Ok(symbols_of(&collect_files_tree(
        repo, cache, tree, any_module, None,
    )?))
}

/// The symbols of the named files in one tree, including test files.
pub(crate) fn extract_paths(
    repo: &Repo,
    cache: &Cache,
    tree: Oid,
    paths: &BTreeSet<Vec<u8>>,
) -> Result<Symbols> {
    Ok(symbols_of(&collect_files_tree(
        repo,
        cache,
        tree,
        any_module,
        Some(paths),
    )?))
}

fn any_module(path: &str) -> Option<String> {
    Some(path.to_string())
}

fn symbols_of(files: &[(String, String, Extract)]) -> Symbols {
    symbols_of_all(files, &[])
}

fn symbols_of_all(
    files: &[(String, String, Extract)],
    tests: &[(String, String, Extract)],
) -> Symbols {
    let mut symbols = Symbols::new();
    for (path, _, extract) in files.iter().chain(tests) {
        symbols
            .entry(path.clone())
            .or_default()
            .extend(extract.symbols.iter().cloned());
    }
    symbols
}

/// Joins the per-file extracts into the call edges the review screen uses.
///
/// The map also holds imports and containment edges; those answer navigation
/// questions, not "who calls this", so they are left out here. Candidate calls
/// are not calls yet; the review screen only follows resolved targets.
pub(crate) fn graph(
    files: &[(String, String, Extract)],
    tests: &[(String, String, Extract)],
) -> Vec<Edge> {
    let map = Graph::build("repository", files, tests);
    map.edges()
        .iter()
        .filter(|edge| {
            matches!(edge.kind, EdgeKind::Call | EdgeKind::Test)
                && edge.confidence == Some(Confidence::Resolved)
        })
        .filter_map(|edge| {
            let from = map.node(edge.from)?;
            let to = map.node(edge.to)?;
            Some(Edge {
                from_path: from.path.clone()?,
                from: from.name.clone(),
                to_path: to.path.clone()?,
                to: to.name.clone(),
                line: edge.line?,
                kind: edge.kind,
            })
        })
        .collect()
}

const HTML: &str = include_str!("map.html");

fn write_html(path: &Path, document: &Value) -> Result<()> {
    let data = serde_json::to_string(document)?.replace("</", "<\\/");
    let html = HTML.replacen("__GRAPH__", &data, 1);
    std::fs::write(path, html).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// The module a file stands for, or nothing when it is not part of the crate.
/// Test files, which belong to crates of their own.
///
/// Their symbols are not the library's, so they are not part of the symbol index;
/// their calls into the library are, because a reviewer wants to know which tests a
/// change reaches.
pub(crate) fn collect_tests(
    repo: &Repo,
    cache: &Cache,
    commit: Oid,
) -> Result<Vec<(String, String, Extract)>> {
    collect_where(repo, cache, commit, test_module_of)
}

fn test_module_of(path: &str) -> Option<String> {
    let path = path.strip_prefix("./").unwrap_or(path);
    let rest = path.strip_prefix("tests/")?;
    let rest = rest.rsplit_once('.').map_or(rest, |(stem, _)| stem);
    let mut parts: Vec<&str> = rest.split('/').collect();
    let stem = parts.pop()?;
    if !matches!(stem, "lib" | "main" | "mod" | "__init__" | "index") {
        parts.push(stem);
    }
    Some(if parts.is_empty() {
        "test".to_string()
    } else {
        format!("test::{}", parts.join("::"))
    })
}

fn module_of(path: &str) -> Option<String> {
    let path = path.strip_prefix("./").unwrap_or(path);
    for excluded in ["tests/", "examples/", "benches/", "src/bin/"] {
        if path.starts_with(excluded) {
            return None;
        }
    }
    for_path(Path::new(path))?;
    let path = strip_source_root(path);

    let (stem, extension) = path
        .rsplit_once('.')
        .map_or((path, ""), |(stem, extension)| (stem, extension));
    let mut segments: Vec<&str> = stem.split('/').collect();
    let stem = segments.pop()?;

    let mut parts: Vec<String> = segments
        .into_iter()
        .filter(|part| !part.is_empty() && *part != "src")
        .map(str::to_string)
        .collect();

    // A Go file belongs to its directory's package and a Java file to its
    // package, so the file stem is not a module segment for them.
    if !matches!(extension, "go" | "java")
        && !matches!(stem, "lib" | "main" | "mod" | "__init__" | "index")
    {
        parts.push(stem.to_string());
    }

    Some(if parts.is_empty() {
        "crate".to_string()
    } else {
        format!("crate::{}", parts.join("::"))
    })
}

/// Drops the build-tool directory that precedes a JVM package path.
fn strip_source_root(path: &str) -> &str {
    const ROOTS: [&str; 8] = [
        "src/main/java/",
        "src/test/java/",
        "src/main/kotlin/",
        "src/test/kotlin/",
        "src/main/scala/",
        "src/test/scala/",
        "src/main/groovy/",
        "src/test/groovy/",
    ];
    ROOTS
        .iter()
        .find_map(|root| path.strip_prefix(root))
        .unwrap_or(path)
}

/// Resolves a branch, a tag or an object identifier.
pub(crate) fn resolve(repo: &Repo, raw: &str) -> Result<Oid> {
    let (base, ops) = split_revision(raw)?;
    let mut oid = resolve_base(repo, base, raw)?;
    for op in ops {
        oid = match op {
            RevisionOp::FirstParent(0) | RevisionOp::Parent(0) => oid,
            RevisionOp::FirstParent(count) => {
                let mut current = oid;
                for _ in 0..count {
                    current = parent_of(repo, current, 1, raw)?;
                }
                current
            }
            RevisionOp::Parent(index) => parent_of(repo, oid, index, raw)?,
        };
    }
    Ok(oid)
}

/// One step of a Git-style revision expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RevisionOp {
    /// `~N`: the Nth first-parent ancestor.
    FirstParent(usize),
    /// `^N`: the Nth parent; `^0` is the commit itself.
    Parent(usize),
}

/// Splits `HEAD~2^2` into `HEAD` and the operations that follow it.
fn split_revision(raw: &str) -> Result<(&str, Vec<RevisionOp>)> {
    let Some(first) = raw.find(['~', '^']) else {
        return Ok((raw, Vec::new()));
    };
    let base = &raw[..first];
    if base.is_empty() {
        bail!("revision {raw} has no base");
    }
    let mut ops = Vec::new();
    let bytes = raw.as_bytes();
    let mut index = first;
    while index < bytes.len() {
        let marker = bytes[index];
        if marker != b'~' && marker != b'^' {
            bail!("invalid revision {raw}");
        }
        index += 1;
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let count = if start == index {
            1
        } else {
            raw[start..index]
                .parse::<usize>()
                .with_context(|| format!("invalid revision {raw}"))?
        };
        ops.push(if marker == b'~' {
            RevisionOp::FirstParent(count)
        } else {
            RevisionOp::Parent(count)
        });
    }
    Ok((base, ops))
}

fn resolve_base(repo: &Repo, base: &str, raw: &str) -> Result<Oid> {
    let log = Log::open(repo.log_dir())?;
    if base == "HEAD" {
        return Head::read_or_default(&repo.head_path())?
            .resolve(&log)
            .ok_or_else(|| anyhow::anyhow!("HEAD does not point at a commit"));
    }
    for name in [
        base.to_string(),
        format!("refs/heads/{base}"),
        format!("refs/tags/{base}"),
        format!("refs/remotes/{base}"),
    ] {
        if let Some(oid) = log.state().refs.get(&name) {
            return Ok(*oid);
        }
    }
    parse_oid(base).map_err(|_| anyhow::anyhow!("unknown revision {raw}"))
}

fn parent_of(repo: &Repo, oid: Oid, index: usize, raw: &str) -> Result<Oid> {
    let Object::Commit(commit) = repo.read_object(oid)? else {
        bail!("{oid} is not a commit");
    };
    commit
        .parents
        .get(index.saturating_sub(1))
        .copied()
        .ok_or_else(|| anyhow::anyhow!("revision {raw} goes past the root"))
}

/// Opens a change in a terminal, on the impact screen by default.
///
/// With no revision given, it opens the queue: every branch holding commits that
/// `main` does not have, oldest first.
pub fn review(
    old: Option<&str>,
    new: Option<&str>,
    once: bool,
    view: Option<&str>,
    json_output: bool,
) -> Result<()> {
    if json_output && !once {
        bail!("--json requires --once for review");
    }
    let repo = discover()?;
    let cache = cache_for(&repo)?;
    let mut queue = waiting(&repo, &cache)?;

    let mut focus: Option<String> = None;
    let mut chosen = view;
    let (mut from, mut to) = match (old, new) {
        (Some(old), Some(new)) => (old.to_string(), new.to_string()),
        (Some(old), None) => (old.to_string(), "HEAD".to_string()),
        (None, _) => match queue.first() {
            Some(candidate) => (candidate.from.clone(), candidate.to.clone()),
            None => bail!("nothing is waiting to be read"),
        },
    };

    if old.is_none() && new.is_none() && chosen.is_none() {
        // A merge that stopped is what a reviewer has to look at first, so the
        // screen opens on the file that stopped it rather than on the branch.
        if let Some(block) = queue.first().and_then(|first| first.blocks.first()) {
            chosen = Some("changes");
            focus = Some(block.path.clone());
        }
    }

    loop {
        let mut app = screen(&repo, &cache, &from, &to, &queue, chosen)?;
        if let Some(path) = focus.take() {
            app.focus(&path);
        }

        if once || !std::io::stdout().is_terminal() {
            // A fixed size keeps the output of `--once` the same everywhere.
            let (width, height) = if once { (100, 24) } else { terminal_size() };
            let frame = render_once(&app, width, height);
            if json_output {
                json::emit(&json::value(
                    "review",
                    json!({"from": from, "to": to, "view": chosen, "frame": frame}),
                ))?;
            } else {
                print!("{frame}");
            }
            return Ok(());
        }

        match run(app)? {
            Outcome::Quit => return Ok(()),
            Outcome::Open {
                from: next,
                to: previous,
            } => {
                // A blocked change opens on the file that stopped it, not on the
                // branch: the question is what disagrees, not what changed.
                let blocked = queue
                    .iter()
                    .find(|candidate| candidate.to == previous)
                    .and_then(|candidate| candidate.blocks.first())
                    .map(|block| block.path.clone());
                if blocked.is_some() {
                    chosen = Some("changes");
                }
                focus = blocked;
                from = next;
                to = previous;
            }
            Outcome::Ready { branch, ready } => {
                crate::history::approve(&branch, !ready, false)?;
                queue = waiting(&repo, &cache)?;
            }
        }
    }
}

/// Builds the screen for one comparison.
fn screen(
    repo: &Repo,
    cache: &Cache,
    old: &str,
    new: &str,
    queue: &[Candidate],
    view: Option<&str>,
) -> Result<App> {
    let old_oid = resolve(repo, old)?;
    let new_oid = resolve(repo, new)?;

    let before = symbols_of(&collect(repo, cache, old_oid)?);
    let after_files = collect(repo, cache, new_oid)?;
    let after = symbols_of(&after_files);

    let tests = collect_tests(repo, cache, new_oid)?;
    let mut callers: HashMap<String, Vec<Caller>> = HashMap::new();
    let mut calls: Vec<Call> = Vec::new();
    for edge in graph(&after_files, &tests) {
        callers.entry(edge.to.clone()).or_default().push(Caller {
            from: edge.from.clone(),
            path: edge.from_path.clone(),
            line: edge.line,
        });
        calls.push(Call {
            from: edge.from,
            from_path: edge.from_path,
            to: edge.to,
            to_path: edge.to_path,
            line: edge.line,
        });
    }
    for found in callers.values_mut() {
        found.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
        found.dedup_by(|a, b| a.from == b.from && a.path == b.path);
    }

    let changes = etymon_semantic::compare(&before, &after);

    let mut paths: BTreeSet<String> = BTreeSet::new();
    for change in &changes {
        for (path, _) in ends(change) {
            if !path.is_empty() {
                paths.insert(path.to_string());
            }
        }
    }
    let old_sources = sources(repo, old_oid, &paths)?;
    let new_sources = sources(repo, new_oid, &paths)?;
    let bodies = bodies(&before, &after, &old_sources, &new_sources, &changes);

    let mut app = App::new(changes, callers, bodies)
        .with_calls(&calls)
        .with_queue(queue.to_vec());

    if let Some(view) = view {
        let view = match view {
            "impact" => View::Impact,
            "changes" => View::Changes,
            "queue" => View::Queue,
            other => bail!("unknown view {other}"),
        };
        app.show(view);
    }

    Ok(app)
}

/// The branches holding commits that `main` does not have, oldest first, each with
/// the other branches that touch the same symbols.
///
/// Two branches only need comparing when they changed a file in common, so the trees
/// are compared first — cheap — and the symbols are read only for the pairs that get
/// through.
fn waiting(repo: &Repo, cache: &Cache) -> Result<Vec<Candidate>> {
    let log = Log::open(repo.log_dir())?;
    let state = log.state();
    let Some(main) = state.refs.get(MAIN).copied() else {
        return Ok(Vec::new());
    };

    let ready = repo.read_ready()?;
    let mut pending: Vec<Pending> = Vec::new();
    for (name, tip) in &state.refs {
        let Some(branch) = name.strip_prefix("refs/heads/") else {
            continue;
        };
        if *tip == main {
            continue;
        }
        let Some(base) = merge_base(repo, main, *tip)? else {
            continue;
        };
        if base == *tip {
            // Everything on this branch is already in main.
            continue;
        }
        pending.push(Pending {
            time: commit_time(repo, *tip)?,
            candidate: Candidate {
                label: branch.to_string(),
                from: main.to_hex(),
                to: tip.to_hex(),
                commits: count_between(repo, base, *tip)?,
                approved: ready
                    .iter()
                    .any(|entry| entry.branch == *branch && entry.commit == *tip),
                blocks: Vec::new(),
                overlaps: Vec::new(),
                owners: Vec::new(),
            },
            base,
            tip: *tip,
            paths: Vec::new(),
        });
    }

    pending.sort_by(|a, b| (a.time, &a.candidate.label).cmp(&(b.time, &b.candidate.label)));

    // A branch a merge stopped on says where, worked out the same way the merge
    // would: the screen never repeats the reason, it asks the merge again.
    for item in &mut pending {
        // Only an entry naming this tip: a branch that moved is not blocked any
        // more, it is waiting to be read again.
        let Some(entry) = ready
            .iter()
            .find(|entry| entry.branch == item.candidate.label && entry.commit == item.tip)
        else {
            continue;
        };
        if !entry.blocked {
            continue;
        }
        item.candidate.blocks = crate::history::blockers(repo, main, item.tip)?
            .iter()
            .map(|block| etymon_review::Block {
                path: String::from_utf8_lossy(&block.path).into_owned(),
                said: block.said(),
            })
            .collect();
    }

    let mut trees: HashMap<Oid, BTreeMap<Vec<u8>, Oid>> = HashMap::new();
    for item in &mut pending {
        item.paths = changed_paths(repo, item.base, item.tip, &mut trees)?;
    }

    // The policy a reviewer would meet, worked out by the same evaluator the
    // merge uses, with the approval this exact commit already carries.
    for item in &mut pending {
        let approvers = ready
            .iter()
            .filter(|entry| entry.commit == item.tip)
            .filter_map(|entry| entry.approver.clone())
            .collect::<Vec<String>>();
        let authors = crate::history::authors_of(repo, item.base, item.tip)?;
        let actor = crate::actor();
        let found = crate::owners::evaluate_trees(
            repo,
            Some(tree_of(repo, item.base)?),
            tree_of(repo, item.tip)?,
            &crate::owners::Subjects {
                actor: &actor,
                approvers: &approvers,
                authors: &authors,
            },
        )?;
        let mut rules: Vec<String> = Vec::new();
        for violation in found {
            if !rules.contains(&violation.rule) {
                rules.push(violation.rule);
            }
        }
        item.candidate.owners = rules;
    }

    let mut pairs: Vec<(usize, usize, Oid)> = Vec::new();
    for i in 0..pending.len() {
        for j in (i + 1)..pending.len() {
            if pending[i]
                .paths
                .iter()
                .any(|path| pending[j].paths.binary_search(path).is_ok())
                && let Some(base) = merge_base(repo, pending[i].tip, pending[j].tip)?
            {
                pairs.push((i, j, base));
            }
        }
    }

    // Only the files some branch changed can hold a symbol two branches disagree
    // about, and every side of every comparison is read through the same set, so a
    // symbol cannot look added on one side and missing on the other because of the
    // filter. A symbol moved out of a file nobody touched is out of reach of this
    // screen; `etymon conflicts` remains the exact answer.
    let touched: BTreeSet<Vec<u8>> = pending
        .iter()
        .flat_map(|item| item.paths.iter().cloned())
        .collect();

    let mut symbols: HashMap<Oid, Symbols> = HashMap::new();
    for (i, j, base) in &pairs {
        for commit in [pending[*i].tip, pending[*j].tip, *base] {
            if let std::collections::hash_map::Entry::Vacant(slot) = symbols.entry(commit) {
                let mut files = collect_files(repo, cache, commit, module_of, Some(&touched))?;
                files.extend(collect_files(
                    repo,
                    cache,
                    commit,
                    test_module_of,
                    Some(&touched),
                )?);
                slot.insert(symbols_of(&files));
            }
        }
    }

    for (i, j, base) in pairs {
        let (Some(base), Some(ours), Some(theirs)) = (
            symbols.get(&base),
            symbols.get(&pending[i].tip),
            symbols.get(&pending[j].tip),
        ) else {
            continue;
        };
        let found = etymon_semantic::conflicts(base, ours, theirs);
        let shared = found
            .iter()
            .filter(|conflict| conflict.verdict != Verdict::Agreed)
            .count();
        let agreed = found.len() - shared;
        if shared == 0 && agreed == 0 {
            continue;
        }
        let structural = found
            .iter()
            .filter(|conflict| conflict.verdict == Verdict::Structural)
            .count();
        let (a, b) = (
            pending[i].candidate.label.clone(),
            pending[j].candidate.label.clone(),
        );
        pending[i].candidate.overlaps.push(Overlap {
            with: b,
            symbols: shared,
            agreed,
            structural,
        });
        pending[j].candidate.overlaps.push(Overlap {
            with: a,
            symbols: shared,
            agreed,
            structural,
        });
    }

    Ok(pending.into_iter().map(|item| item.candidate).collect())
}

/// A branch waiting to be read, and what it took to say so.
struct Pending {
    time: i64,
    candidate: Candidate,
    /// Common ancestor with `main`.
    base: Oid,
    tip: Oid,
    /// Files it changed against that ancestor.
    paths: Vec<Vec<u8>>,
}

/// The files whose content differs between two commits.
fn changed_paths(
    repo: &Repo,
    base: Oid,
    tip: Oid,
    memo: &mut HashMap<Oid, BTreeMap<Vec<u8>, Oid>>,
) -> Result<Vec<Vec<u8>>> {
    let before_tree = tree_of(repo, base)?;
    let after_tree = tree_of(repo, tip)?;
    changed_paths_between(repo, before_tree, after_tree, memo)
}

pub(crate) fn changed_paths_between(
    repo: &Repo,
    before_tree: Oid,
    after_tree: Oid,
    memo: &mut HashMap<Oid, BTreeMap<Vec<u8>, Oid>>,
) -> Result<Vec<Vec<u8>>> {
    for tree in [before_tree, after_tree] {
        if memo.contains_key(&tree) {
            continue;
        }
        let mut map = BTreeMap::new();
        let trees = tree_cache_for(repo)?;
        for (path, (blob, _)) in trees.flatten(tree, repo.objects())? {
            map.insert(path, blob);
        }
        memo.insert(tree, map);
    }

    let (before, after) = (&memo[&before_tree], &memo[&after_tree]);
    let mut paths: Vec<Vec<u8>> = before
        .iter()
        .filter(|(path, blob)| after.get(*path) != Some(blob))
        .map(|(path, _)| path.clone())
        .chain(
            after
                .iter()
                .filter(|(path, _)| !before.contains_key(*path))
                .map(|(path, _)| path.clone()),
        )
        .collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// The tree of a commit.
pub(crate) fn tree_of(repo: &Repo, commit: Oid) -> Result<Oid> {
    match repo.read_object(commit)? {
        Object::Commit(commit) => Ok(commit.tree),
        _ => bail!("{commit} is not a commit"),
    }
}

/// How many commits `tip` has that `base` does not.
fn count_between(repo: &Repo, base: Oid, tip: Oid) -> Result<usize> {
    let mut seen: HashSet<Oid> = HashSet::new();
    let mut stack = vec![tip];
    let mut count = 0;
    while let Some(oid) = stack.pop() {
        if oid == base || !seen.insert(oid) {
            continue;
        }
        let Object::Commit(commit) = repo.read_object(oid)? else {
            continue;
        };
        count += 1;
        stack.extend(commit.parents.iter().copied());
    }
    Ok(count)
}

/// When a commit was made, for ordering the queue.
fn commit_time(repo: &Repo, oid: Oid) -> Result<i64> {
    match repo.read_object(oid)? {
        Object::Commit(commit) => Ok(commit.committer.time),
        _ => Ok(0),
    }
}

/// The file and symbol name at each end of a change.
fn ends(change: &Change) -> [(&str, &str); 2] {
    match change {
        Change::Moved { symbol, from, to } => [
            (from.as_str(), symbol.name.as_str()),
            (to.as_str(), symbol.name.as_str()),
        ],
        Change::Renamed { path, from, to, .. } => {
            [(path.as_str(), from.as_str()), (path.as_str(), to.as_str())]
        }
        Change::Shifted {
            symbol,
            from_path,
            from_name,
            to_path,
            ..
        } => [
            (from_path.as_str(), from_name.as_str()),
            (to_path.as_str(), symbol.name.as_str()),
        ],
        Change::Modified { symbol, path, .. } => [
            (path.as_str(), symbol.name.as_str()),
            (path.as_str(), symbol.name.as_str()),
        ],
        Change::Added { symbol, path } => [("", ""), (path.as_str(), symbol.name.as_str())],
        Change::Removed { symbol, path } => [(path.as_str(), symbol.name.as_str()), ("", "")],
    }
}

/// Reads the sources of the files a comparison touches.
pub(crate) fn sources(
    repo: &Repo,
    commit: Oid,
    paths: &BTreeSet<String>,
) -> Result<HashMap<String, String>> {
    let tree = match repo.read_object(commit)? {
        Object::Commit(commit) => commit.tree,
        _ => bail!("{commit} is not a commit"),
    };

    let mut out = HashMap::new();
    let trees = tree_cache_for(repo)?;
    for (path, (blob, _)) in trees.flatten(tree, repo.objects())? {
        let path = String::from_utf8_lossy(&path).into_owned();
        if paths.contains(&path) {
            let source = repo.objects().read_blob(blob)?;
            out.insert(path, String::from_utf8_lossy(&source).into_owned());
        }
    }
    Ok(out)
}

/// The body of each changed symbol, before and after.
fn bodies(
    before: &Symbols,
    after: &Symbols,
    old_sources: &HashMap<String, String>,
    new_sources: &HashMap<String, String>,
    changes: &[Change],
) -> HashMap<String, Body> {
    let index = |symbols: &Symbols| {
        symbols
            .iter()
            .flat_map(|(path, symbols)| {
                symbols
                    .iter()
                    .map(move |symbol| ((path.clone(), symbol.name.clone()), symbol.clone()))
            })
            .collect::<HashMap<(String, String), Symbol>>()
    };
    let (old_index, new_index) = (index(before), index(after));

    let mut out = HashMap::new();
    for change in changes {
        let [old_end, new_end] = ends(change);
        let old_body = body_of_end(old_end, &old_index, old_sources);
        let new_body = body_of_end(new_end, &new_index, new_sources);

        // A removal has no new end: file the bodies under where it used to live.
        let (path, name) = if new_end.0.is_empty() {
            old_end
        } else {
            new_end
        };
        out.insert(
            key(path, name),
            Body {
                old: old_body,
                new: new_body,
            },
        );
    }
    out
}

fn body_of_end(
    (path, name): (&str, &str),
    index: &HashMap<(String, String), Symbol>,
    sources: &HashMap<String, String>,
) -> Option<String> {
    let symbol = index.get(&(path.to_string(), name.to_string()))?;
    let source = sources.get(path)?;
    Some(body_of(source, symbol))
}

/// Reports what two branches did to the same symbols.
pub fn conflicts(ours: &str, theirs: &str, base: Option<&str>) -> Result<()> {
    let repo = discover()?;
    let cache = cache_for(&repo)?;

    let ours_oid = resolve(&repo, ours)?;
    let theirs_oid = resolve(&repo, theirs)?;
    let base_oid = match base {
        Some(raw) => resolve(&repo, raw)?,
        None => merge_base(&repo, ours_oid, theirs_oid)?
            .ok_or_else(|| anyhow::anyhow!("{ours} and {theirs} share no history; pass --base"))?,
    };

    let base_symbols = symbols_of(&collect(&repo, &cache, base_oid)?);
    let ours_symbols = symbols_of(&collect(&repo, &cache, ours_oid)?);
    let theirs_symbols = symbols_of(&collect(&repo, &cache, theirs_oid)?);

    let found = etymon_semantic::conflicts(&base_symbols, &ours_symbols, &theirs_symbols);
    let (agreed, rest): (Vec<_>, Vec<_>) = found
        .iter()
        .partition(|found| found.verdict == Verdict::Agreed);
    let signatures = found
        .iter()
        .filter(|found| found.verdict == Verdict::Signature)
        .count();
    let (edited, structural): (Vec<_>, Vec<_>) = rest
        .into_iter()
        .partition(|found| found.verdict == Verdict::BothEdited);

    println!("base {base_oid}");
    println!();

    for found in &structural {
        println!("conflict  {}", found.symbol);
        println!("          ours    {}", found.ours);
        println!("          theirs  {}", found.theirs);
        println!();
    }

    for found in &edited {
        println!("both      {}", found.symbol);
        println!("          ours    {}", found.ours);
        println!("          theirs  {}", found.theirs);
        println!();
    }

    for found in &agreed {
        println!("same      {}", found.symbol);
        println!("          both    {}", found.ours);
        println!();
    }

    let signature_note = if signatures > 0 {
        format!(" ({signatures} signature)")
    } else {
        String::new()
    };
    println!(
        "{} conflict{}{}, {} both edited, {} agreed",
        structural.len(),
        if structural.len() == 1 { "" } else { "s" },
        signature_note,
        edited.len(),
        agreed.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{RevisionOp, module_of, split_revision, strip_source_root};

    #[test]
    fn a_jvm_source_root_is_not_part_of_the_module() {
        assert_eq!(
            module_of("src/main/java/com/example/Foo.java").as_deref(),
            Some("crate::com::example")
        );
        assert_eq!(
            module_of("src/test/java/com/example/FooTest.java").as_deref(),
            Some("crate::com::example")
        );
        assert_eq!(
            module_of("com/example/Foo.java").as_deref(),
            Some("crate::com::example")
        );
        assert_eq!(
            module_of("src/main/kotlin/com/example/A.kt").as_deref(),
            Some("crate::com::example::A")
        );
    }

    #[test]
    fn a_go_file_belongs_to_its_package_directory() {
        assert_eq!(module_of("pkg/x.go").as_deref(), Some("crate::pkg"));
        assert_eq!(module_of("main.go").as_deref(), Some("crate"));
    }

    #[test]
    fn other_source_roots_are_left_alone() {
        assert_eq!(strip_source_root("src/lib.rs"), "src/lib.rs");
        assert_eq!(strip_source_root("pkg/helpers.py"), "pkg/helpers.py");
    }
    #[test]
    fn a_revision_splits_into_a_base_and_operations() {
        assert_eq!(split_revision("HEAD").unwrap(), ("HEAD", vec![]));
        assert_eq!(
            split_revision("HEAD~2").unwrap(),
            ("HEAD", vec![RevisionOp::FirstParent(2)])
        );
        assert_eq!(
            split_revision("main^").unwrap(),
            ("main", vec![RevisionOp::Parent(1)])
        );
        assert_eq!(
            split_revision("HEAD~2^2~1").unwrap(),
            (
                "HEAD",
                vec![
                    RevisionOp::FirstParent(2),
                    RevisionOp::Parent(2),
                    RevisionOp::FirstParent(1),
                ]
            )
        );
        assert!(split_revision("~1").is_err());
        assert!(split_revision("HEAD~x").is_err());
    }
}
