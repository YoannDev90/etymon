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
