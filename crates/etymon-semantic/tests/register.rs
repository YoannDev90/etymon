//! The page is rendered from the register, and the register has to stay true.
//!
//! `docs/grammars.toml` is the source of truth and `docs/GRAMMARS.md` is the page a
//! reader opens. The block between the markers is generated: when the data changes,
//! the page is stale until it is re-rendered, and this test says so.
//!
//! ```text
//! ETYMON_WRITE_DOCS=1 cargo test -p etymon-semantic --test register
//! ```

use std::fmt::Write as _;
use std::path::Path;

use etymon_semantic::Grammar;
use etymon_semantic::register::{Readiness, Register};
use etymon_semantic::tree::LANGUAGES;

const PAGE: &str = include_str!("../../../docs/GRAMMARS.md");
const MANIFEST: &str = include_str!("../Cargo.toml");
const START: &str = "<!-- register:start -->";
const END: &str = "<!-- register:end -->";

/// The page, as the register renders it: counts, then one section per kind.
fn render(register: &Register) -> String {
    let mut text = String::new();
    let _ = writeln!(
        text,
        "{} languages, checked {}. {} addable today, {} whose declarations would be",
        register.grammars.len(),
        register.checked,
        register.count(Readiness::Ready),
        register.count(Readiness::Declarations),
    );
    let _ = writeln!(
        text,
        "written by hand, {} whose link to tree-sitter 0.25 comes first, {} that would be",
        register.count(Readiness::LinkToCheck),
        register.count(Readiness::Data),
    );
    let _ = writeln!(
        text,
        "parsed with nothing to index, and {} with no crate at all.",
        register.count(Readiness::NoCrate),
    );

    for readiness in Readiness::ALL {
        let group = register.group(readiness);
        if group.is_empty() {
            continue;
        }
        let _ = writeln!(
            text,
            "\n### {} ({})\n\n{}\n",
            readiness.heading(),
            group.len(),
            wrap(readiness.what(), 88)
        );
        for grammar in group {
            let _ = writeln!(text, "{}", entry(grammar));
        }
    }
    text
}

/// One language, as a line: name, crate, version, licence, extensions, note.
fn entry(grammar: &Grammar) -> String {
    let mut line = match (grammar.crate_name(), grammar.version.as_deref()) {
        (Some(name), Some(version)) => format!(
            "- **{}** — `{name}` {version}, {}, `{}`",
            grammar.language,
            grammar.licence.as_deref().unwrap_or("—"),
            grammar.extensions_list()
        ),
        _ => format!(
            "- **{}** — nothing published; it would read `{}`",
            grammar.language,
            grammar.extensions_list()
        ),
    };
    if let Some(note) = grammar.note.as_deref() {
        let _ = write!(line, " ({note})");
    }
    line
}

/// Wraps a paragraph at the width the rest of the docs use.
fn wrap(text: &str, width: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.len() + 1 + word.len() > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines.join("\n")
}

/// What the page holds between the markers.
fn between(text: &str) -> &str {
    let start = text
        .find(START)
        .expect("docs/GRAMMARS.md lost its register:start marker")
        + START.len();
    let end = text
        .find(END)
        .expect("docs/GRAMMARS.md lost its register:end marker");
    &text[start..end]
}

#[test]
fn the_page_is_what_the_register_renders() {
    let register = Register::builtin().expect("the register the build carries");
    let rendered = render(&register);
    let current = between(PAGE);

    if std::env::var("ETYMON_WRITE_DOCS").is_ok_and(|value| value == "1") {
        // Splice by index: the block can be empty on the first render, and replacing an
        // empty needle would scatter the text between every character of the page.
        let start = PAGE.find(START).expect("start marker") + START.len();
        let end = PAGE.find(END).expect("end marker");
        let page = format!(
            "{}\n{}\n{}",
            &PAGE[..start],
            rendered.trim_end(),
            &PAGE[end..]
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        std::fs::write(root.join("docs/GRAMMARS.md"), page).expect("write the page");
        return;
    }

    assert_eq!(
        current.trim(),
        rendered.trim(),
        "docs/GRAMMARS.md is stale: run \
         ETYMON_WRITE_DOCS=1 cargo test -p etymon-semantic --test register"
    );
}

#[test]
fn no_grammar_in_the_register_is_compiled_in() {
    let register = Register::builtin().expect("the register the build carries");
    assert!(
        !register.grammars.is_empty(),
        "the register lost its entries"
    );

    for grammar in &register.grammars {
        let Some(name) = grammar.crate_name() else {
            continue;
        };
        for line in MANIFEST.lines() {
            let trimmed = line.trim_start();
            let pinned = trimmed.starts_with(name)
                && trimmed[name.len()..].starts_with(char::is_whitespace)
                && trimmed.contains('=');
            assert!(
                !pinned,
                "{name} is a dependency already: its entry belongs in docs/LANGUAGES.md"
            );
        }
    }
}

#[test]
fn the_page_counts_what_is_compiled_in() {
    let stated = format!("{} tree-sitter", LANGUAGES.len());
    assert!(
        PAGE.contains(&stated),
        "docs/GRAMMARS.md should say {stated:?}, and LANGUAGES has {}",
        LANGUAGES.len()
    );
}

#[test]
fn a_register_with_a_typo_or_a_duplicate_is_refused() {
    let typo = r#"
checked = "2026-12-31"

[[grammar]]
language = "R"
crate = "tree-sitter-r"
version = "1.3.0"
licence = "MIT"
extensions = ["r"]
tags = true
lnks = true
"#;
    assert!(Register::parse(typo).is_err(), "an unknown field is a typo");

    let twice = r#"
checked = "2026-12-31"

[[grammar]]
language = "R"
crate = "tree-sitter-r"
version = "1.3.0"
licence = "MIT"
extensions = ["r"]

[[grammar]]
language = "R"
extensions = ["r"]
"#;
    assert!(Register::parse(twice).is_err(), "a language cannot repeat");

    let incomplete = r#"
checked = "2026-12-31"

[[grammar]]
language = "R"
crate = "tree-sitter-r"
extensions = ["r"]
"#;
    assert!(
        Register::parse(incomplete).is_err(),
        "a crate needs its version and licence"
    );

    let shapeless = r#"
checked = "2026-12-31"

[[grammar]]
language = "R"
crate = "Rust"
version = "1.3.0"
licence = "MIT"
extensions = ["r"]
"#;
    assert!(
        Register::parse(shapeless).is_err(),
        "that is not a crate name"
    );
}

#[test]
fn an_extension_finds_the_crate_that_would_read_it() {
    let register = Register::builtin().expect("the register the build carries");

    let nix = register.for_extension(".nix").expect("nix is registered");
    assert_eq!(nix.crate_name(), Some("tree-sitter-nix"));
    assert_eq!(nix.readiness(), Readiness::Ready);

    // `.R` and `.r` are the same extension; `.rs` is compiled in and must not appear.
    assert_eq!(
        register
            .for_extension("R")
            .map(|grammar| grammar.language.as_str()),
        Some("R")
    );
    assert!(register.for_extension("rs").is_none());
}
