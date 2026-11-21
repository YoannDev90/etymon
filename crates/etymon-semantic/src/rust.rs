//! Rust, read with tree-sitter.

use std::collections::HashSet;
use std::path::Path;

use tree_sitter::{Node, Parser};

use crate::Error;
use crate::extractor::SemanticExtractor;
use crate::similarity;
use crate::symbol::{Call, Extract, Import, Kind, Link, Symbol};

/// The Rust extractor.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rust;

impl SemanticExtractor for Rust {
    fn language(&self) -> &'static str {
        "rust"
    }

    fn supports(&self, path: &Path) -> bool {
        path.extension().is_some_and(|extension| extension == "rs")
    }

    fn extract(&self, source: &[u8]) -> Result<Extract, Error> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .map_err(|error| Error::Parse(error.to_string()))?;

        let tree = parser
            .parse(source, None)
            .ok_or_else(|| Error::Parse("no tree".to_string()))?;

        let mut symbols = Vec::new();
        let mut functions = Vec::new();
        walk(
            tree.root_node(),
            source,
            &mut Vec::new(),
            &mut symbols,
            &mut functions,
            false,
        );
        symbols.sort_by(|a, b| (a.start_line, &a.name).cmp(&(b.start_line, &b.name)));

        let table: HashSet<&str> = symbols.iter().map(|symbol| symbol.name.as_str()).collect();
        let mut links = Vec::new();
        let mut calls = Vec::new();
        for (node, name) in &functions {
            let scope = name.rsplit_once("::").map_or("", |(parent, _)| parent);
            collect_calls(*node, source, name, scope, &table, &mut links, &mut calls);
        }

        let mut imports = Vec::new();
        collect_imports(tree.root_node(), source, &mut imports);

        Ok(Extract {
            language: self.language().to_string(),
            symbols,
            links,
            imports,
            calls,
        })
    }
}

fn walk<'tree>(
    node: Node<'tree>,
    source: &[u8],
    scope: &mut Vec<String>,
    out: &mut Vec<Symbol>,
    functions: &mut Vec<(Node<'tree>, String)>,
    in_impl: bool,
) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "function_item" => {
                let kind = if in_impl {
                    Kind::Method
                } else {
                    Kind::Function
                };
                let name = push(out, kind, scope, &child, source);
                functions.push((child, name));
            }
            "struct_item" => {
                push(out, Kind::Struct, scope, &child, source);
            }
            "enum_item" => {
                push(out, Kind::Enum, scope, &child, source);
            }
            "union_item" => {
                push(out, Kind::Union, scope, &child, source);
            }
            "trait_item" => {
                push(out, Kind::Trait, scope, &child, source);
                let name = name_of(&child, source);
                scope.push(name);
                walk(child, source, scope, out, functions, false);
                scope.pop();
            }
            "type_item" => {
                push(out, Kind::Type, scope, &child, source);
            }
            "const_item" => {
                push(out, Kind::Constant, scope, &child, source);
            }
            "static_item" => {
                push(out, Kind::Static, scope, &child, source);
            }
            "macro_definition" => {
                push(out, Kind::Macro, scope, &child, source);
            }
            "mod_item" => {
                push(out, Kind::Module, scope, &child, source);
                if child.child_by_field_name("body").is_some() {
                    let name = name_of(&child, source);
                    scope.push(name);
                    walk(child, source, scope, out, functions, false);
                    scope.pop();
                }
            }
            "impl_item" => {
                let name = impl_name(&child, source);
                push_named(out, Kind::Impl, scope, &name, &child, source, None);
                scope.push(name);
                walk(child, source, scope, out, functions, true);
                scope.pop();
            }
            _ => walk(child, source, scope, out, functions, in_impl),
        }
    }
}

fn push(
    out: &mut Vec<Symbol>,
    kind: Kind,
    scope: &[String],
    node: &Node<'_>,
    source: &[u8],
) -> String {
    let name = name_of(node, source);
    push_named(
        out,
        kind,
        scope,
        &name,
        node,
        source,
        node.child_by_field_name("name"),
    )
}

fn push_named(
    out: &mut Vec<Symbol>,
    kind: Kind,
    scope: &[String],
    name: &str,
    node: &Node<'_>,
    source: &[u8],
    skip: Option<Node<'_>>,
) -> String {
    let mut qualified = scope.to_vec();
    qualified.push(name.to_string());
    let qualified = qualified.join("::");

    let (fingerprint, sketch) = fingerprint(*node, source, skip);

    out.push(Symbol {
        kind,
        name: qualified.clone(),
        start_line: node.start_position().row + 1,
        end_line: node.end_position().row + 1,
        fingerprint,
        sketch,
    });

    qualified
}

fn name_of(node: &Node<'_>, source: &[u8]) -> String {
    node.child_by_field_name("name")
        .and_then(|name| name.utf8_text(source).ok())
        .unwrap_or("<anonymous>")
        .to_string()
}

fn impl_name(node: &Node<'_>, source: &[u8]) -> String {
    let target = node
        .child_by_field_name("type")
        .and_then(|name| name.utf8_text(source).ok())
        .unwrap_or("<anonymous>");

    match node
        .child_by_field_name("trait")
        .and_then(|name| name.utf8_text(source).ok())
    {
        Some(trait_name) => format!("{trait_name} for {target}"),
        None => target.to_string(),
    }
}

/// Hashes the tokens of a node, skipping comments and, optionally, its name.
///
/// The name is left out so that a renamed function keeps its fingerprint: that is
/// what turns a rename into a rename instead of a removal plus an addition. The
/// sketch is built from the same tokens, so it also survives a rename, and it
/// survives an edit, which the fingerprint does not.
fn fingerprint(node: Node<'_>, source: &[u8], skip: Option<Node<'_>>) -> ([u8; 32], Vec<u64>) {
    let mut tokens = Vec::new();
    let mut hashes = Vec::new();
    collect(
        node,
        source,
        skip.map(|node| node.id()),
        &mut tokens,
        &mut hashes,
    );
    (
        *blake3::hash(&tokens).as_bytes(),
        similarity::sketch(hashes),
    )
}

fn collect(
    node: Node<'_>,
    source: &[u8],
    skip: Option<usize>,
    out: &mut Vec<u8>,
    hashes: &mut Vec<u64>,
) {
    if skip == Some(node.id()) {
        return;
    }
    if matches!(node.kind(), "line_comment" | "block_comment") {
        return;
    }

    if node.child_count() == 0 {
        let token = &source[node.byte_range()];
        out.extend_from_slice(token);
        out.push(b' ');
        let digest = blake3::hash(token);
        let mut head = [0u8; 8];
        head.copy_from_slice(&digest.as_bytes()[..8]);
        hashes.push(u64::from_le_bytes(head));
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect(child, source, skip, out, hashes);
    }
}

/// Collects the calls inside one function, keeping only those that resolve to a
/// symbol declared in the same file.
fn collect_calls(
    node: Node<'_>,
    source: &[u8],
    caller: &str,
    scope: &str,
    table: &HashSet<&str>,
    links: &mut Vec<Link>,
    calls: &mut Vec<Call>,
) {
    if node.kind() == "call_expression" {
        if let Some(function) = node.child_by_field_name("function") {
            if let Some(callee) = callee_name(function, source) {
                let line = node.start_position().row + 1;
                match resolve(&callee, scope, table) {
                    Some(to) => links.push(Link {
                        from: caller.to_string(),
                        to,
                        line,
                    }),
                    None => {
                        // A bare name may come from an import: leave it for the
                        // repository pass, which knows the other files.
                        if !callee.contains("::") && !callee.contains('.') {
                            calls.push(Call {
                                from: caller.to_string(),
                                name: callee,
                                line,
                            });
                        }
                    }
                }
            }
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_calls(child, source, caller, scope, table, links, calls);
    }
}

/// Collects every `use` declaration of a file.
fn collect_imports(node: Node<'_>, source: &[u8], out: &mut Vec<Import>) {
    if node.kind() == "use_declaration" {
        if let Some(argument) = node.child_by_field_name("argument") {
            collect_use_tree(argument, source, "", out);
        }
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_imports(child, source, out);
    }
}

fn collect_use_tree(node: Node<'_>, source: &[u8], prefix: &str, out: &mut Vec<Import>) {
    let text = |node: Node<'_>| node.utf8_text(source).unwrap_or("").to_string();

    match node.kind() {
        "identifier" | "scoped_identifier" => {
            let name = text(node);
            out.push(Import {
                local: last_segment(&name).to_string(),
                path: join(prefix, &name),
            });
        }
        "scoped_use_list" => {
            let base = node
                .child_by_field_name("path")
                .map_or_else(|| prefix.to_string(), |path| join(prefix, &text(path)));
            if let Some(list) = node.child_by_field_name("list") {
                collect_use_tree(list, source, &base, out);
            }
        }
        "use_list" => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_use_tree(child, source, prefix, out);
            }
        }
        "use_as_clause" => {
            let path = node
                .child_by_field_name("path")
                .map_or_else(String::new, text);
            let local = node
                .child_by_field_name("alias")
                .map_or_else(|| last_segment(&path).to_string(), text);
            out.push(Import {
                local,
                path: join(prefix, &path),
            });
        }
        _ => {}
    }
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}::{name}")
    }
}

fn last_segment(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

fn callee_name(node: Node<'_>, source: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" | "scoped_identifier" | "field_expression" => {
            node.utf8_text(source).ok().map(ToString::to_string)
        }
        "generic_function" => node
            .child_by_field_name("function")
            .and_then(|function| callee_name(function, source)),
        _ => None,
    }
}

/// Resolves a callee written in the source against the symbols of this file.
///
/// `self.method()` is a method of the enclosing impl; `Type::method` must exist
/// verbatim; a bare `name` is looked for in the enclosing impl first, then at the
/// top level. Anything reached through a variable is dropped: this file cannot
/// tell what type it holds, and a wrong edge is worse than no edge.
fn resolve(callee: &str, scope: &str, table: &HashSet<&str>) -> Option<String> {
    let callee = callee.strip_prefix("self.").unwrap_or(callee);

    if callee.contains('.') {
        return None;
    }
    if callee.contains("::") {
        return table.contains(callee).then(|| callee.to_string());
    }
    if !scope.is_empty() {
        let qualified = format!("{scope}::{callee}");
        if table.contains(qualified.as_str()) {
            return Some(qualified);
        }
    }

    table.contains(callee).then(|| callee.to_string())
}
