//! Reading Rust, and following what moved.

use etymon_semantic::{Change, Extract, Kind, Link, Rust, SemanticExtractor, Symbol, compare};

const SOURCE: &str = "\
struct Parser {
    depth: usize,
}

impl Parser {
    fn new() -> Self {
        Self { depth: 0 }
    }

    fn parse(&mut self, source: &str) -> usize {
        source.len()
    }
}

fn main() {
    let mut parser = Parser::new();
    parser.parse(\"hello\");
}
";

fn extract(source: &str) -> Vec<Symbol> {
    Rust.extract(source.as_bytes()).expect("extract").symbols
}

fn named<'a>(symbols: &'a [Symbol], name: &str) -> &'a Symbol {
    symbols
        .iter()
        .find(|symbol| symbol.name == name)
        .unwrap_or_else(|| {
            panic!(
                "no symbol {name:?} in {:?}",
                symbols.iter().map(|s| &s.name).collect::<Vec<_>>()
            )
        })
}

#[test]
fn the_declarations_of_a_file_are_found() {
    let symbols = extract(SOURCE);

    assert_eq!(named(&symbols, "Parser").kind, Kind::Struct);
    assert_eq!(named(&symbols, "Parser").start_line, 1);
    assert_eq!(named(&symbols, "Parser::new").kind, Kind::Method);
    assert_eq!(named(&symbols, "Parser::parse").kind, Kind::Method);
    assert_eq!(named(&symbols, "main").kind, Kind::Function);
    assert!(
        symbols
            .iter()
            .any(|symbol| symbol.name == "Parser" && symbol.kind == Kind::Impl)
    );
}

#[test]
fn an_extract_round_trips() {
    let extract = Rust.extract(SOURCE.as_bytes()).expect("extract");
    let decoded = Extract::decode(&extract.encode().expect("encode")).expect("decode");
    assert_eq!(decoded, extract);
}

#[test]
fn comments_and_layout_do_not_change_the_fingerprint() {
    let plain = "fn walk(x: usize) -> usize { x + 1 }\n";
    let noisy = "\
// a comment that says nothing
fn walk(x: usize) -> usize {
    /* nor does this one */
    x   +   1
}
";

    let before = extract(plain);
    let after = extract(noisy);
    assert_eq!(before[0].fingerprint, after[0].fingerprint);
}

#[test]
fn a_rename_keeps_the_fingerprint() {
    let before = extract("fn walk(x: usize) -> usize { x + 1 }\n");
    let after = extract("fn traverse(x: usize) -> usize { x + 1 }\n");
    assert_eq!(before[0].fingerprint, after[0].fingerprint);
    assert_ne!(before[0].name, after[0].name);
}

#[test]
fn a_changed_body_changes_the_fingerprint() {
    let before = extract("fn walk(x: usize) -> usize { x + 1 }\n");
    let after = extract("fn walk(x: usize) -> usize { x + 2 }\n");
    assert_ne!(before[0].fingerprint, after[0].fingerprint);
}

fn symbol(name: &str, fingerprint: u8) -> Symbol {
    Symbol {
        kind: Kind::Function,
        name: name.to_string(),
        start_line: 1,
        end_line: 1,
        fingerprint: [fingerprint; 32],
        sketch: Vec::new(),
        signature: String::new(),
    }
}

fn one(path: &str, symbol: Symbol) -> etymon_semantic::Symbols {
    let mut symbols = etymon_semantic::Symbols::new();
    symbols.insert(path.to_string(), vec![symbol]);
    symbols
}

#[test]
fn a_symbol_that_changed_file_is_reported_as_moved() {
    let before = one("src/lib.rs", symbol("walk", 1));
    let after = one("src/walk.rs", symbol("walk", 1));

    match compare(&before, &after).as_slice() {
        [Change::Moved { from, to, .. }] => {
            assert_eq!(from, "src/lib.rs");
            assert_eq!(to, "src/walk.rs");
        }
        other => panic!("expected a move, got {other:?}"),
    }
}

#[test]
fn a_symbol_with_another_name_in_place_is_reported_as_renamed() {
    let before = one("src/lib.rs", symbol("walk", 1));
    let after = one("src/lib.rs", symbol("traverse", 1));

    match compare(&before, &after).as_slice() {
        [Change::Renamed { from, to, .. }] => {
            assert_eq!(from, "walk");
            assert_eq!(to, "traverse");
        }
        other => panic!("expected a rename, got {other:?}"),
    }
}

#[test]
fn a_symbol_with_another_body_is_reported_as_modified() {
    let before = one("src/lib.rs", symbol("walk", 1));
    let after = one("src/lib.rs", symbol("walk", 2));

    match compare(&before, &after).as_slice() {
        [Change::Modified { path, .. }] => assert_eq!(path, "src/lib.rs"),
        other => panic!("expected a modification, got {other:?}"),
    }
}

#[test]
fn untouched_symbols_are_not_reported() {
    let before = one("src/lib.rs", symbol("walk", 1));
    let after = one("src/lib.rs", symbol("walk", 1));
    assert!(compare(&before, &after).is_empty());
}

#[test]
fn additions_and_removals_are_told_apart() {
    let before = one("src/lib.rs", symbol("walk", 1));
    let after = one("src/lib.rs", symbol("run", 2));

    let changes = compare(&before, &after);
    assert!(
        changes
            .iter()
            .any(|change| matches!(change, Change::Added { .. }))
    );
    assert!(
        changes
            .iter()
            .any(|change| matches!(change, Change::Removed { .. }))
    );
}

#[test]
fn a_module_declaration_is_not_confused_with_a_function_of_the_same_name() {
    let mut before = etymon_semantic::Symbols::new();
    before.insert("src/lib.rs".to_string(), vec![symbol("walk", 1)]);

    let mut module = symbol("walk", 2);
    module.kind = Kind::Module;
    let mut after = etymon_semantic::Symbols::new();
    after.insert("src/lib.rs".to_string(), vec![module]);

    let changes = compare(&before, &after);
    assert!(
        changes
            .iter()
            .all(|change| !matches!(change, Change::Modified { .. })),
        "{changes:?}"
    );
}

#[test]
fn a_function_that_moved_and_changed_is_still_recognised() {
    let before = extract(
        "pub fn walk(input: &str) -> usize {\n    let mut total = 0;\n    for byte in input.bytes() {\n        total += byte as usize;\n    }\n    total\n}\n",
    );
    let after = extract(
        "pub fn walk(input: &str) -> usize {\n    let mut total = 1;\n    for byte in input.bytes() {\n        total += byte as usize;\n    }\n    total\n}\n",
    );

    assert_ne!(before[0].fingerprint, after[0].fingerprint);
    assert!(
        etymon_semantic::similarity::jaccard(&before[0].sketch, &after[0].sketch)
            >= etymon_semantic::similarity::THRESHOLD
    );
}

#[test]
fn a_move_with_an_edit_is_reported_as_moved() {
    let before = one(
        "src/lib.rs",
        extract("pub fn walk(input: &str) -> usize {\n    let mut total = 0;\n    for byte in input.bytes() {\n        total += byte as usize;\n    }\n    total\n}\n")[0].clone(),
    );
    let after = one(
        "src/walk.rs",
        extract("pub fn walk(input: &str) -> usize {\n    let mut total = 1;\n    for byte in input.bytes() {\n        total += byte as usize;\n    }\n    total\n}\n")[0].clone(),
    );

    match compare(&before, &after).as_slice() {
        [
            Change::Shifted {
                from_path,
                to_path,
                similarity,
                ..
            },
        ] => {
            assert_eq!(from_path, "src/lib.rs");
            assert_eq!(to_path, "src/walk.rs");
            assert!(*similarity >= etymon_semantic::similarity::THRESHOLD);
        }
        other => panic!("expected a shift, got {other:?}"),
    }
}

#[test]
fn unrelated_symbols_are_not_paired() {
    let before = one(
        "src/lib.rs",
        extract("pub fn walk(input: &str) -> usize {\n    let mut total = 0;\n    for byte in input.bytes() {\n        total += byte as usize;\n    }\n    total\n}\n")[0].clone(),
    );
    let after = one(
        "src/other.rs",
        extract("pub struct Config {\n    name: String,\n    retries: usize,\n    verbose: bool,\n    timeout: u64,\n}\n")[0].clone(),
    );

    let changes = compare(&before, &after);
    assert!(
        !changes
            .iter()
            .any(|change| matches!(change, Change::Shifted { .. })),
        "{changes:?}"
    );
}

fn links(source: &str) -> Vec<Link> {
    Rust.extract(source.as_bytes()).expect("extract").links
}

#[test]
fn a_call_to_a_symbol_of_the_same_file_is_linked() {
    let found =
        links("fn helper() -> usize {\n    1\n}\n\nfn main() {\n    let _ = helper();\n}\n");

    assert_eq!(
        found,
        vec![Link {
            from: "main".to_string(),
            to: "helper".to_string(),
            line: 6,
        }]
    );
}

#[test]
fn a_call_through_self_resolves_to_the_enclosing_impl() {
    let found = links(
        "struct Parser;\n\nimpl Parser {\n    fn a(&self) {\n        self.b();\n    }\n\n    fn b(&self) {}\n}\n",
    );

    assert_eq!(
        found,
        vec![Link {
            from: "Parser::a".to_string(),
            to: "Parser::b".to_string(),
            line: 5,
        }]
    );
}

#[test]
fn a_qualified_call_resolves_when_the_target_is_in_the_file() {
    let found = links(
        "struct Parser;\n\nimpl Parser {\n    fn new() -> Self {\n        Self\n    }\n}\n\nfn main() {\n    let _ = Parser::new();\n}\n",
    );

    assert_eq!(
        found,
        vec![Link {
            from: "main".to_string(),
            to: "Parser::new".to_string(),
            line: 10,
        }]
    );
}

#[test]
fn a_call_through_a_variable_is_dropped() {
    let found = links("fn helper() {}\n\nfn main(parser: Parser) {\n    parser.helper();\n}\n");
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_call_to_something_defined_elsewhere_is_dropped() {
    let found =
        links("fn main() {\n    println!(\"hi\");\n    std::mem::swap(&mut 1, &mut 2);\n}\n");
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn imports_are_recorded_with_the_name_they_introduce() {
    let extract = Rust
        .extract(
            b"use crate::parse::tokenize;\nuse crate::render::{render, paint};\nuse crate::parse as p;\n",
        )
        .expect("extract");

    let pairs: Vec<(&str, &str)> = extract
        .imports
        .iter()
        .map(|import| (import.local.as_str(), import.path.as_str()))
        .collect();

    assert!(
        pairs.contains(&("tokenize", "crate::parse::tokenize")),
        "{pairs:?}"
    );
    assert!(
        pairs.contains(&("render", "crate::render::render")),
        "{pairs:?}"
    );
    assert!(
        pairs.contains(&("paint", "crate::render::paint")),
        "{pairs:?}"
    );
    assert!(pairs.contains(&("p", "crate::parse")), "{pairs:?}");
}

#[test]
fn a_bare_call_that_the_file_cannot_resolve_is_kept_as_a_candidate() {
    let extract = Rust
        .extract(b"use crate::tokenize;\n\nfn main() {\n    tokenize(\"hello\");\n}\n")
        .expect("extract");

    assert!(extract.links.is_empty(), "{:?}", extract.links);
    assert_eq!(
        extract.calls,
        vec![etymon_semantic::Call {
            from: "main".to_string(),
            name: "tokenize".to_string(),
            line: 4,
        }]
    );
}

#[test]
fn a_qualified_call_that_the_file_cannot_resolve_is_not_a_candidate() {
    let extract = Rust
        .extract(b"fn main() {\n    std::mem::swap(&mut 1, &mut 2);\n}\n")
        .expect("extract");

    assert!(extract.calls.is_empty(), "{:?}", extract.calls);
}

#[test]
fn identical_bodies_do_not_rotate_the_names() {
    let mut before = etymon_semantic::Symbols::new();
    let mut after = etymon_semantic::Symbols::new();

    before.insert(
        "lib.rs".to_string(),
        etymon_semantic::Rust
            .extract(b"fn a() {}\nfn b() {}\nfn c() {}\n")
            .expect("extract")
            .symbols,
    );
    after.insert(
        "lib.rs".to_string(),
        etymon_semantic::Rust
            .extract(b"fn a() { 1 }\nfn b() {}\nfn c() {}\n")
            .expect("extract")
            .symbols,
    );

    let changes = etymon_semantic::compare(&before, &after);
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert!(
        matches!(&changes[0], etymon_semantic::Change::Modified { symbol, .. } if symbol.name == "a"),
        "{changes:?}"
    );
}

#[test]
fn a_call_inside_a_macro_is_linked() {
    let found = links(
        "fn helper() -> usize {\n    1\n}\n\nfn main() {\n    println!(\"{}\", helper());\n}\n",
    );

    assert_eq!(
        found,
        vec![Link {
            from: "main".to_string(),
            to: "helper".to_string(),
            line: 6,
        }]
    );
}

#[test]
fn a_method_call_through_a_typed_parameter_is_linked() {
    let found = links(
        "struct Parser;\n\nimpl Parser {\n    fn parse(&self) {}\n}\n\nfn run(parser: &Parser) {\n    parser.parse();\n}\n",
    );

    assert_eq!(
        found,
        vec![Link {
            from: "run".to_string(),
            to: "Parser::parse".to_string(),
            line: 8,
        }]
    );
}

#[test]
fn a_method_call_through_an_inferred_local_is_linked() {
    let found = links(
        "struct Parser;\n\nimpl Parser {\n    fn new() -> Self {\n        Self\n    }\n\n    fn parse(&self) {}\n}\n\nfn main() {\n    let parser = Parser::new();\n    parser.parse();\n}\n",
    );

    assert_eq!(
        found,
        vec![
            Link {
                from: "main".to_string(),
                to: "Parser::new".to_string(),
                line: 12,
            },
            Link {
                from: "main".to_string(),
                to: "Parser::parse".to_string(),
                line: 13,
            },
        ]
    );
}

#[test]
fn a_method_call_inside_a_macro_uses_the_local_type() {
    let found = links(
        "struct Parser;\n\nimpl Parser {\n    fn parse(&self) {}\n}\n\nfn main() {\n    let parser = Parser;\n    println!(\"{}\", parser.parse());\n}\n",
    );

    assert!(
        found.contains(&Link {
            from: "main".to_string(),
            to: "Parser::parse".to_string(),
            line: 9,
        }),
        "{found:?}"
    );
}

#[test]
fn a_receiver_bound_to_two_types_is_dropped() {
    let found = links(
        "struct A;\nstruct B;\n\nimpl A {\n    fn go(&self) {}\n}\n\nimpl B {\n    fn go(&self) {}\n}\n\nfn run(flag: bool) {\n    let value = A;\n    if flag {\n        let value = B;\n        value.go();\n    }\n    value.go();\n}\n",
    );

    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_call_through_the_impl_type_resolves_to_the_enclosing_impl() {
    let found = links(
        "struct Parser;\n\nimpl Parser {\n    fn new() -> Self {\n        Self\n    }\n\n    fn build() -> Self {\n        Self::new()\n    }\n}\n",
    );

    assert_eq!(
        found,
        vec![Link {
            from: "Parser::build".to_string(),
            to: "Parser::new".to_string(),
            line: 9,
        }]
    );
}

#[test]
fn a_call_written_as_a_path_from_the_crate_root_is_kept() {
    let extract = Rust
        .extract(
            b"fn main() {\n    crate::parse::tokenize(\"x\");\n    super::helper();\n    self::sibling();\n    other::crate_::call();\n}\n",
        )
        .expect("extract");

    assert!(extract.links.is_empty(), "{:?}", extract.links);
    assert_eq!(
        extract.calls,
        vec![
            etymon_semantic::Call {
                from: "main".to_string(),
                name: "crate::parse::tokenize".to_string(),
                line: 2,
            },
            etymon_semantic::Call {
                from: "main".to_string(),
                name: "super::helper".to_string(),
                line: 3,
            },
            etymon_semantic::Call {
                from: "main".to_string(),
                name: "self::sibling".to_string(),
                line: 4,
            },
        ]
    );
}

#[test]
fn an_extract_round_trips_the_signature() {
    let symbol = Symbol::new(
        Kind::Function,
        "parse".to_string(),
        1,
        3,
        [7; 32],
        vec![1, 2],
        "pub fn $ ( input : & str ) -> usize".to_string(),
    );
    let extract = Extract {
        language: "rust".to_string(),
        symbols: vec![symbol.clone()],
        links: Vec::new(),
        imports: Vec::new(),
        calls: Vec::new(),
    };
    let encoded = extract.encode().expect("encode");
    let decoded = Extract::decode(&encoded).expect("decode");
    assert_eq!(decoded.symbols[0].signature, symbol.signature);
}

#[test]
fn a_version_3_extract_is_refused() {
    let bytes = b"symbols\t3\nlanguage\trust\ncount\t0\nlinks\t0\nimports\t0\ncalls\t0\n\n";
    assert!(Extract::decode(bytes).is_err());
}

#[test]
fn a_parameter_change_is_a_signature_change() {
    let old = one(
        "src/lib.rs",
        Symbol::new(
            Kind::Function,
            "parse".to_string(),
            1,
            1,
            [1; 32],
            Vec::new(),
            "fn $ ( x : i32 ) -> i32".to_string(),
        ),
    );
    let new = one(
        "src/lib.rs",
        Symbol::new(
            Kind::Function,
            "parse".to_string(),
            1,
            1,
            [2; 32],
            Vec::new(),
            "fn $ ( x : i32 , y : i32 ) -> i32".to_string(),
        ),
    );
    let changes = compare(&old, &new);
    let Change::Modified {
        signature_changed,
        from_signature,
        ..
    } = &changes[0]
    else {
        panic!("{changes:?}");
    };
    assert!(*signature_changed);
    assert!(from_signature.contains("x : i32"), "{from_signature}");
}

#[test]
fn a_body_change_is_not_a_signature_change() {
    let old = one(
        "src/lib.rs",
        Symbol::new(
            Kind::Function,
            "parse".to_string(),
            1,
            1,
            [1; 32],
            Vec::new(),
            "fn $ ( x : i32 ) -> i32".to_string(),
        ),
    );
    let new = one(
        "src/lib.rs",
        Symbol::new(
            Kind::Function,
            "parse".to_string(),
            1,
            1,
            [2; 32],
            Vec::new(),
            "fn $ ( x : i32 ) -> i32".to_string(),
        ),
    );
    let changes = compare(&old, &new);
    let Change::Modified {
        signature_changed, ..
    } = &changes[0]
    else {
        panic!("{changes:?}");
    };
    assert!(!*signature_changed);
}
