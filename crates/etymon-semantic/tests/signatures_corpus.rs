//! A hand-labelled corpus for declaration signatures.
//!
//! Each case is one source pair with one label: does the declaration prefix
//! change, or only the body? The labels are written by hand; the extractor is the
//! subject, not the oracle.
//!
//! The expression-bodied cases are Scala and Kotlin: their grammars give the
//! body a field, so an expression edit is not a signature change. A TypeScript
//! arrow function is not a symbol today, so it cannot be a case.

use std::path::Path;

use etymon_semantic::{Change, SemanticExtractor, Symbols, compare, for_path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expected {
    Signature,
    Body,
    Renamed,
    Unchanged,
}

struct Case {
    name: &'static str,
    path: &'static str,
    old: &'static str,
    new: &'static str,
    symbol: &'static str,
    expected: Expected,
}

const CASES: &[Case] = &[
    Case {
        name: "rust parameter added",
        path: "a.rs",
        old: "fn parse(x: i32) -> i32 {\n    x\n}\n",
        new: "fn parse(x: i32, y: i32) -> i32 {\n    x + y\n}\n",
        symbol: "parse",
        expected: Expected::Signature,
    },
    Case {
        name: "rust return type",
        path: "a.rs",
        old: "fn parse(x: i32) -> i32 {\n    x\n}\n",
        new: "fn parse(x: i32) -> i64 {\n    x as i64\n}\n",
        symbol: "parse",
        expected: Expected::Signature,
    },
    Case {
        name: "rust visibility",
        path: "a.rs",
        old: "pub fn parse(x: i32) -> i32 {\n    x\n}\n",
        new: "fn parse(x: i32) -> i32 {\n    x\n}\n",
        symbol: "parse",
        expected: Expected::Signature,
    },
    Case {
        name: "rust body only",
        path: "a.rs",
        old: "fn parse(x: i32) -> i32 {\n    x\n}\n",
        new: "fn parse(x: i32) -> i32 {\n    x + 1\n}\n",
        symbol: "parse",
        expected: Expected::Body,
    },
    Case {
        name: "rust rename",
        path: "a.rs",
        old: "fn parse(x: i32) -> i32 {\n    x\n}\n",
        new: "fn tokenize(x: i32) -> i32 {\n    x\n}\n",
        symbol: "tokenize",
        expected: Expected::Renamed,
    },
    Case {
        name: "rust comment only",
        path: "a.rs",
        old: "// one\nfn parse(x: i32) -> i32 {\n    x\n}\n",
        new: "// two\nfn parse(x: i32) -> i32 {\n    x\n}\n",
        symbol: "parse",
        expected: Expected::Unchanged,
    },
    Case {
        name: "rust struct field",
        path: "a.rs",
        old: "pub struct Config {\n    pub a: i32,\n}\n",
        new: "pub struct Config {\n    pub a: i32,\n    pub b: i32,\n}\n",
        symbol: "Config",
        expected: Expected::Body,
    },
    Case {
        name: "python default value",
        path: "a.py",
        old: "def parse(x: int = 1) -> int:\n    return x\n",
        new: "def parse(x: int = 2) -> int:\n    return x\n",
        symbol: "parse",
        expected: Expected::Signature,
    },
    Case {
        name: "python body only",
        path: "a.py",
        old: "def parse(x: int) -> int:\n    return x\n",
        new: "def parse(x: int) -> int:\n    return x + 1\n",
        symbol: "parse",
        expected: Expected::Body,
    },
    Case {
        name: "go parameter type",
        path: "a.go",
        old: "package p\nfunc (r *Reader) Parse(s string) error {\n\treturn nil\n}\n",
        new: "package p\nfunc (r *Reader) Parse(s []byte) error {\n\treturn nil\n}\n",
        symbol: "Reader::Parse",
        expected: Expected::Signature,
    },
    Case {
        name: "go body only",
        path: "a.go",
        old: "package p\nfunc (r *Reader) Parse(s string) error {\n\treturn nil\n}\n",
        new: "package p\nfunc (r *Reader) Parse(s string) error {\n\t_ = s\n\treturn nil\n}\n",
        symbol: "Reader::Parse",
        expected: Expected::Body,
    },
    Case {
        name: "java parameter added",
        path: "A.java",
        old: "class A {\n    int parse(int x) {\n        return x;\n    }\n}\n",
        new: "class A {\n    int parse(int x, int y) {\n        return x + y;\n    }\n}\n",
        symbol: "A::parse",
        expected: Expected::Signature,
    },
    Case {
        name: "c return type",
        path: "a.c",
        old: "int parse(int x) {\n    return x;\n}\n",
        new: "long parse(int x) {\n    return x;\n}\n",
        symbol: "parse",
        expected: Expected::Signature,
    },
    Case {
        name: "ruby default value",
        path: "a.rb",
        old: "def parse(x = 1)\n  x\nend\n",
        new: "def parse(x = 2)\n  x\nend\n",
        symbol: "parse",
        expected: Expected::Signature,
    },
    Case {
        name: "typescript parameter type",
        path: "a.ts",
        old: "function parse(x: number): number {\n    return x;\n}\n",
        new: "function parse(x: string): number {\n    return x.length;\n}\n",
        symbol: "parse",
        expected: Expected::Signature,
    },
    Case {
        name: "typescript body only",
        path: "a.ts",
        old: "function parse(x: number): number {\n    return x;\n}\n",
        new: "function parse(x: number): number {\n    return x + 1;\n}\n",
        symbol: "parse",
        expected: Expected::Body,
    },
    Case {
        name: "haskell body only falls back to the whole declaration",
        path: "a.hs",
        old: "parse :: Int -> Int\nparse x = x + 1\n",
        new: "parse :: Int -> Int\nparse x = x + 2\n",
        symbol: "parse",
        expected: Expected::Signature,
    },
    Case {
        name: "scala expression body is not the signature",
        path: "a.scala",
        old: "def parse(x: Int): Int = x + 1\n",
        new: "def parse(x: Int): Int = x + 2\n",
        symbol: "parse",
        expected: Expected::Body,
    },
    Case {
        name: "kotlin expression body is not the signature",
        path: "a.kt",
        old: "fun parse(x: Int): Int = x + 1\n",
        new: "fun parse(x: Int): Int = x + 2\n",
        symbol: "parse",
        expected: Expected::Body,
    },
];

fn symbols(source: &str, path: &str) -> Symbols {
    let extractor = for_path(Path::new(path)).expect("extractor");
    let extract = extractor.extract(source.as_bytes()).expect("extract");
    let mut symbols = Symbols::new();
    symbols.insert(path.to_string(), extract.symbols);
    symbols
}

fn classify(changes: &[Change], symbol: &str) -> Expected {
    for change in changes {
        match change {
            Change::Modified {
                symbol: found,
                signature_changed,
                ..
            }
            | Change::Shifted {
                symbol: found,
                signature_changed,
                ..
            } if found.name == symbol => {
                return if *signature_changed {
                    Expected::Signature
                } else {
                    Expected::Body
                };
            }
            Change::Renamed { symbol: found, .. } if found.name == symbol => {
                return Expected::Renamed;
            }
            _ => {}
        }
    }
    Expected::Unchanged
}

#[test]
fn the_signature_corpus_is_classified() {
    let mut failures = Vec::new();
    for case in CASES {
        let before = symbols(case.old, case.path);
        let after = symbols(case.new, case.path);
        let changes = compare(&before, &after);
        let got = classify(&changes, case.symbol);
        let ok = got == case.expected;
        println!(
            "{:<58} expected {:<9?} got {:<9?} {}",
            case.name,
            case.expected,
            got,
            if ok { "ok" } else { "FAIL" }
        );
        if !ok {
            failures.push(format!(
                "{}: expected {:?}, got {:?}",
                case.name, case.expected, got
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!(
        "\n{} / {} signature cases correct",
        CASES.len(),
        CASES.len()
    );
}
