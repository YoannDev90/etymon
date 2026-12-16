//! Changes that are not edits: layout, comments and declaration order.

use std::path::Path;

use tree_sitter::{Node, Parser, Tree};

use crate::tokens;
use crate::{Error, SemanticExtractor, Symbol, for_path};

/// A change that carries no edit to the code itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Noise {
    /// Only layout and whitespace moved.
    Whitespace,
    /// Only comments changed.
    Comments,
    /// Top-level declarations were reordered.
    Reordered,
}

impl Noise {
    /// The name used on the command line and in JSON.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Whitespace => "whitespace",
            Self::Comments => "comments",
            Self::Reordered => "reordered",
        }
    }
}

/// Classifies a changed file when the change is noise rather than an edit.
///
/// `None` means the file has a real edit, is added or removed, or has no
/// extractor. A parse failure is `None` too: a broken file must not stop a diff.
#[must_use = "a noise classification is the point of the call"]
pub fn classify(path: &Path, old: &[u8], new: &[u8]) -> Option<Noise> {
    if old == new {
        return None;
    }
    let extractor = for_path(path)?;
    let grammar = extractor.grammar();
    let old_tree = parse(&grammar, old).ok()?;
    let new_tree = parse(&grammar, new).ok()?;
    let same_structure =
        structure_hash(old_tree.root_node()) == structure_hash(new_tree.root_node());

    let old_code = tokens::fingerprint(old_tree.root_node(), old, None).0;
    let new_code = tokens::fingerprint(new_tree.root_node(), new, None).0;
    if old_code == new_code {
        // The token stream is blind to nesting: in an indentation-sensitive
        // language, moving a statement into a block leaves the token order
        // unchanged. A structural change is a real edit, not layout.
        if !same_structure {
            return None;
        }
        let old_comments = comment_hash(old_tree.root_node(), old);
        let new_comments = comment_hash(new_tree.root_node(), new);
        return Some(if old_comments == new_comments {
            Noise::Whitespace
        } else {
            Noise::Comments
        });
    }

    if !same_structure {
        return None;
    }
    let old_symbols = extractor.extract(old).ok()?.symbols;
    let new_symbols = extractor.extract(new).ok()?.symbols;
    reordered(&old_symbols, &new_symbols).then_some(Noise::Reordered)
}

/// Hashes the shape of a subtree, ignoring the order of its siblings.
///
/// A reordered declaration list has the same shape, so this hash still matches
/// it; a statement moved between blocks has a different one, so it does not.
fn structure_hash(node: Node<'_>) -> [u8; 32] {
    let mut children = Vec::new();
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind().contains("comment") {
            continue;
        }
        children.push(structure_hash(child));
    }
    children.sort_unstable();

    let mut hasher = blake3::Hasher::new();
    hasher.update(node.kind().as_bytes());
    hasher.update(&(children.len() as u64).to_le_bytes());
    for child in &children {
        hasher.update(child);
    }
    *hasher.finalize().as_bytes()
}

fn parse(grammar: &tree_sitter::Language, source: &[u8]) -> Result<Tree, Error> {
    let mut parser = Parser::new();
    parser
        .set_language(grammar)
        .map_err(|error| Error::Parse(error.to_string()))?;
    parser
        .parse(source, None)
        .ok_or_else(|| Error::Parse("no tree".to_string()))
}

fn comment_hash(root: Node<'_>, source: &[u8]) -> [u8; 32] {
    let mut bytes = Vec::new();
    collect_comments(root, source, &mut bytes);
    *blake3::hash(&bytes).as_bytes()
}

fn collect_comments(node: Node<'_>, source: &[u8], out: &mut Vec<u8>) {
    if node.kind().contains("comment") {
        out.extend_from_slice(&source[node.byte_range()]);
        out.push(0);
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_comments(child, source, out);
    }
}

/// Whether the same top-level declarations appear in a different order.
fn reordered(old: &[Symbol], new: &[Symbol]) -> bool {
    let top = |symbols: &[Symbol]| {
        symbols
            .iter()
            .filter(|symbol| !symbol.name.contains("::"))
            .map(|symbol| (symbol.fingerprint, symbol.name.clone(), symbol.kind))
            .collect::<Vec<_>>()
    };
    let old = top(old);
    let new = top(new);
    if old.len() != new.len() || old == new {
        return false;
    }
    let mut old_sorted = old;
    let mut new_sorted = new;
    old_sorted.sort();
    new_sorted.sort();
    old_sorted == new_sorted
}

#[cfg(test)]
mod tests {
    use super::{Noise, classify};
    use std::path::Path;

    fn rust(old: &str, new: &str) -> Option<Noise> {
        classify(Path::new("src/lib.rs"), old.as_bytes(), new.as_bytes())
    }

    #[test]
    fn layout_only_is_whitespace() {
        assert_eq!(
            rust("fn main() {\n    1\n}\n", "fn main() {\n\n    1\n}\n"),
            Some(Noise::Whitespace)
        );
    }

    #[test]
    fn a_new_comment_is_comments() {
        assert_eq!(
            rust("fn main() {\n    1\n}\n", "// why\nfn main() {\n    1\n}\n"),
            Some(Noise::Comments)
        );
    }

    #[test]
    fn a_comment_and_layout_change_is_comments() {
        assert_eq!(
            rust(
                "fn main() {\n    1\n}\n",
                "// why\nfn main() {\n\n    1\n}\n"
            ),
            Some(Noise::Comments)
        );
    }

    #[test]
    fn swapping_top_level_functions_is_reordered() {
        assert_eq!(
            rust(
                "fn first() -> u8 {\n    1\n}\n\nfn second() -> u8 {\n    2\n}\n",
                "fn second() -> u8 {\n    2\n}\n\nfn first() -> u8 {\n    1\n}\n",
            ),
            Some(Noise::Reordered)
        );
    }

    #[test]
    fn a_real_edit_is_not_noise() {
        assert_eq!(
            rust("fn main() {\n    1\n}\n", "fn main() {\n    2\n}\n"),
            None
        );
    }

    #[test]
    fn a_reorder_with_an_edit_is_not_noise() {
        assert_eq!(
            rust(
                "fn first() -> u8 {\n    1\n}\n\nfn second() -> u8 {\n    2\n}\n",
                "fn second() -> u8 {\n    3\n}\n\nfn first() -> u8 {\n    1\n}\n",
            ),
            None
        );
    }

    #[test]
    fn a_python_layout_change_is_whitespace() {
        let old = "def f():\n    return 1\n";
        let new = "def f():\n\n    return 1\n";
        assert_eq!(
            classify(Path::new("f.py"), old.as_bytes(), new.as_bytes()),
            Some(Noise::Whitespace)
        );
    }

    #[test]
    fn a_python_block_move_is_not_layout() {
        assert_eq!(
            classify(
                Path::new("f.py"),
                b"def f(x):\n    if x:\n        return 1\n    return 2\n",
                b"def f(x):\n    if x:\n        return 1\n        return 2\n",
            ),
            None
        );
    }
}
