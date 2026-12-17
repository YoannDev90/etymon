//! One fingerprint for every tree-sitter grammar.

use tree_sitter::Node;

use crate::similarity;

/// Hashes the tokens of a node, skipping comments and, optionally, its name.
///
/// The name is left out so that a renamed symbol keeps its fingerprint: that is
/// what turns a rename into a rename instead of a removal plus an addition. The
/// sketch is built from the same tokens, so it also survives a rename, and it
/// survives an edit, which the fingerprint does not.
pub(crate) fn fingerprint(
    node: Node<'_>,
    source: &[u8],
    skip: Option<Node<'_>>,
) -> ([u8; 32], Vec<u64>) {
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
    if node.kind().contains("comment") {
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

/// The declaration prefix before the body, with the name replaced by `$`.
///
/// A rename does not change the signature and a body edit does not either: the
/// name is a placeholder and the body is not read. Comments are dropped and the
/// tokens are joined by one space, so layout is irrelevant.
pub(crate) fn signature(node: Node<'_>, source: &[u8], name: Option<Node<'_>>) -> String {
    let body = body_child(node);
    let mut tokens = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if body.is_some_and(|body| body.id() == child.id()) {
            break;
        }
        collect_signature(child, source, name.map(|name| name.id()), &mut tokens);
    }
    tokens.join(" ")
}

fn body_child(node: Node<'_>) -> Option<Node<'_>> {
    if let Some(body) = node.child_by_field_name("body") {
        return Some(body);
    }
    const BODY_KINDS: &[&str] = &[
        "block",
        "statement_block",
        "compound_statement",
        "declaration_list",
        "field_declaration_list",
        "enum_variant_list",
        "class_body",
        "interface_body",
        "enum_body",
        "object_body",
        "template_body",
        "function_body",
        "body_statement",
        "do_block",
    ];
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .find(|child| BODY_KINDS.contains(&child.kind()))
}

fn collect_signature(node: Node<'_>, source: &[u8], name: Option<usize>, out: &mut Vec<String>) {
    if name == Some(node.id()) {
        out.push("$".to_string());
        return;
    }
    if node.kind().contains("comment") {
        return;
    }
    if node.child_count() == 0 {
        let text = String::from_utf8_lossy(&source[node.byte_range()]).into_owned();
        if !text.is_empty() {
            out.push(text);
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_signature(child, source, name, out);
    }
}
