//! Rust, read with tree-sitter.

use std::path::Path;

use tree_sitter::{Node, Parser};

use crate::Error;
use crate::extractor::SemanticExtractor;
use crate::similarity;
use crate::symbol::{Extract, Kind, Symbol};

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
        walk(
            tree.root_node(),
            source,
            &mut Vec::new(),
            &mut symbols,
            false,
        );
        symbols.sort_by(|a, b| (a.start_line, &a.name).cmp(&(b.start_line, &b.name)));

        Ok(Extract {
            language: self.language().to_string(),
            symbols,
        })
    }
}

fn walk(
    node: Node<'_>,
    source: &[u8],
    scope: &mut Vec<String>,
    out: &mut Vec<Symbol>,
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
                push(out, kind, scope, &child, source);
            }
            "struct_item" => push(out, Kind::Struct, scope, &child, source),
            "enum_item" => push(out, Kind::Enum, scope, &child, source),
            "union_item" => push(out, Kind::Union, scope, &child, source),
            "trait_item" => {
                push(out, Kind::Trait, scope, &child, source);
                let name = name_of(&child, source);
                scope.push(name);
                walk(child, source, scope, out, false);
                scope.pop();
            }
            "type_item" => push(out, Kind::Type, scope, &child, source),
            "const_item" => push(out, Kind::Constant, scope, &child, source),
            "static_item" => push(out, Kind::Static, scope, &child, source),
            "macro_definition" => push(out, Kind::Macro, scope, &child, source),
            "mod_item" => {
                push(out, Kind::Module, scope, &child, source);
                if child.child_by_field_name("body").is_some() {
                    let name = name_of(&child, source);
                    scope.push(name);
                    walk(child, source, scope, out, false);
                    scope.pop();
                }
            }
            "impl_item" => {
                let name = impl_name(&child, source);
                push_named(out, Kind::Impl, scope, &name, &child, source, None);
                scope.push(name);
                walk(child, source, scope, out, true);
                scope.pop();
            }
            _ => walk(child, source, scope, out, in_impl),
        }
    }
}

fn push(out: &mut Vec<Symbol>, kind: Kind, scope: &[String], node: &Node<'_>, source: &[u8]) {
    let name = name_of(node, source);
    push_named(
        out,
        kind,
        scope,
        &name,
        node,
        source,
        node.child_by_field_name("name"),
    );
}

fn push_named(
    out: &mut Vec<Symbol>,
    kind: Kind,
    scope: &[String],
    name: &str,
    node: &Node<'_>,
    source: &[u8],
    skip: Option<Node<'_>>,
) {
    let mut qualified = scope.to_vec();
    qualified.push(name.to_string());

    let (fingerprint, sketch) = fingerprint(*node, source, skip);

    out.push(Symbol {
        kind,
        name: qualified.join("::"),
        start_line: node.start_position().row + 1,
        end_line: node.end_position().row + 1,
        fingerprint,
        sketch,
    });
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
