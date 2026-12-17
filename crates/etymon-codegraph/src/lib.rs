//! # etymon-codegraph
//!
//! Joins per-file extracts into one map of modules, files, symbols and calls.
//!
//! The builder has no repository or filesystem dependency: the caller passes
//! extracts that were already read through the semantic cache. Resolution only
//! uses what the extractor recorded, so an unresolved call stays a candidate
//! rather than becoming a guessed call.

use std::collections::{BTreeSet, HashMap};

use etymon_semantic::{Extract, Symbol};

/// Identifier of a node in one map.
///
/// Identifiers are dense and local to a document; they are not object ids.
pub type NodeId = u32;

/// What a node represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NodeKind {
    /// The repository root.
    Crate,
    /// A module path.
    Module,
    /// A file in the revision.
    File,
    /// A declaration from an extract.
    Symbol,
    /// A file under `tests/`.
    Test,
}

impl NodeKind {
    /// The name used in JSON and in the human report.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Crate => "crate",
            Self::Module => "module",
            Self::File => "file",
            Self::Symbol => "symbol",
            Self::Test => "test",
        }
    }
}

/// One node in the code map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// Local identifier.
    pub id: NodeId,
    /// What it is.
    pub kind: NodeKind,
    /// Display name: the crate name, module path, file path or symbol name.
    pub name: String,
    /// File path, for a file, a test or a symbol.
    pub path: Option<String>,
    /// Module that owns the file or symbol.
    pub module: Option<String>,
    /// First line, one-based, for a symbol.
    pub line: Option<usize>,
    /// Last line, one-based, for a symbol.
    pub end_line: Option<usize>,
    /// Declaration kind, such as `function` or `struct`.
    pub symbol_kind: Option<String>,
    /// Language the declaration was read from.
    pub language: Option<String>,
}

/// What an edge represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum EdgeKind {
    /// The root owns a module or file; a module owns a file; a file or module
    /// owns a declaration.
    Contains,
    /// A file brings a module or symbol into scope.
    Import,
    /// A symbol names another symbol.
    Call,
    /// A test reaches library code.
    Test,
}

impl EdgeKind {
    /// The name used in JSON and in the human report.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Contains => "contains",
            Self::Import => "import",
            Self::Call => "call",
            Self::Test => "test",
        }
    }
}

/// How sure the builder is that an edge exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Confidence {
    /// The extractor or the import table resolved exactly one target.
    Resolved,
    /// The call was imported, but only the module it names was found.
    Candidate,
}

impl Confidence {
    /// The name used in JSON and in the human report.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Resolved => "resolved",
            Self::Candidate => "candidate",
        }
    }
}

/// One edge in the code map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    /// Source node.
    pub from: NodeId,
    /// Target node.
    pub to: NodeId,
    /// What the edge means.
    pub kind: EdgeKind,
    /// Line of the import or call, one-based.
    pub line: Option<usize>,
    /// Confidence, absent for a containment edge.
    pub confidence: Option<Confidence>,
}

/// Modules, files, symbols and the edges between them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Graph {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

impl Graph {
    /// Builds a map from library extracts and test extracts.
    ///
    /// `crate_name` names the root node. Paths and modules in both slices are
    /// sorted first, so two builds of the same input produce the same ids.
    #[must_use]
    pub fn build(
        crate_name: &str,
        files: &[(String, String, Extract)],
        tests: &[(String, String, Extract)],
    ) -> Self {
        let mut files = files.to_vec();
        let mut tests = tests.to_vec();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        tests.sort_by(|a, b| a.0.cmp(&b.0));

        let mut builder = Builder::default();
        builder.push(Node {
            id: 0,
            kind: NodeKind::Crate,
            name: crate_name.to_string(),
            path: None,
            module: None,
            line: None,
            end_line: None,
            symbol_kind: None,
            language: None,
        });
        builder.add_modules(&files, &tests);
        builder.add_files(&files, false);
        builder.add_files(&tests, true);
        builder.add_imports_and_calls(&files, false);
        builder.add_imports_and_calls(&tests, true);
        builder.finish()
    }

    /// The nodes, ordered by identifier.
    #[must_use]
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// The edges, in a deterministic order.
    #[must_use]
    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// Returns a node by identifier.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id as usize)
    }
}

#[derive(Clone, Debug)]
enum Target {
    Module(String),
    Symbol(String, String),
}

#[derive(Default)]
struct Builder {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    modules: HashMap<String, NodeId>,
    files: HashMap<String, NodeId>,
    symbols: HashMap<(String, String), NodeId>,
    targets: HashMap<String, Target>,
}

impl Builder {
    fn push(&mut self, mut node: Node) -> NodeId {
        let id = self.nodes.len() as NodeId;
        node.id = id;
        self.nodes.push(node);
        id
    }

    fn add_modules(
        &mut self,
        files: &[(String, String, Extract)],
        tests: &[(String, String, Extract)],
    ) {
        let mut modules: BTreeSet<String> = BTreeSet::new();
        for (_, module, _) in files.iter().chain(tests) {
            modules.insert(module.clone());
        }
        for module in modules {
            let id = self.push(Node {
                id: 0,
                kind: NodeKind::Module,
                name: module.clone(),
                path: None,
                module: Some(module.clone()),
                line: None,
                end_line: None,
                symbol_kind: None,
                language: None,
            });
            self.modules.insert(module.clone(), id);
            self.targets.insert(module.clone(), Target::Module(module));
            self.edge(0, id, EdgeKind::Contains, None, None);
        }
    }

    fn add_files(&mut self, files: &[(String, String, Extract)], tests: bool) {
        for (path, module, extract) in files {
            let module_id = self.modules[module];
            let kind = if tests {
                NodeKind::Test
            } else {
                NodeKind::File
            };
            let file_id = self.push(Node {
                id: 0,
                kind,
                name: path.clone(),
                path: Some(path.clone()),
                module: Some(module.clone()),
                line: None,
                end_line: None,
                symbol_kind: None,
                language: Some(extract.language.clone()),
            });
            self.files.insert(path.clone(), file_id);
            self.edge(0, file_id, EdgeKind::Contains, None, None);
            self.edge(module_id, file_id, EdgeKind::Contains, None, None);

            for symbol in &extract.symbols {
                let symbol_id = self.push(node_for_symbol(path, module, extract, symbol));
                self.symbols
                    .insert((path.clone(), symbol.name.clone()), symbol_id);
                self.targets.insert(
                    format!("{module}::{}", symbol.name),
                    Target::Symbol(path.clone(), symbol.name.clone()),
                );
                self.edge(file_id, symbol_id, EdgeKind::Contains, None, None);
                self.edge(module_id, symbol_id, EdgeKind::Contains, None, None);
            }
        }
    }

    fn add_imports_and_calls(&mut self, files: &[(String, String, Extract)], tests: bool) {
        for (path, module, extract) in files {
            let Some(&file_id) = self.files.get(path) else {
                continue;
            };
            for import in &extract.imports {
                let Some(target) = resolve(&import.path, module, &self.targets) else {
                    continue;
                };
                let Some(to) = self.target_node(&target) else {
                    continue;
                };
                self.edge(
                    file_id,
                    to,
                    EdgeKind::Import,
                    None,
                    Some(Confidence::Resolved),
                );
            }

            for link in &extract.links {
                let Some(&from) = self.symbols.get(&(path.clone(), link.from.clone())) else {
                    continue;
                };
                let Some(&to) = self.symbols.get(&(path.clone(), link.to.clone())) else {
                    continue;
                };
                let kind = if tests && !link.to.starts_with("test::") {
                    EdgeKind::Test
                } else {
                    EdgeKind::Call
                };
                self.edge(from, to, kind, Some(link.line), Some(Confidence::Resolved));
            }

            for call in &extract.calls {
                let Some(&from) = self.symbols.get(&(path.clone(), call.from.clone())) else {
                    continue;
                };
                let target = if call.name.contains("::") {
                    resolve_exact(&call.name, module, &self.targets)
                        .or_else(|| resolve_qualified(extract, &call.name, module, &self.targets))
                } else {
                    follow_import(extract, &call.name, module, &self.targets)
                };
                let Some(target) = target else {
                    continue;
                };
                let Some(to) = self.target_node(&target) else {
                    continue;
                };
                let confidence = match target {
                    Target::Symbol(..) => Confidence::Resolved,
                    Target::Module(..) => Confidence::Candidate,
                };
                let kind = if tests {
                    EdgeKind::Test
                } else {
                    EdgeKind::Call
                };
                self.edge(from, to, kind, Some(call.line), Some(confidence));
            }
        }
    }

    fn target_node(&self, target: &Target) -> Option<NodeId> {
        match target {
            Target::Module(module) => self.modules.get(module).copied(),
            Target::Symbol(path, name) => self.symbols.get(&(path.clone(), name.clone())).copied(),
        }
    }

    fn edge(
        &mut self,
        from: NodeId,
        to: NodeId,
        kind: EdgeKind,
        line: Option<usize>,
        confidence: Option<Confidence>,
    ) {
        self.edges.push(Edge {
            from,
            to,
            kind,
            line,
            confidence,
        });
    }

    fn finish(mut self) -> Graph {
        self.edges
            .sort_by_key(|edge| (edge.from, edge.to, edge.kind, edge.line, edge.confidence));
        self.edges.dedup();
        Graph {
            nodes: self.nodes,
            edges: self.edges,
        }
    }
}

fn node_for_symbol(path: &str, module: &str, extract: &Extract, symbol: &Symbol) -> Node {
    Node {
        id: 0,
        kind: NodeKind::Symbol,
        name: symbol.name.clone(),
        path: Some(path.to_string()),
        module: Some(module.to_string()),
        line: Some(symbol.start_line),
        end_line: Some(symbol.end_line),
        symbol_kind: Some(symbol.kind.as_str().to_string()),
        language: Some(extract.language.clone()),
    }
}

/// Follows a bare call name through the imports of its file.
fn follow_import(
    extract: &Extract,
    name: &str,
    module: &str,
    targets: &HashMap<String, Target>,
) -> Option<Target> {
    let mut module_hit: Option<Target> = None;
    for import in &extract.imports {
        if import.local != name {
            continue;
        }
        for candidate in candidates(&import.path, module) {
            if let Some(target) = targets.get(&candidate) {
                match target {
                    Target::Symbol(..) => return Some(target.clone()),
                    Target::Module(..) => {
                        module_hit.get_or_insert_with(|| target.clone());
                    }
                }
            }
            if let Some(target) = module_prefix(&candidate, targets) {
                module_hit.get_or_insert(target);
            }
        }
    }
    module_hit
}

fn resolve(path: &str, module: &str, targets: &HashMap<String, Target>) -> Option<Target> {
    candidates(path, module)
        .into_iter()
        .find_map(|candidate| targets.get(&candidate).cloned())
}

/// Resolves a call written as a path, such as `crate::parse::tokenize()`.
///
/// The path is read once, with `crate`, `self` and `super` relative to the
/// calling module. An import can fall back to the package name because a `use`
/// says the name came into scope; a call path says exactly where it goes, and a
/// wrong edge is worse than no edge.
fn resolve_exact(path: &str, module: &str, targets: &HashMap<String, Target>) -> Option<Target> {
    targets.get(&canonicalize(path, module)).cloned()
}

/// Resolves a dotted call path through the imports of its file.
///
/// `helpers.fn()` is read as the import local plus the rest. The call path is
/// exact; the joined path comes from the import, so it may fall back to the
/// package name the way an import does.
fn resolve_qualified(
    extract: &Extract,
    path: &str,
    module: &str,
    targets: &HashMap<String, Target>,
) -> Option<Target> {
    if let Some(target) = resolve_exact(path, module, targets) {
        return Some(target);
    }
    let (head, _) = path.split_once("::")?;
    for import in &extract.imports {
        if import.local != head {
            continue;
        }
        // A dotted import binds its first segment. The call path already names
        // the rest, so replacing the head with the whole import path would
        // duplicate it; the exact lookup above is the whole answer.
        if import.path.split("::").next() == Some(import.local.as_str()) {
            continue;
        }
        if path == import.path || path.starts_with(&format!("{}::", import.path)) {
            continue;
        }
        let Some(rest) = path.strip_prefix(&format!("{}::", import.local)) else {
            continue;
        };
        let joined = format!("{}::{rest}", import.path);
        if let Some(target) = resolve(&joined, module, targets) {
            return Some(target);
        }
    }
    None
}

fn module_prefix(candidate: &str, targets: &HashMap<String, Target>) -> Option<Target> {
    let mut prefix = candidate;
    while let Some((parent, _)) = prefix.rsplit_once("::") {
        if let Some(target) = targets.get(parent)
            && matches!(target, Target::Module(..))
        {
            return Some(target.clone());
        }
        prefix = parent;
    }
    None
}

/// The names an import may be pointing at.
///
/// As written, and — when the first segment is a plain name — with that segment read
/// as the crate itself. An integration test reaches the library through its package
/// name, and from here the package is the crate.
fn candidates(path: &str, module: &str) -> Vec<String> {
    let mut out = vec![canonicalize(path, module)];
    let mut segments = path.split("::");
    if let Some(first) = segments.next()
        && !matches!(first, "crate" | "self" | "super" | "std" | "core" | "alloc")
    {
        let rest: Vec<&str> = segments.collect();
        if !rest.is_empty() {
            out.push(format!("crate::{}", rest.join("::")));
        }
    }
    out
}

/// Turns a path written in a `use` into a path from the crate root.
fn canonicalize(path: &str, module: &str) -> String {
    let mut segments: Vec<&str> = path.split("::").collect();
    let mut base: Vec<String> = Vec::new();

    match segments.first().copied() {
        Some("crate") => {
            segments.remove(0);
            base.push("crate".to_string());
        }
        Some("self") => {
            segments.remove(0);
            base = module.split("::").map(str::to_string).collect();
        }
        Some("super") => {
            base = module.split("::").map(str::to_string).collect();
            while segments.first() == Some(&"super") {
                segments.remove(0);
                if base.len() > 1 {
                    base.pop();
                }
            }
        }
        _ => base.push("crate".to_string()),
    }

    base.extend(segments.into_iter().map(str::to_string));
    base.join("::")
}

#[cfg(test)]
mod tests {
    use super::*;
    use etymon_semantic::{Call, Import, Kind, Link};

    fn symbol(name: &str) -> Symbol {
        Symbol {
            kind: Kind::Function,
            name: name.to_string(),
            start_line: 1,
            end_line: 2,
            fingerprint: [0; 32],
            sketch: vec![1, 2],
            signature: String::new(),
        }
    }

    fn extract(
        symbols: Vec<Symbol>,
        links: Vec<Link>,
        imports: Vec<Import>,
        calls: Vec<Call>,
    ) -> Extract {
        Extract {
            language: "Rust".to_string(),
            symbols,
            links,
            imports,
            calls,
        }
    }

    fn file(path: &str, module: &str, extract: Extract) -> (String, String, Extract) {
        (path.to_string(), module.to_string(), extract)
    }

    fn id(graph: &Graph, path: &str, name: &str) -> NodeId {
        graph
            .nodes()
            .iter()
            .find(|node| {
                node.kind == NodeKind::Symbol
                    && node.path.as_deref() == Some(path)
                    && node.name == name
            })
            .map(|node| node.id)
            .expect("symbol node")
    }

    fn file_id(graph: &Graph, path: &str) -> NodeId {
        graph
            .nodes()
            .iter()
            .find(|node| {
                matches!(node.kind, NodeKind::File | NodeKind::Test)
                    && node.path.as_deref() == Some(path)
            })
            .map(|node| node.id)
            .expect("file node")
    }

    fn has_edge(graph: &Graph, from: NodeId, to: NodeId, kind: EdgeKind) -> bool {
        graph
            .edges()
            .iter()
            .any(|edge| edge.from == from && edge.to == to && edge.kind == kind)
    }

    #[test]
    fn containment_places_the_root_modules_files_and_symbols() {
        let files = vec![file(
            "src/lib.rs",
            "crate",
            extract(vec![symbol("parse")], Vec::new(), Vec::new(), Vec::new()),
        )];
        let graph = Graph::build("demo", &files, &[]);
        assert_eq!(graph.nodes().len(), 4);
        assert!(has_edge(&graph, 0, 1, EdgeKind::Contains));
        assert!(has_edge(&graph, 1, 2, EdgeKind::Contains));
        assert!(has_edge(
            &graph,
            2,
            id(&graph, "src/lib.rs", "parse"),
            EdgeKind::Contains
        ));
    }

    #[test]
    fn a_same_file_link_is_a_resolved_call() {
        let files = vec![file(
            "src/lib.rs",
            "crate",
            extract(
                vec![symbol("parse"), symbol("main")],
                vec![Link {
                    from: "main".to_string(),
                    to: "parse".to_string(),
                    line: 5,
                }],
                Vec::new(),
                Vec::new(),
            ),
        )];
        let graph = Graph::build("demo", &files, &[]);
        let edge = graph
            .edges()
            .iter()
            .find(|edge| edge.kind == EdgeKind::Call)
            .expect("call edge");
        assert_eq!(edge.from, id(&graph, "src/lib.rs", "main"));
        assert_eq!(edge.to, id(&graph, "src/lib.rs", "parse"));
        assert_eq!(edge.confidence, Some(Confidence::Resolved));
    }

    #[test]
    fn an_imported_call_resolves_to_the_target_symbol() {
        let files = vec![
            file(
                "src/lib.rs",
                "crate",
                extract(vec![symbol("tokenize")], Vec::new(), Vec::new(), Vec::new()),
            ),
            file(
                "src/parse.rs",
                "crate::parse",
                extract(
                    vec![symbol("parse")],
                    Vec::new(),
                    vec![Import {
                        local: "tokenize".to_string(),
                        path: "crate::tokenize".to_string(),
                    }],
                    vec![Call {
                        from: "parse".to_string(),
                        name: "tokenize".to_string(),
                        line: 7,
                    }],
                ),
            ),
        ];
        let graph = Graph::build("demo", &files, &[]);
        assert!(has_edge(
            &graph,
            id(&graph, "src/parse.rs", "parse"),
            id(&graph, "src/lib.rs", "tokenize"),
            EdgeKind::Call
        ));
    }

    #[test]
    fn an_unresolved_symbol_becomes_a_candidate_to_its_module() {
        let files = vec![
            file(
                "src/other.rs",
                "crate::other",
                extract(vec![symbol("present")], Vec::new(), Vec::new(), Vec::new()),
            ),
            file(
                "src/parse.rs",
                "crate::parse",
                extract(
                    vec![symbol("parse")],
                    Vec::new(),
                    vec![Import {
                        local: "missing".to_string(),
                        path: "crate::other::missing".to_string(),
                    }],
                    vec![Call {
                        from: "parse".to_string(),
                        name: "missing".to_string(),
                        line: 9,
                    }],
                ),
            ),
        ];
        let graph = Graph::build("demo", &files, &[]);
        let module = graph
            .nodes()
            .iter()
            .find(|node| {
                node.module.as_deref() == Some("crate::other") && node.kind == NodeKind::Module
            })
            .expect("module node")
            .id;
        let edge = graph
            .edges()
            .iter()
            .find(|edge| edge.kind == EdgeKind::Call)
            .expect("candidate edge");
        assert_eq!(edge.to, module);
        assert_eq!(edge.confidence, Some(Confidence::Candidate));
    }

    #[test]
    fn an_import_resolves_to_a_symbol_or_to_a_module() {
        let files = vec![
            file(
                "src/lib.rs",
                "crate",
                extract(
                    vec![symbol("tokenize")],
                    Vec::new(),
                    vec![Import {
                        local: "parse".to_string(),
                        path: "crate::parse".to_string(),
                    }],
                    Vec::new(),
                ),
            ),
            file(
                "src/parse.rs",
                "crate::parse",
                extract(
                    vec![symbol("parse")],
                    Vec::new(),
                    vec![Import {
                        local: "tokenize".to_string(),
                        path: "crate::tokenize".to_string(),
                    }],
                    Vec::new(),
                ),
            ),
        ];
        let graph = Graph::build("demo", &files, &[]);
        let module = graph
            .nodes()
            .iter()
            .find(|node| node.kind == NodeKind::Module && node.name == "crate::parse")
            .expect("module node")
            .id;
        assert!(has_edge(
            &graph,
            file_id(&graph, "src/lib.rs"),
            module,
            EdgeKind::Import
        ));
        assert!(has_edge(
            &graph,
            file_id(&graph, "src/parse.rs"),
            id(&graph, "src/lib.rs", "tokenize"),
            EdgeKind::Import
        ));
    }

    #[test]
    fn a_test_call_is_marked_as_a_test_edge() {
        let files = vec![file(
            "src/lib.rs",
            "crate",
            extract(vec![symbol("parse")], Vec::new(), Vec::new(), Vec::new()),
        )];
        let tests = vec![file(
            "tests/smoke.rs",
            "test::smoke",
            extract(
                vec![symbol("runs")],
                Vec::new(),
                vec![Import {
                    local: "parse".to_string(),
                    path: "crate::parse".to_string(),
                }],
                vec![Call {
                    from: "runs".to_string(),
                    name: "parse".to_string(),
                    line: 4,
                }],
            ),
        )];
        let graph = Graph::build("demo", &files, &tests);
        assert!(has_edge(
            &graph,
            id(&graph, "tests/smoke.rs", "runs"),
            id(&graph, "src/lib.rs", "parse"),
            EdgeKind::Test
        ));
    }

    #[test]
    fn an_unimported_name_produces_no_edge() {
        let files = vec![file(
            "src/lib.rs",
            "crate",
            extract(
                vec![symbol("parse")],
                Vec::new(),
                Vec::new(),
                vec![Call {
                    from: "parse".to_string(),
                    name: "nowhere".to_string(),
                    line: 3,
                }],
            ),
        )];
        let graph = Graph::build("demo", &files, &[]);
        assert!(
            graph
                .edges()
                .iter()
                .all(|edge| edge.kind == EdgeKind::Contains)
        );
    }

    #[test]
    fn a_call_written_as_a_path_resolves_across_files() {
        let files = vec![
            file(
                "src/lib.rs",
                "crate",
                extract(
                    vec![symbol("main")],
                    Vec::new(),
                    Vec::new(),
                    vec![Call {
                        from: "main".to_string(),
                        name: "crate::parse::tokenize".to_string(),
                        line: 4,
                    }],
                ),
            ),
            file(
                "src/parse.rs",
                "crate::parse",
                extract(vec![symbol("tokenize")], Vec::new(), Vec::new(), Vec::new()),
            ),
        ];
        let graph = Graph::build("demo", &files, &[]);
        let edge = graph
            .edges()
            .iter()
            .find(|edge| edge.kind == EdgeKind::Call)
            .expect("call edge");
        assert_eq!(edge.to, id(&graph, "src/parse.rs", "tokenize"));
        assert_eq!(edge.confidence, Some(Confidence::Resolved));
    }

    #[test]
    fn a_path_call_reads_super_relative_to_the_calling_module() {
        let files = vec![
            file(
                "src/a.rs",
                "crate::a",
                extract(vec![symbol("helper")], Vec::new(), Vec::new(), Vec::new()),
            ),
            file(
                "src/a/b.rs",
                "crate::a::b",
                extract(
                    vec![symbol("run")],
                    Vec::new(),
                    Vec::new(),
                    vec![Call {
                        from: "run".to_string(),
                        name: "super::helper".to_string(),
                        line: 3,
                    }],
                ),
            ),
        ];
        let graph = Graph::build("demo", &files, &[]);
        let edge = graph
            .edges()
            .iter()
            .find(|edge| edge.kind == EdgeKind::Call)
            .expect("call edge");
        assert_eq!(edge.to, id(&graph, "src/a.rs", "helper"));
        assert_eq!(edge.confidence, Some(Confidence::Resolved));
    }

    #[test]
    fn a_path_call_to_a_symbol_that_does_not_exist_is_dropped() {
        let files = vec![
            file(
                "src/lib.rs",
                "crate",
                extract(
                    vec![symbol("main")],
                    Vec::new(),
                    Vec::new(),
                    vec![Call {
                        from: "main".to_string(),
                        name: "crate::parse::missing".to_string(),
                        line: 4,
                    }],
                ),
            ),
            file(
                "src/parse.rs",
                "crate::parse",
                extract(vec![symbol("tokenize")], Vec::new(), Vec::new(), Vec::new()),
            ),
        ];
        let graph = Graph::build("demo", &files, &[]);
        assert!(
            graph
                .edges()
                .iter()
                .all(|edge| edge.kind == EdgeKind::Contains)
        );
    }

    #[test]
    fn a_qualified_imported_call_resolves_through_the_alias() {
        let files = vec![
            file(
                "pkg/helpers.py",
                "crate::pkg::helpers",
                extract(vec![symbol("fn")], Vec::new(), Vec::new(), Vec::new()),
            ),
            file(
                "main.py",
                "crate",
                extract(
                    vec![symbol("main")],
                    Vec::new(),
                    vec![Import {
                        local: "helpers".to_string(),
                        path: "pkg::helpers".to_string(),
                    }],
                    vec![Call {
                        from: "main".to_string(),
                        name: "helpers::fn".to_string(),
                        line: 4,
                    }],
                ),
            ),
        ];
        let graph = Graph::build("demo", &files, &[]);
        assert!(has_edge(
            &graph,
            id(&graph, "main.py", "main"),
            id(&graph, "pkg/helpers.py", "fn"),
            EdgeKind::Call
        ));
    }

    #[test]
    fn a_go_package_call_resolves_through_the_import_path() {
        let files = vec![
            file(
                "pkg/x.go",
                "crate::pkg",
                extract(vec![symbol("Fn")], Vec::new(), Vec::new(), Vec::new()),
            ),
            file(
                "main.go",
                "crate",
                extract(
                    vec![symbol("main")],
                    Vec::new(),
                    vec![Import {
                        local: "pkg".to_string(),
                        path: "example.com::pkg".to_string(),
                    }],
                    vec![Call {
                        from: "main".to_string(),
                        name: "pkg::Fn".to_string(),
                        line: 4,
                    }],
                ),
            ),
        ];
        let graph = Graph::build("demo", &files, &[]);
        assert!(has_edge(
            &graph,
            id(&graph, "main.go", "main"),
            id(&graph, "pkg/x.go", "Fn"),
            EdgeKind::Call
        ));
    }

    #[test]
    fn a_java_class_call_resolves_through_the_import() {
        let files = vec![
            file(
                "src/main/java/com/example/Helper.java",
                "crate::com::example",
                extract(
                    vec![symbol("Helper"), symbol("Helper::run")],
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                ),
            ),
            file(
                "src/main/java/com/example/Main.java",
                "crate::com::example",
                extract(
                    vec![symbol("Main"), symbol("Main::main")],
                    Vec::new(),
                    vec![Import {
                        local: "Helper".to_string(),
                        path: "com::example::Helper".to_string(),
                    }],
                    vec![Call {
                        from: "Main::main".to_string(),
                        name: "Helper::run".to_string(),
                        line: 4,
                    }],
                ),
            ),
        ];
        let graph = Graph::build("demo", &files, &[]);
        assert!(has_edge(
            &graph,
            id(&graph, "src/main/java/com/example/Main.java", "Main::main"),
            id(
                &graph,
                "src/main/java/com/example/Helper.java",
                "Helper::run"
            ),
            EdgeKind::Call
        ));
    }

    #[test]
    fn a_dotted_import_keeps_the_call_path_exact() {
        let files = vec![
            file(
                "pkg/other.py",
                "crate::pkg::other",
                extract(vec![symbol("fn")], Vec::new(), Vec::new(), Vec::new()),
            ),
            file(
                "main.py",
                "crate",
                extract(
                    vec![symbol("main")],
                    Vec::new(),
                    vec![Import {
                        local: "pkg".to_string(),
                        path: "pkg::helpers".to_string(),
                    }],
                    vec![Call {
                        from: "main".to_string(),
                        name: "pkg::other::fn".to_string(),
                        line: 4,
                    }],
                ),
            ),
        ];
        let graph = Graph::build("demo", &files, &[]);
        assert!(has_edge(
            &graph,
            id(&graph, "main.py", "main"),
            id(&graph, "pkg/other.py", "fn"),
            EdgeKind::Call
        ));
    }

    #[test]
    fn a_dotted_import_does_not_fall_back_to_a_shorter_module() {
        let files = vec![
            file(
                "missing.py",
                "crate::missing",
                extract(vec![symbol("fn")], Vec::new(), Vec::new(), Vec::new()),
            ),
            file(
                "main.py",
                "crate",
                extract(
                    vec![symbol("main")],
                    Vec::new(),
                    vec![Import {
                        local: "pkg".to_string(),
                        path: "pkg::helpers".to_string(),
                    }],
                    vec![Call {
                        from: "main".to_string(),
                        name: "pkg::missing::fn".to_string(),
                        line: 4,
                    }],
                ),
            ),
        ];
        let graph = Graph::build("demo", &files, &[]);
        assert!(
            graph
                .edges()
                .iter()
                .all(|edge| edge.kind == EdgeKind::Contains)
        );
    }

    #[test]
    fn a_qualified_call_with_no_import_stays_out() {
        let files = vec![file(
            "main.py",
            "crate",
            extract(
                vec![symbol("main")],
                Vec::new(),
                Vec::new(),
                vec![Call {
                    from: "main".to_string(),
                    name: "obj::method".to_string(),
                    line: 3,
                }],
            ),
        )];
        let graph = Graph::build("demo", &files, &[]);
        assert!(
            graph
                .edges()
                .iter()
                .all(|edge| edge.kind == EdgeKind::Contains)
        );
    }
}
