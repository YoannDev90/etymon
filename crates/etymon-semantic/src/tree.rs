//! Tree-sitter grammars and the generic reader over their tag queries.
//!
//! A grammar ships a `tags.scm` that identifies declarations and their names.
//! Reading that query is generic; the per-language data is the grammar, its file
//! extensions, and the wrapper nodes that hold a declaration's body. A grammar
//! outside this list can be registered with a [`Language`] value and no new
//! extraction code.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use tree_sitter::{Node, Parser, Query, QueryCursor, StreamingIterator};

use crate::Error;
use crate::extractor::SemanticExtractor;
use crate::symbol::{Call, Extract, Import, Kind, Link, Symbol};
use crate::tokens;

/// One tree-sitter language.
#[derive(Clone, Copy, Debug)]
pub struct Language {
    /// Name written into the extract and the cache.
    pub name: &'static str,
    /// File extensions, without the dot.
    pub extensions: &'static [&'static str],
    /// The grammar.
    pub grammar: fn() -> tree_sitter::Language,
    /// The grammar's `tags.scm`.
    pub tags: &'static str,
    /// Wrapper nodes that hold the body of a declaration.
    pub containers: &'static [&'static str],
    /// Declarations the tags query does not cover.
    pub fallbacks: &'static [(&'static str, Kind)],
}

impl Language {
    /// Builds a language description.
    #[must_use]
    pub const fn new(
        name: &'static str,
        extensions: &'static [&'static str],
        grammar: fn() -> tree_sitter::Language,
        tags: &'static str,
        containers: &'static [&'static str],
        fallbacks: &'static [(&'static str, Kind)],
    ) -> Self {
        Self {
            name,
            extensions,
            grammar,
            tags,
            containers,
            fallbacks,
        }
    }

    /// Whether this language claims `path`.
    #[must_use]
    pub fn supports(&self, path: &Path) -> bool {
        path.extension()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|extension| {
                self.extensions
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(extension))
            })
    }
}

fn python() -> tree_sitter::Language {
    tree_sitter_python::LANGUAGE.into()
}
fn javascript() -> tree_sitter::Language {
    tree_sitter_javascript::LANGUAGE.into()
}
fn typescript() -> tree_sitter::Language {
    tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
}
fn tsx() -> tree_sitter::Language {
    tree_sitter_typescript::LANGUAGE_TSX.into()
}
fn go() -> tree_sitter::Language {
    tree_sitter_go::LANGUAGE.into()
}
fn java() -> tree_sitter::Language {
    tree_sitter_java::LANGUAGE.into()
}
fn c() -> tree_sitter::Language {
    tree_sitter_c::LANGUAGE.into()
}
fn cpp() -> tree_sitter::Language {
    tree_sitter_cpp::LANGUAGE.into()
}
fn c_sharp() -> tree_sitter::Language {
    tree_sitter_c_sharp::LANGUAGE.into()
}
fn ruby() -> tree_sitter::Language {
    tree_sitter_ruby::LANGUAGE.into()
}
fn php() -> tree_sitter::Language {
    tree_sitter_php::LANGUAGE_PHP.into()
}
fn bash() -> tree_sitter::Language {
    tree_sitter_bash::LANGUAGE.into()
}
fn lua() -> tree_sitter::Language {
    tree_sitter_lua::LANGUAGE.into()
}
fn swift() -> tree_sitter::Language {
    tree_sitter_swift::LANGUAGE.into()
}
fn scala() -> tree_sitter::Language {
    tree_sitter_scala::LANGUAGE.into()
}
fn zig() -> tree_sitter::Language {
    tree_sitter_zig::LANGUAGE.into()
}
fn elixir() -> tree_sitter::Language {
    tree_sitter_elixir::LANGUAGE.into()
}
fn haskell() -> tree_sitter::Language {
    tree_sitter_haskell::LANGUAGE.into()
}
fn dart() -> tree_sitter::Language {
    tree_sitter_dart::LANGUAGE.into()
}
fn kotlin() -> tree_sitter::Language {
    tree_sitter_kotlin_ng::LANGUAGE.into()
}
fn agda() -> tree_sitter::Language {
    tree_sitter_agda::LANGUAGE.into()
}
fn julia() -> tree_sitter::Language {
    tree_sitter_julia::LANGUAGE.into()
}
fn ocaml() -> tree_sitter::Language {
    tree_sitter_ocaml::LANGUAGE_OCAML.into()
}
fn ocaml_interface() -> tree_sitter::Language {
    tree_sitter_ocaml::LANGUAGE_OCAML_INTERFACE.into()
}
fn verilog() -> tree_sitter::Language {
    tree_sitter_verilog::LANGUAGE.into()
}
fn css() -> tree_sitter::Language {
    tree_sitter_css::LANGUAGE.into()
}
fn embedded_template() -> tree_sitter::Language {
    tree_sitter_embedded_template::LANGUAGE.into()
}
fn html() -> tree_sitter::Language {
    tree_sitter_html::LANGUAGE.into()
}
fn jsdoc() -> tree_sitter::Language {
    tree_sitter_jsdoc::LANGUAGE.into()
}
fn json() -> tree_sitter::Language {
    tree_sitter_json::LANGUAGE.into()
}
fn regex() -> tree_sitter::Language {
    tree_sitter_regex::LANGUAGE.into()
}
fn wgsl() -> tree_sitter::Language {
    tree_sitter_wgsl_bevy::LANGUAGE.into()
}

/// Python.
pub const PYTHON: Language = Language::new(
    "python",
    &["py", "pyi"],
    python,
    tree_sitter_python::TAGS_QUERY,
    &[],
    &[],
);
/// JavaScript.
pub const JAVASCRIPT: Language = Language::new(
    "javascript",
    &["js", "jsx", "mjs", "cjs"],
    javascript,
    tree_sitter_javascript::TAGS_QUERY,
    &["lexical_declaration", "variable_declaration"],
    &[],
);
/// TypeScript.
pub const TYPESCRIPT: Language = Language::new(
    "typescript",
    &["ts", "mts", "cts"],
    typescript,
    tree_sitter_typescript::TAGS_QUERY,
    &[
        "lexical_declaration",
        "variable_declaration",
        "function_declaration",
        "method_definition",
    ],
    &[
        ("function_declaration", Kind::Function),
        ("class_declaration", Kind::Struct),
        ("method_definition", Kind::Method),
        ("enum_declaration", Kind::Enum),
        ("type_alias_declaration", Kind::Type),
    ],
);
/// TypeScript with JSX.
pub const TSX: Language = Language::new(
    "tsx",
    &["tsx"],
    tsx,
    tree_sitter_typescript::TAGS_QUERY,
    &[
        "lexical_declaration",
        "variable_declaration",
        "function_declaration",
        "method_definition",
    ],
    &[
        ("function_declaration", Kind::Function),
        ("class_declaration", Kind::Struct),
        ("method_definition", Kind::Method),
        ("enum_declaration", Kind::Enum),
        ("type_alias_declaration", Kind::Type),
    ],
);
/// Go.
pub const GO: Language = Language::new("go", &["go"], go, tree_sitter_go::TAGS_QUERY, &[], &[]);
/// Java.
pub const JAVA: Language = Language::new(
    "java",
    &["java"],
    java,
    tree_sitter_java::TAGS_QUERY,
    &[],
    &[("constructor_declaration", Kind::Method)],
);
/// C.
pub const C: Language = Language::new(
    "c",
    &["c", "h"],
    c,
    tree_sitter_c::TAGS_QUERY,
    &["function_definition"],
    &[],
);
/// C++.
pub const CPP: Language = Language::new(
    "cpp",
    &["cc", "cpp", "cxx", "hh", "hpp", "hxx"],
    cpp,
    tree_sitter_cpp::TAGS_QUERY,
    &["function_definition"],
    &[("namespace_definition", Kind::Module)],
);
/// C#.
pub const C_SHARP: Language = Language::new(
    "csharp",
    &["cs"],
    c_sharp,
    tree_sitter_c_sharp::TAGS_QUERY,
    &[],
    &[
        ("constructor_declaration", Kind::Method),
        ("struct_declaration", Kind::Struct),
        ("record_declaration", Kind::Struct),
    ],
);
/// Ruby.
pub const RUBY: Language = Language::new(
    "ruby",
    &["rb"],
    ruby,
    tree_sitter_ruby::TAGS_QUERY,
    &[],
    &[],
);
/// PHP.
pub const PHP: Language =
    Language::new("php", &["php"], php, tree_sitter_php::TAGS_QUERY, &[], &[]);
/// Bash.
pub const BASH: Language = Language::new(
    "bash",
    &["sh", "bash"],
    bash,
    "",
    &[],
    &[("function_definition", Kind::Function)],
);

/// Lua.
pub const LUA: Language =
    Language::new("lua", &["lua"], lua, tree_sitter_lua::TAGS_QUERY, &[], &[]);
/// Swift.
pub const SWIFT: Language = Language::new(
    "swift",
    &["swift"],
    swift,
    tree_sitter_swift::TAGS_QUERY,
    &[],
    &[("typealias_declaration", Kind::Type)],
);
/// Scala.
pub const SCALA: Language = Language::new(
    "scala",
    &["scala", "sc"],
    scala,
    "",
    &[],
    &[
        ("class_definition", Kind::Struct),
        ("trait_definition", Kind::Trait),
        ("enum_definition", Kind::Enum),
        ("object_definition", Kind::Module),
        ("function_definition", Kind::Function),
        ("type_definition", Kind::Type),
        ("val_definition", Kind::Constant),
        ("var_definition", Kind::Constant),
        ("given_definition", Kind::Constant),
    ],
);
/// Zig.
pub const ZIG: Language = Language::new(
    "zig",
    &["zig"],
    zig,
    "",
    &[],
    &[("function_declaration", Kind::Function)],
);
/// Elixir.
pub const ELIXIR: Language = Language::new(
    "elixir",
    &["ex", "exs"],
    elixir,
    tree_sitter_elixir::TAGS_QUERY,
    &[],
    &[],
);
/// Haskell.
pub const HASKELL: Language = Language::new(
    "haskell",
    &["hs", "lhs"],
    haskell,
    "",
    &[],
    &[
        ("function", Kind::Function),
        ("data_type", Kind::Struct),
        ("newtype", Kind::Struct),
        ("class", Kind::Trait),
        ("type_synonym", Kind::Type),
    ],
);

/// Dart.
pub const DART: Language = Language::new(
    "dart",
    &["dart"],
    dart,
    tree_sitter_dart::TAGS_QUERY,
    &["method_declaration"],
    &[],
);
/// Kotlin.
pub const KOTLIN: Language = Language::new(
    "kotlin",
    &["kt", "kts"],
    kotlin,
    "",
    &[],
    &[
        ("function_declaration", Kind::Function),
        ("class_declaration", Kind::Struct),
        ("object_declaration", Kind::Module),
        ("type_alias", Kind::Type),
    ],
);

const AGDA_TAGS: &str = r#"
(function (lhs (_ (qid) @name))) @definition.function
(function (lhs (function_name (_ (qid) @name)))) @definition.function
(function (lhs (function_name (id) @name))) @definition.function
(data (data_name) @name) @definition.struct
(data_signature (data_name) @name) @definition.struct
(record (record_name) @name) @definition.struct
(record_signature (record_name) @name) @definition.struct
(module (module_name) @name) @definition.module
"#;

const JULIA_TAGS: &str = r#"
(function_definition (signature (call_expression (identifier) @name))) @definition.function
(function_definition (signature (identifier) @name)) @definition.function
(assignment (call_expression (identifier) @name)) @definition.function
(macro_definition (signature (call_expression (identifier) @name))) @definition.function
(struct_definition (type_head (identifier) @name)) @definition.struct
(abstract_definition (type_head (identifier) @name)) @definition.struct
(primitive_definition (type_head (identifier) @name)) @definition.struct
(module_definition name: (identifier) @name) @definition.module
"#;

const OCAML_TAGS: &str = r#"
(value_definition (let_binding pattern: (value_name) @name)) @definition.function
(value_definition (let_binding pattern: (parenthesized_operator) @name)) @definition.function
(external (value_name) @name) @definition.function
(module_definition (module_binding (module_name) @name)) @definition.module
(type_definition (type_binding name: (type_constructor) @name)) @definition.type
(class_definition (class_binding (class_name) @name)) @definition.class
(method_definition (method_name) @name) @definition.method
"#;

const WGSL_TAGS: &str = r#"
(function_declaration name: (identifier) @name) @definition.function
(struct_declaration name: (identifier) @name) @definition.struct
(type_alias_declaration (identifier) @name) @definition.type
(alias (identifier) @name) @definition.type
"#;

const VERILOG_TAGS: &str = r#"
(module_declaration (module_header (simple_identifier) @name)) @definition.module
(function_declaration (function_body_declaration (function_identifier (simple_identifier) @name))) @definition.function
(function_declaration (function_body_declaration (function_identifier (function_identifier (simple_identifier) @name)))) @definition.function
(task_declaration (task_body_declaration (task_identifier (simple_identifier) @name))) @definition.function
(class_declaration (class_identifier (simple_identifier) @name)) @definition.class
(package_declaration (package_identifier (simple_identifier) @name)) @definition.module
"#;

/// Agda.
pub const AGDA: Language = Language::new("agda", &["agda"], agda, AGDA_TAGS, &[], &[]);
/// WGSL, through the grammar Bevy maintains.
pub const WGSL: Language = Language::new("wgsl", &["wgsl"], wgsl, WGSL_TAGS, &[], &[]);
/// Julia.
pub const JULIA: Language = Language::new("julia", &["jl"], julia, JULIA_TAGS, &[], &[]);
/// OCaml.
pub const OCAML: Language = Language::new("ocaml", &["ml"], ocaml, OCAML_TAGS, &[], &[]);
/// OCaml interfaces.
pub const OCAML_INTERFACE: Language = Language::new(
    "ocaml-interface",
    &["mli"],
    ocaml_interface,
    OCAML_TAGS,
    &[],
    &[],
);
/// Verilog and SystemVerilog.
pub const VERILOG: Language = Language::new(
    "verilog",
    &["v", "vh", "sv", "svh"],
    verilog,
    VERILOG_TAGS,
    &[],
    &[],
);

/// CSS. It has rules, not declarations; the file is indexed without symbols.
pub const CSS: Language = Language::new("css", &["css"], css, "", &[], &[]);
/// ERB and EJS templates. The template language has no declarations.
pub const EMBEDDED_TEMPLATE: Language =
    Language::new("erb", &["erb", "ejs"], embedded_template, "", &[], &[]);
/// HTML. Elements are not declarations, so the file is indexed without symbols.
pub const HTML: Language = Language::new("html", &["html", "htm"], html, "", &[], &[]);
/// JSDoc comments. The comments are not declarations.
pub const JSDOC: Language = Language::new("jsdoc", &["jsdoc"], jsdoc, "", &[], &[]);
/// JSON. Keys are data, not declarations.
pub const JSON: Language = Language::new("json", &["json"], json, "", &[], &[]);
/// Regular expressions. The grammar has no declarations.
pub const REGEX: Language = Language::new("regex", &["regex"], regex, "", &[], &[]);

/// Every built-in grammar.
pub static LANGUAGES: &[Language] = &[
    PYTHON,
    JAVASCRIPT,
    TYPESCRIPT,
    TSX,
    GO,
    JAVA,
    C,
    CPP,
    C_SHARP,
    RUBY,
    PHP,
    BASH,
    LUA,
    SWIFT,
    SCALA,
    ZIG,
    ELIXIR,
    HASKELL,
    DART,
    KOTLIN,
    AGDA,
    JULIA,
    OCAML,
    OCAML_INTERFACE,
    VERILOG,
    WGSL,
    CSS,
    EMBEDDED_TEMPLATE,
    HTML,
    JSDOC,
    JSON,
    REGEX,
];

/// A generic extractor over one grammar.
#[derive(Clone, Copy, Debug)]
pub struct TreeSitter {
    language: &'static Language,
}

impl TreeSitter {
    /// Reads one grammar.
    #[must_use]
    pub const fn new(language: &'static Language) -> Self {
        Self { language }
    }
}

impl SemanticExtractor for TreeSitter {
    fn language(&self) -> &'static str {
        self.language.name
    }

    fn supports(&self, path: &Path) -> bool {
        self.language.supports(path)
    }

    fn version(&self) -> u32 {
        match self.language.name {
            "python" | "go" | "java" => 3,
            _ => 2,
        }
    }

    fn extract(&self, source: &[u8]) -> Result<Extract, Error> {
        extract(self.language, source)
    }
}

/// What the repository uses to read a path.
#[derive(Clone, Copy, Debug)]
pub enum Extractor {
    /// The hand-written Rust reader, which knows `impl` scopes.
    Rust(crate::rust::Rust),
    /// The generic tree-sitter reader.
    Tree(TreeSitter),
}

impl SemanticExtractor for Extractor {
    fn language(&self) -> &'static str {
        match self {
            Self::Rust(extractor) => extractor.language(),
            Self::Tree(extractor) => extractor.language(),
        }
    }

    fn supports(&self, path: &Path) -> bool {
        match self {
            Self::Rust(extractor) => extractor.supports(path),
            Self::Tree(extractor) => extractor.supports(path),
        }
    }

    fn version(&self) -> u32 {
        match self {
            Self::Rust(extractor) => extractor.version(),
            Self::Tree(extractor) => extractor.version(),
        }
    }

    fn extract(&self, source: &[u8]) -> Result<Extract, Error> {
        match self {
            Self::Rust(extractor) => extractor.extract(source),
            Self::Tree(extractor) => extractor.extract(source),
        }
    }
}

impl Extractor {
    /// The tree-sitter grammar this extractor parses with.
    #[must_use]
    pub fn grammar(self) -> tree_sitter::Language {
        match self {
            Self::Rust(_) => tree_sitter_rust::LANGUAGE.into(),
            Self::Tree(extractor) => (extractor.language.grammar)(),
        }
    }
}

/// The extractor for a path, or nothing when no grammar claims it.
#[must_use]
pub fn for_path(path: &Path) -> Option<Extractor> {
    if path
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("rs"))
    {
        return Some(Extractor::Rust(crate::rust::Rust));
    }
    LANGUAGES
        .iter()
        .find(|language| language.supports(path))
        .map(|language| Extractor::Tree(TreeSitter::new(language)))
}

/// The compiled `tags.scm` per language.
///
/// A query is read-only and expensive to compile; the grammars are static data, so
/// one compiled copy is enough for every file in every thread.
static QUERIES: OnceLock<Mutex<HashMap<usize, Arc<Query>>>> = OnceLock::new();

fn query_for(
    language: &'static Language,
    grammar: &tree_sitter::Language,
) -> Result<Arc<Query>, Error> {
    let key = std::ptr::from_ref(language) as usize;
    let queries = QUERIES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut queries = queries
        .lock()
        .map_err(|_| Error::Parse("tags query lock poisoned".to_string()))?;
    if let Some(query) = queries.get(&key) {
        return Ok(Arc::clone(query));
    }
    let query = Arc::new(
        Query::new(grammar, language.tags)
            .map_err(|error| Error::Parse(format!("tags query: {error}")))?,
    );
    queries.insert(key, Arc::clone(&query));
    Ok(query)
}

struct Definition<'tree> {
    node: Node<'tree>,
    name_node: Node<'tree>,
    name: String,
    kind: Kind,
}

fn extract(language: &'static Language, source: &[u8]) -> Result<Extract, Error> {
    let grammar = (language.grammar)();
    let mut parser = Parser::new();
    parser
        .set_language(&grammar)
        .map_err(|error| Error::Parse(error.to_string()))?;
    let tree = parser
        .parse(source, None)
        .ok_or_else(|| Error::Parse("no tree".to_string()))?;

    let mut definitions = Vec::new();
    if !language.tags.is_empty() {
        let query = query_for(language, &grammar)?;
        let names = query.capture_names();
        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(&query, tree.root_node(), source);
        while let Some(found) = matches.next() {
            let mut definition: Option<(Node<'_>, Kind)> = None;
            let mut name: Option<Node<'_>> = None;
            let mut ignore: Option<Node<'_>> = None;
            for capture in found.captures {
                let capture_name = names[capture.index as usize];
                if let Some(kind) = definition_kind(capture_name) {
                    definition = Some((capture.node, kind));
                } else if capture_name == "name" {
                    name = Some(capture.node);
                } else if capture_name == "ignore" {
                    ignore = Some(capture.node);
                }
            }
            if language.name == "elixir"
                && ignore.is_some_and(|node| {
                    !matches!(
                        node.utf8_text(source).unwrap_or_default(),
                        "defmodule"
                            | "defprotocol"
                            | "def"
                            | "defp"
                            | "defdelegate"
                            | "defguard"
                            | "defguardp"
                            | "defmacro"
                            | "defmacrop"
                            | "defn"
                            | "defnp"
                    )
                })
            {
                continue;
            }
            if let (Some((node, kind)), Some(name)) = (definition, name) {
                push_definition(language, &mut definitions, node, name, kind, source);
            }
        }
    }
    for (kind_name, kind) in language.fallbacks {
        collect_fallbacks(
            tree.root_node(),
            source,
            language,
            kind_name,
            *kind,
            &mut definitions,
        );
    }

    definitions.sort_by(|a, b| {
        a.node
            .start_byte()
            .cmp(&b.node.start_byte())
            .then_with(|| b.node.end_byte().cmp(&a.node.end_byte()))
    });

    let mut symbols = Vec::new();
    let mut by_node: HashMap<usize, (String, Kind)> = HashMap::new();
    let mut receivers: HashMap<String, String> = HashMap::new();
    for definition in &definitions {
        let (mut scope, receiver) =
            if language.name == "go" && definition.node.kind() == "method_declaration" {
                match go_receiver_parts(definition.node, source) {
                    Some((variable, ty)) => (Some(ty), variable),
                    None => (None, None),
                }
            } else {
                (None, None)
            };
        let mut method_scope = scope.is_some();
        let mut parent = definition.node.parent();
        while scope.is_none() {
            let Some(candidate) = parent else { break };
            if let Some((full, kind)) = by_node.get(&candidate.id())
                && matches!(
                    *kind,
                    Kind::Struct | Kind::Trait | Kind::Impl | Kind::Module
                )
            {
                method_scope = matches!(*kind, Kind::Struct | Kind::Trait | Kind::Impl);
                scope = Some(full.clone());
                break;
            }
            parent = candidate.parent();
        }

        let (name, kind) = match scope {
            Some(scope) => {
                let kind = if definition.kind == Kind::Function && method_scope {
                    Kind::Method
                } else {
                    definition.kind
                };
                (format!("{scope}::{}", definition.name), kind)
            }
            None => (definition.name.clone(), definition.kind),
        };
        if let Some(variable) = receiver {
            receivers.insert(name.clone(), variable);
        }
        let (fingerprint, sketch) =
            tokens::fingerprint(definition.node, source, Some(definition.name_node));
        by_node.insert(definition.node.id(), (name.clone(), kind));
        symbols.push(Symbol::new(
            kind,
            name,
            definition.node.start_position().row + 1,
            definition.node.end_position().row + 1,
            fingerprint,
            sketch,
            tokens::signature(definition.node, source, Some(definition.name_node)),
        ));
    }
    symbols.sort_by(|a, b| (a.start_line, &a.name).cmp(&(b.start_line, &b.name)));

    let table: HashSet<String> = symbols.iter().map(|symbol| symbol.name.clone()).collect();
    let name_nodes: HashSet<usize> = definitions
        .iter()
        .map(|definition| definition.name_node.id())
        .collect();
    let imports = collect_imports(language.name, tree.root_node(), source);
    let context = CallContext {
        language: language.name,
        imports: &imports,
        source,
        by_node: &by_node,
        name_nodes: &name_nodes,
        table: &table,
        receivers: &receivers,
    };
    let mut links = Vec::new();
    let mut calls = Vec::new();
    collect_calls(&context, tree.root_node(), &mut links, &mut calls);

    Ok(Extract {
        language: language.name.to_string(),
        symbols,
        links,
        imports,
        calls,
    })
}

fn definition_kind(capture: &str) -> Option<Kind> {
    match capture {
        "definition.function" => Some(Kind::Function),
        "definition.method" => Some(Kind::Method),
        "definition.class" | "definition.struct" => Some(Kind::Struct),
        "definition.interface" | "definition.trait" | "definition.protocol" => Some(Kind::Trait),
        "definition.module" | "definition.namespace" => Some(Kind::Module),
        "definition.constructor" => Some(Kind::Method),
        "definition.macro" => Some(Kind::Function),
        "definition.type" => Some(Kind::Type),
        "definition.constant" => Some(Kind::Constant),
        "definition.enum" => Some(Kind::Enum),
        "definition.object" => Some(Kind::Module),
        "definition.variable" | "definition.property" => Some(Kind::Constant),
        _ => None,
    }
}

fn push_definition<'tree>(
    language: &'static Language,
    definitions: &mut Vec<Definition<'tree>>,
    node: Node<'tree>,
    name_node: Node<'tree>,
    kind: Kind,
    source: &[u8],
) {
    let node = container(language, refine(node, name_node, kind));
    if let Some(existing) = definitions.iter_mut().find(|existing| {
        existing.node.id() == node.id()
            && existing.name == name_node.utf8_text(source).unwrap_or_default()
    }) {
        if definition_rank(kind) > definition_rank(existing.kind) {
            existing.kind = kind;
        }
        return;
    }
    let name = name_node.utf8_text(source).unwrap_or_default();
    definitions.push(Definition {
        node,
        name_node,
        name: name.to_string(),
        kind,
    });
}

fn definition_rank(kind: Kind) -> u8 {
    match kind {
        Kind::Method => 8,
        Kind::Impl => 7,
        Kind::Trait => 6,
        Kind::Struct => 5,
        Kind::Enum => 5,
        Kind::Module => 5,
        Kind::Function => 4,
        Kind::Type => 3,
        Kind::Constant => 2,
        _ => 1,
    }
}

fn refine<'tree>(node: Node<'tree>, name: Node<'tree>, kind: Kind) -> Node<'tree> {
    let candidates: &[&str] = match kind {
        Kind::Function | Kind::Method => &[
            "function",
            "function_declaration",
            "function_definition",
            "function_declarator",
            "function_expression",
            "function_signature",
            "method",
            "method_declaration",
            "method_definition",
            "method_signature",
            "constructor_declaration",
            "init_declaration",
            "deinit_declaration",
            "local_function_statement",
            "variable_declarator",
        ],
        Kind::Struct => &[
            "class",
            "class_declaration",
            "class_definition",
            "class_specifier",
            "struct_declaration",
            "struct_specifier",
            "record_declaration",
            "data_type",
            "newtype",
            "object_definition",
        ],
        Kind::Trait => &[
            "interface_declaration",
            "trait_definition",
            "protocol_declaration",
            "class",
        ],
        Kind::Module => &[
            "module",
            "module_declaration",
            "namespace_declaration",
            "namespace_definition",
            "object_declaration",
            "object_definition",
            "package_clause",
        ],
        Kind::Enum => &["enum_declaration", "enum_definition", "enum_specifier"],
        Kind::Type => &[
            "type_alias",
            "type_alias_declaration",
            "type_definition",
            "type_spec",
            "typealias_declaration",
            "type_synonym",
        ],
        Kind::Constant => &[
            "const_spec",
            "constant_declaration",
            "field_declaration",
            "property_declaration",
            "val_definition",
            "var_definition",
            "variable_declarator",
        ],
        _ => &[],
    };
    let mut current = name.parent();
    while let Some(candidate) = current {
        if candidate.id() == node.id() {
            break;
        }
        if candidates.contains(&candidate.kind()) {
            return candidate;
        }
        current = candidate.parent();
    }
    node
}

fn container<'tree>(language: &Language, node: Node<'tree>) -> Node<'tree> {
    let mut current = node;
    for _ in 0..64 {
        if language.containers.contains(&current.kind()) {
            return current;
        }
        match current.parent() {
            Some(parent) => current = parent,
            None => break,
        }
    }
    node
}

fn collect_fallbacks<'tree>(
    node: Node<'tree>,
    source: &[u8],
    language: &'static Language,
    kind_name: &str,
    kind: Kind,
    definitions: &mut Vec<Definition<'tree>>,
) {
    if node.kind() == kind_name
        && let Some(name_node) = node
            .child_by_field_name("name")
            .or_else(|| node.child_by_field_name("pattern"))
    {
        push_definition(language, definitions, node, name_node, kind, source);
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_fallbacks(child, source, language, kind_name, kind, definitions);
    }
}

struct CallContext<'a> {
    language: &'a str,
    imports: &'a [Import],
    source: &'a [u8],
    by_node: &'a HashMap<usize, (String, Kind)>,
    name_nodes: &'a HashSet<usize>,
    table: &'a HashSet<String>,
    receivers: &'a HashMap<String, String>,
}

fn collect_calls(
    context: &CallContext<'_>,
    node: Node<'_>,
    links: &mut Vec<Link>,
    calls: &mut Vec<Call>,
) {
    let call_kind = matches!(
        node.kind(),
        "call"
            | "call_expression"
            | "method_invocation"
            | "function_call_expression"
            | "invocation_expression"
            | "scoped_call_expression"
            | "member_call_expression"
            | "function_call"
            | "apply"
            | "application_expression"
            | "command"
            // WGSL calls a function and builds a type the same way; the callee is the
            // first child either way, and a type name matches no symbol.
            | "type_constructor_or_function_call_expression"
    );
    if call_kind
        && !context.by_node.contains_key(&node.id())
        && let Some(callee) = callee_node(node)
        && !context.name_nodes.contains(&callee.id())
        && let Some(caller) = enclosing(node, context.by_node)
        && let Some(text) = callee_text(node, context.source)
    {
        let line = node.start_position().row + 1;
        let scope = caller.rsplit_once("::").map_or("", |(scope, _)| scope);
        if let Some(path) = qualified_path(context.language, &text) {
            let (head, rest) = path.split_once("::").unwrap_or((path.as_str(), ""));
            if head == "self" || head == "this" {
                if let Some(to) = resolve_scoped(rest, scope, context.table) {
                    links.push(Link {
                        from: caller.clone(),
                        to,
                        line,
                    });
                }
            } else if context.imports.iter().any(|import| import.local == head) {
                if let Some(to) = resolve(&path, scope, context.table) {
                    links.push(Link {
                        from: caller.clone(),
                        to,
                        line,
                    });
                } else {
                    calls.push(Call {
                        from: caller.clone(),
                        name: path,
                        line,
                    });
                }
            } else if context.language == "go" {
                if context
                    .receivers
                    .get(&caller)
                    .is_some_and(|variable| variable == head)
                    && let Some(to) = resolve_scoped(rest, scope, context.table)
                {
                    links.push(Link {
                        from: caller.clone(),
                        to,
                        line,
                    });
                }
            } else if let Some(to) = resolve(&path, scope, context.table) {
                links.push(Link {
                    from: caller.clone(),
                    to,
                    line,
                });
            }
        } else if let Some(name) = simple_name(&text) {
            if let Some(to) = resolve(&name, scope, context.table) {
                links.push(Link {
                    from: caller.clone(),
                    to,
                    line,
                });
            } else if !text.contains('.') && !text.contains("->") && !text.contains('\\') {
                calls.push(Call {
                    from: caller.clone(),
                    name,
                    line,
                });
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_calls(context, child, links, calls);
    }
}

/// The callee as written, including a Java receiver.
fn callee_text(node: Node<'_>, source: &[u8]) -> Option<String> {
    if node.kind() == "method_invocation"
        && let (Some(object), Some(name)) = (
            node.child_by_field_name("object"),
            node.child_by_field_name("name"),
        )
        && let Ok(object) = object.utf8_text(source)
        && object
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.'))
    {
        return Some(format!("{object}.{}", name.utf8_text(source).ok()?));
    }
    callee_node(node)?
        .utf8_text(source)
        .ok()
        .map(str::to_string)
}

/// A dotted call path in a language that qualifies through modules or types.
fn qualified_path(language: &str, raw: &str) -> Option<String> {
    if !matches!(language, "python" | "go" | "java") {
        return None;
    }
    let raw = raw.split(['(', '<', '[']).next().unwrap_or(raw).trim();
    if !raw.contains('.') {
        return None;
    }
    let mut segments = Vec::new();
    for segment in raw.split('.') {
        let segment = segment.trim();
        if segment.is_empty()
            || !segment
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        {
            return None;
        }
        segments.push(segment);
    }
    (segments.len() >= 2).then(|| segments.join("::"))
}

/// The receiver's variable name, when it has one, and its type.
///
/// Go has no `self`: a call on the receiver is written with the variable the
/// receiver was declared with, so both are needed to tell it from a call on some
/// other value whose type happens to share a method name.
fn go_receiver_parts(node: Node<'_>, source: &[u8]) -> Option<(Option<String>, String)> {
    let receiver = node.child_by_field_name("receiver")?;
    let mut cursor = receiver.walk();
    let parameter = receiver.named_children(&mut cursor).next()?;
    let ty = simple_name(
        parameter
            .child_by_field_name("type")?
            .utf8_text(source)
            .ok()?,
    )?;
    let variable = parameter
        .child_by_field_name("name")
        .and_then(|name| name.utf8_text(source).ok())
        .map(str::trim)
        .filter(|name| !name.is_empty() && *name != "_")
        .map(str::to_string);
    Some((variable, ty))
}

fn enclosing(node: Node<'_>, by_node: &HashMap<usize, (String, Kind)>) -> Option<String> {
    let mut current = Some(node);
    while let Some(candidate) = current {
        if let Some((name, kind)) = by_node.get(&candidate.id())
            && matches!(*kind, Kind::Function | Kind::Method)
        {
            return Some(name.clone());
        }
        current = candidate.parent();
    }
    None
}

fn callee_node(node: Node<'_>) -> Option<Node<'_>> {
    for field in ["function", "name", "method", "constructor", "target"] {
        if let Some(child) = node.child_by_field_name(field) {
            return Some(child);
        }
    }
    node.named_child(0)
}

fn simple_name(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let raw = raw.split(['(', '<', '[']).next().unwrap_or(raw).trim();
    let name = raw
        .rsplit(['.', '\\'])
        .next()
        .unwrap_or(raw)
        .rsplit("::")
        .next()
        .unwrap_or(raw)
        .rsplit("->")
        .next()
        .unwrap_or(raw)
        .trim_matches(['*', '&', '(', ')', '[', ']'])
        .trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn resolve(callee: &str, scope: &str, table: &HashSet<String>) -> Option<String> {
    let mut scope = scope;
    loop {
        if !scope.is_empty() {
            let qualified = format!("{scope}::{callee}");
            if table.contains(&qualified) {
                return Some(qualified);
            }
            match scope.rsplit_once("::") {
                Some((parent, _)) => scope = parent,
                None => break,
            }
        } else {
            break;
        }
    }
    table.contains(callee).then(|| callee.to_string())
}

/// Resolves inside the enclosing types only, never at file scope.
///
/// A receiver says the method belongs to its type; falling back to a same-named
/// top-level function would invent an edge.
fn resolve_scoped(callee: &str, scope: &str, table: &HashSet<String>) -> Option<String> {
    let mut scope = scope;
    loop {
        if scope.is_empty() {
            return None;
        }
        let qualified = format!("{scope}::{callee}");
        if table.contains(&qualified) {
            return Some(qualified);
        }
        match scope.rsplit_once("::") {
            Some((parent, _)) => scope = parent,
            None => return None,
        }
    }
}

fn collect_imports(language: &str, node: Node<'_>, source: &[u8]) -> Vec<Import> {
    let mut imports = Vec::new();
    collect_imports_inner(language, node, source, &mut imports);
    imports
}

fn collect_imports_inner(language: &str, node: Node<'_>, source: &[u8], imports: &mut Vec<Import>) {
    let kind = node.kind();
    let interesting = match language {
        "python" => matches!(kind, "import_statement" | "import_from_statement"),
        "javascript" | "typescript" | "tsx" => kind == "import_statement",
        "java" => kind == "import_declaration",
        "c" | "cpp" => kind == "preproc_include",
        "csharp" => kind == "using_directive",
        "php" => matches!(kind, "namespace_use_declaration" | "namespace_use_clause"),
        "ruby" => kind == "call" && is_require(node, source),
        "go" => kind == "import_spec",
        "swift" | "scala" | "haskell" | "dart" | "kotlin" => {
            matches!(
                kind,
                "import_declaration" | "import_directive" | "import_header" | "import"
            )
        }
        "elixir" => kind == "call" && is_elixir_import(node, source),
        _ => false,
    };
    if interesting {
        if let Some(mut found) = parse_import(language, node, source) {
            imports.append(&mut found);
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_imports_inner(language, child, source, imports);
    }
}

fn parse_import(language: &str, node: Node<'_>, source: &[u8]) -> Option<Vec<Import>> {
    let text = node.utf8_text(source).ok()?.trim().to_string();
    let mut out = Vec::new();
    match language {
        "python" => {
            if let Some(rest) = text.strip_prefix("from ") {
                let (module, names) = rest.split_once(" import ")?;
                for name in names.split(',') {
                    let name = name.trim();
                    if name == "*" || name.is_empty() {
                        continue;
                    }
                    let (path, local) = match name.split_once(" as ") {
                        Some((path, alias)) => (path.trim(), alias.trim()),
                        None => (name, name.rsplit('.').next().unwrap_or(name)),
                    };
                    out.push(Import {
                        local: local.to_string(),
                        path: format!("{}::{path}", module.replace('.', "::")),
                    });
                }
            } else if let Some(rest) = text.strip_prefix("import ") {
                for name in rest.split(',') {
                    let name = name.trim();
                    let (path, local) = match name.split_once(" as ") {
                        Some((path, alias)) => (path.trim(), alias.trim()),
                        None => (name, name.split('.').next().unwrap_or(name)),
                    };
                    out.push(Import {
                        local: local.to_string(),
                        path: path.replace('.', "::"),
                    });
                }
            }
        }
        "javascript" | "typescript" | "tsx" => {
            let (before, module) = text.rsplit_once(" from ")?;
            let module = normalize_module(module);
            let named = before
                .split_once('{')
                .and_then(|(_, rest)| rest.split_once('}'))
                .map_or("", |(names, _)| names);
            for name in named.split(',') {
                let name = name.trim();
                if name.is_empty() {
                    continue;
                }
                let (path, local) = match name.split_once(" as ") {
                    Some((path, alias)) => (path.trim(), alias.trim()),
                    None => (name, name),
                };
                out.push(Import {
                    local: local.to_string(),
                    path: format!("{module}::{path}"),
                });
            }
            let default = before.strip_prefix("import ").unwrap_or("").trim();
            if !default.is_empty() && !default.starts_with(['*', '{']) {
                out.push(Import {
                    local: default.trim_end_matches(',').to_string(),
                    path: module,
                });
            }
        }
        "java" => {
            let path = text
                .strip_prefix("import ")
                .unwrap_or(&text)
                .trim_end_matches(';')
                .trim();
            out.push(Import {
                local: path.rsplit('.').next().unwrap_or(path).to_string(),
                path: path.replace('.', "::"),
            });
        }
        "c" | "cpp" => {
            let path = text
                .trim_start_matches("#include")
                .trim()
                .trim_matches(['<', '>', '"']);
            out.push(Import {
                local: path.rsplit('/').next().unwrap_or(path).to_string(),
                path: path.replace('/', "::"),
            });
        }
        "csharp" => {
            let path = text
                .strip_prefix("using ")
                .unwrap_or(&text)
                .trim_end_matches(';')
                .trim();
            out.push(Import {
                local: path.rsplit('.').next().unwrap_or(path).to_string(),
                path: path.replace('.', "::"),
            });
        }
        "php" => {
            let path = text
                .trim_start_matches("use ")
                .trim_end_matches(';')
                .trim()
                .trim_start_matches('\\');
            let path = path.split(" as ").next().unwrap_or(path).trim();
            out.push(Import {
                local: path.rsplit('\\').next().unwrap_or(path).to_string(),
                path: path.replace('\\', "::"),
            });
        }
        "ruby" => {
            let path = text.split(['"', '\'']).nth(1).unwrap_or_default();
            if !path.is_empty() {
                out.push(Import {
                    local: path.rsplit('/').next().unwrap_or(path).to_string(),
                    path: path.replace('/', "::"),
                });
            }
        }
        "go" => {
            let rest = text.strip_prefix("import").unwrap_or(&text).trim();
            let (alias, path) = match rest.split_once(char::is_whitespace) {
                Some((alias, path)) => (alias.trim(), path.trim()),
                None => ("", rest),
            };
            let path = path.trim_matches(['"', '\'', ';']);
            if path.is_empty() {
                return None;
            }
            let local = match alias {
                "_" | "." | "" => path.rsplit('/').next().unwrap_or(path),
                alias => alias,
            };
            out.push(Import {
                local: local.to_string(),
                path: path.replace('/', "::"),
            });
        }
        "swift" | "scala" | "haskell" | "dart" | "kotlin" => {
            if let Some(import) = parse_common_import(&text) {
                out.push(import);
            }
        }
        "elixir" => {
            let mut words = text.split_whitespace();
            let directive = words.next()?;
            if !matches!(directive, "alias" | "import" | "use") {
                return None;
            }
            let path = words.next()?.trim_matches(['(', ')', ',', ';']);
            if path.is_empty() {
                return None;
            }
            let local = path.rsplit('.').next().unwrap_or(path);
            out.push(Import {
                local: local.to_string(),
                path: path.replace('.', "::"),
            });
        }
        _ => {}
    }
    (!out.is_empty()).then_some(out)
}

fn parse_common_import(text: &str) -> Option<Import> {
    let mut rest = text.strip_prefix("import").unwrap_or(text).trim();
    for modifier in [
        "type ",
        "static ",
        "qualified ",
        "class ",
        "struct ",
        "enum ",
        "protocol ",
        "func ",
        "package ",
    ] {
        if let Some(stripped) = rest.strip_prefix(modifier) {
            rest = stripped.trim_start();
        }
    }
    let (path, alias) = rest
        .split_once(" as ")
        .or_else(|| rest.split_once(" => "))
        .map_or((rest, None), |(path, alias)| (path, Some(alias.trim())));
    let path = path
        .trim()
        .trim_matches(['"', '\'', ';', '`'])
        .trim_start_matches("package:");
    if path.is_empty() {
        return None;
    }
    let local = alias
        .filter(|alias| !alias.is_empty())
        .unwrap_or_else(|| path.rsplit(['.', '/', ':']).next().unwrap_or(path));
    Some(Import {
        local: local.to_string(),
        path: path.replace(['.', '/'], "::"),
    })
}

fn is_elixir_import(node: Node<'_>, source: &[u8]) -> bool {
    node.named_child(0)
        .and_then(|child| child.utf8_text(source).ok())
        .is_some_and(|word| matches!(word, "alias" | "import" | "use"))
}

fn is_require(node: Node<'_>, source: &[u8]) -> bool {
    node.child_by_field_name("method")
        .and_then(|method| method.utf8_text(source).ok())
        .is_some_and(|method| matches!(method, "require" | "require_relative"))
}

fn normalize_module(module: &str) -> String {
    module
        .trim()
        .trim_matches([';', '"', '\''])
        .trim_start_matches("./")
        .trim_start_matches("../")
        .trim_end_matches(".js")
        .trim_end_matches(".ts")
        .replace('/', "::")
}
