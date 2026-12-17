//! The declaration prefix a caller depends on.

use std::path::Path;

use etymon_semantic::{Extract, SemanticExtractor, for_path};

fn signature(source: &str, path: &str, name: &str) -> String {
    let extractor = for_path(Path::new(path)).expect("extractor");
    let extract: Extract = extractor.extract(source.as_bytes()).expect("extract");
    extract
        .symbols
        .iter()
        .find(|symbol| symbol.name == name)
        .unwrap_or_else(|| {
            panic!(
                "no {name} in {:?}",
                extract.symbols.iter().map(|s| &s.name).collect::<Vec<_>>()
            )
        })
        .signature
        .clone()
}

#[test]
fn a_rust_signature_excludes_the_body_and_the_name() {
    let sig = signature(
        "pub fn parse(input: &str) -> usize {\n    input.len()\n}\n",
        "a.rs",
        "parse",
    );
    assert_eq!(sig, "pub fn $ ( input : & str ) -> usize");
}

#[test]
fn a_python_signature_keeps_the_colon() {
    let sig = signature(
        "def parse(x: int, y: int = 1) -> int:\n    return x + y\n",
        "a.py",
        "parse",
    );
    assert_eq!(sig, "def $ ( x : int , y : int = 1 ) -> int :");
}

#[test]
fn a_go_method_signature_keeps_the_receiver() {
    let sig = signature(
        "package p\nfunc (r *Reader) Parse(s string) error {\n\treturn nil\n}\n",
        "a.go",
        "Reader::Parse",
    );
    assert_eq!(sig, "func ( r * Reader ) $ ( s string ) error");
}

#[test]
fn a_rename_keeps_the_signature() {
    let a = signature("fn a(x: i32) -> i32 { x }\n", "a.rs", "a");
    let b = signature("fn b(x: i32) -> i32 { x }\n", "a.rs", "b");
    assert_eq!(a, b);
}

#[test]
fn a_body_edit_keeps_the_signature() {
    let a = signature("fn a(x: i32) -> i32 { x }\n", "a.rs", "a");
    let b = signature("fn a(x: i32) -> i32 { x + 1 }\n", "a.rs", "a");
    assert_eq!(a, b);
}
