//! The register of grammars that are not compiled in has to stay true.
//!
//! `docs/GRAMMARS.md` names the crate that would bring each missing language, and a
//! crate it names must not already be a dependency: when one is added, the row moves
//! to `docs/LANGUAGES.md` and out of the table. The prose also states how many
//! grammars are compiled in, which is a number the code knows.

use etymon_semantic::tree::LANGUAGES;

const REGISTER: &str = include_str!("../../../docs/GRAMMARS.md");
const MANIFEST: &str = include_str!("../Cargo.toml");

/// The crates the register names, one per language.
fn crates() -> Vec<String> {
    let mut found = Vec::new();
    for line in REGISTER.lines() {
        if !line.starts_with("- **") {
            continue;
        }
        // "- **Language** — `crate` version, licence, `extensions` (note)"
        for span in line.split('`').skip(1).step_by(2) {
            if span.starts_with("tree-sitter-") {
                found.push(span.to_string());
                break;
            }
        }
    }
    found
}

#[test]
fn every_crate_in_the_register_is_a_grammar_crate_not_a_dependency() {
    let found = crates();
    assert!(found.len() >= 60, "the register lost its list: {found:?}");

    for name in &found {
        assert!(
            name.starts_with("tree-sitter-")
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
            "{name} is not shaped like a grammar crate"
        );
        for line in MANIFEST.lines() {
            let pinned = line.trim_start().starts_with(name)
                && line.contains('=')
                && line.trim_start()[name.len()..].starts_with(char::is_whitespace);
            assert!(
                !pinned,
                "{name} is in Cargo.toml already: its row belongs in docs/LANGUAGES.md"
            );
        }
    }

    let mut sorted = found.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        found.len(),
        "a crate is named twice: {found:?}"
    );
}

#[test]
fn the_register_counts_what_is_compiled_in() {
    let count = LANGUAGES.len();
    let stated = format!("{count} tree-sitter");
    assert!(
        REGISTER.contains(&stated),
        "docs/GRAMMARS.md should say {stated:?}, and LANGUAGES has {count}"
    );
}
