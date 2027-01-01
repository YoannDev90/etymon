//! The generic tree-sitter reader across grammars.

use std::path::Path;

use etymon_core::oid::Oid;
use etymon_semantic::{Cache, Extract, Kind, SemanticExtractor, for_path};

fn extract(path: &str, source: &str) -> Extract {
    let extractor = for_path(Path::new(path)).expect("extractor");
    extractor.extract(source.as_bytes()).expect("extract")
}

fn named<'a>(extract: &'a Extract, name: &str) -> &'a etymon_semantic::Symbol {
    extract
        .symbols
        .iter()
        .find(|symbol| symbol.name == name)
        .unwrap_or_else(|| {
            panic!(
                "no symbol {name:?} in {:?}",
                extract
                    .symbols
                    .iter()
                    .map(|symbol| &symbol.name)
                    .collect::<Vec<_>>()
            )
        })
}

#[test]
fn python_reads_classes_methods_functions_and_calls() {
    let extract = extract(
        "x.py",
        "class Parser:\n    def parse(self, text):\n        return tokenize(text)\n\ndef tokenize(text):\n    return text.split()\n",
    );
    assert_eq!(named(&extract, "Parser").kind, Kind::Struct);
    assert_eq!(named(&extract, "Parser::parse").kind, Kind::Method);
    assert_eq!(named(&extract, "tokenize").kind, Kind::Function);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Parser::parse" && link.to == "tokenize")
    );
}

#[test]
fn javascript_reads_classes_methods_functions_and_calls() {
    let extract = extract(
        "x.js",
        "class Parser { parse(text) { return tokenize(text); } }\nfunction tokenize(text) { return text.split(' '); }\n",
    );
    assert_eq!(named(&extract, "Parser").kind, Kind::Struct);
    assert_eq!(named(&extract, "Parser::parse").kind, Kind::Method);
    assert_eq!(named(&extract, "tokenize").kind, Kind::Function);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Parser::parse" && link.to == "tokenize")
    );
}

#[test]
fn typescript_reads_classes_and_interfaces() {
    let extract = extract(
        "x.ts",
        "interface Walker { walk(text: string): string[]; }\nclass Parser {\n  parse(text: string): string[] { return tokenize(text); }\n}\nfunction tokenize(text: string): string[] { return text.split(' '); }\n",
    );
    assert_eq!(named(&extract, "Walker").kind, Kind::Trait);
    assert_eq!(named(&extract, "Walker::walk").kind, Kind::Method);
    assert_eq!(named(&extract, "Parser").kind, Kind::Struct);
    assert_eq!(named(&extract, "Parser::parse").kind, Kind::Method);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Parser::parse" && link.to == "tokenize")
    );
}

#[test]
fn go_reads_functions_and_calls() {
    let extract = extract(
        "x.go",
        "package main\nfunc tokenize(text string) []string { return []string{text} }\nfunc parse(text string) []string { return tokenize(text) }\n",
    );
    assert_eq!(named(&extract, "tokenize").kind, Kind::Function);
    assert_eq!(named(&extract, "parse").kind, Kind::Function);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "parse" && link.to == "tokenize")
    );
}

#[test]
fn java_reads_classes_methods_and_calls() {
    let extract = extract(
        "x.java",
        "class Parser { String parse(String text) { return tokenize(text); } String tokenize(String text) { return text; } }\n",
    );
    assert_eq!(named(&extract, "Parser").kind, Kind::Struct);
    assert_eq!(named(&extract, "Parser::parse").kind, Kind::Method);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Parser::parse" && link.to == "Parser::tokenize")
    );
}

#[test]
fn c_reads_functions_and_calls() {
    let extract = extract(
        "x.c",
        "int tokenize(char *text) { return 0; }\nint parse(char *text) { return tokenize(text); }\n",
    );
    assert_eq!(named(&extract, "tokenize").kind, Kind::Function);
    assert_eq!(named(&extract, "parse").kind, Kind::Function);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "parse" && link.to == "tokenize")
    );
}

#[test]
fn cpp_reads_namespaces_functions_and_methods() {
    let extract = extract(
        "x.cpp",
        "namespace demo { int tokenize(int x) { return x; } class Parser { int parse(int x) { return tokenize(x); } }; }\n",
    );
    assert_eq!(named(&extract, "demo").kind, Kind::Module);
    assert_eq!(named(&extract, "demo::tokenize").kind, Kind::Function);
    assert_eq!(named(&extract, "demo::Parser::parse").kind, Kind::Method);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "demo::Parser::parse" && link.to == "demo::tokenize")
    );
}

#[test]
fn csharp_reads_namespaces_classes_methods_and_calls() {
    let extract = extract(
        "x.cs",
        "namespace Demo { class Parser { string Parse(string text) { return Tokenize(text); } string Tokenize(string text) { return text; } } }\n",
    );
    assert_eq!(named(&extract, "Demo").kind, Kind::Module);
    assert_eq!(named(&extract, "Demo::Parser").kind, Kind::Struct);
    assert_eq!(named(&extract, "Demo::Parser::Parse").kind, Kind::Method);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Demo::Parser::Parse" && link.to == "Demo::Parser::Tokenize")
    );
}

#[test]
fn ruby_reads_classes_methods_and_calls() {
    let extract = extract(
        "x.rb",
        "class Parser\n  def parse(text)\n    tokenize(text)\n  end\nend\ndef tokenize(text)\n  text\nend\n",
    );
    assert_eq!(named(&extract, "Parser").kind, Kind::Struct);
    assert_eq!(named(&extract, "Parser::parse").kind, Kind::Method);
    assert_eq!(named(&extract, "tokenize").kind, Kind::Method);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Parser::parse" && link.to == "tokenize")
    );
}

#[test]
fn php_reads_classes_methods_functions_and_calls() {
    let extract = extract(
        "x.php",
        "<?php\nclass Parser { function parse($text) { return tokenize($text); } }\nfunction tokenize($text) { return $text; }\n",
    );
    assert_eq!(named(&extract, "Parser").kind, Kind::Struct);
    assert_eq!(named(&extract, "Parser::parse").kind, Kind::Method);
    assert_eq!(named(&extract, "tokenize").kind, Kind::Function);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Parser::parse" && link.to == "tokenize")
    );
}

#[test]
fn bash_reads_functions_and_calls() {
    let extract = extract(
        "x.sh",
        "tokenize() { echo \"$1\"; }\nparse() { tokenize \"$1\"; }\n",
    );
    assert_eq!(named(&extract, "tokenize").kind, Kind::Function);
    assert_eq!(named(&extract, "parse").kind, Kind::Function);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "parse" && link.to == "tokenize")
    );
}

#[test]
fn comments_and_layout_do_not_change_a_generic_fingerprint() {
    let plain = extract("x.py", "def walk(x):\n    return x + 1\n");
    let noisy = extract(
        "x.py",
        "# a comment that says nothing\ndef walk(x):\n    # another\n    return x + 1\n",
    );
    assert_eq!(
        named(&plain, "walk").fingerprint,
        named(&noisy, "walk").fingerprint
    );
}

#[test]
fn a_generic_rename_keeps_the_fingerprint() {
    let before = extract("x.js", "function walk(x) { return x + 1; }\n");
    let after = extract("x.js", "function traverse(x) { return x + 1; }\n");
    assert_eq!(
        named(&before, "walk").fingerprint,
        named(&after, "traverse").fingerprint
    );
}

#[test]
fn python_imports_are_kept_for_the_repository_pass() {
    let extract = extract(
        "x.py",
        "from pkg.mod import foo as bar\nimport os, sys\n\ndef use():\n    return bar(1)\n",
    );
    assert!(
        extract
            .imports
            .iter()
            .any(|import| import.local == "bar" && import.path == "pkg::mod::foo")
    );
    assert!(
        extract
            .imports
            .iter()
            .any(|import| import.local == "os" && import.path == "os")
    );
    assert!(
        extract
            .calls
            .iter()
            .any(|call| call.from == "use" && call.name == "bar")
    );
}

#[test]
fn the_extension_selects_one_language_and_unknown_extensions_have_none() {
    assert_eq!(
        for_path(Path::new("x.py")).expect("python").language(),
        "python"
    );
    assert_eq!(for_path(Path::new("x.tsx")).expect("tsx").language(), "tsx");
    assert_eq!(
        for_path(Path::new("x.rs")).expect("rust").language(),
        "rust"
    );
    assert!(for_path(Path::new("x.txt")).is_none());
}

#[test]
fn the_cache_separates_the_same_blob_by_language() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cache = Cache::open(dir.path()).expect("cache");
    let oid = Oid::from_bytes([7; 32]);
    let rust = extract("x.rs", "fn walk() {}\n");
    let python = extract("x.py", "def walk():\n    pass\n");

    cache.put(oid, 1, &rust).expect("put rust");
    cache.put(oid, 1, &python).expect("put python");

    assert_eq!(cache.get(oid, "rust", 1).expect("rust").language, "rust");
    assert_eq!(
        cache.get(oid, "python", 1).expect("python").language,
        "python"
    );
    assert_ne!(
        cache.path(oid, "rust", 1),
        cache.path(oid, "python", 1),
        "the two languages must not share a cache file"
    );
    assert_ne!(
        cache.path(oid, "rust", 1),
        cache.path(oid, "rust", 2),
        "a new extractor version must not read the old answer"
    );
}

#[test]
fn lua_reads_functions_and_calls() {
    let extract = extract(
        "x.lua",
        "local function tokenize(text)\n  return text\nend\nlocal function parse(text)\n  return tokenize(text)\nend\n",
    );
    assert_eq!(named(&extract, "tokenize").kind, Kind::Function);
    assert_eq!(named(&extract, "parse").kind, Kind::Function);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "parse" && link.to == "tokenize")
    );
}

#[test]
fn swift_reads_classes_methods_and_calls() {
    let extract = extract(
        "x.swift",
        "class Parser { func parse(_ text: String) -> String { return tokenize(text) } }\nfunc tokenize(_ text: String) -> String { return text }\n",
    );
    assert_eq!(named(&extract, "Parser").kind, Kind::Struct);
    assert_eq!(named(&extract, "Parser::parse").kind, Kind::Method);
    assert_eq!(
        extract
            .symbols
            .iter()
            .filter(|symbol| symbol.name == "Parser::parse")
            .count(),
        1
    );
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Parser::parse" && link.to == "tokenize")
    );
}

#[test]
fn scala_reads_classes_methods_and_calls() {
    let extract = extract(
        "x.scala",
        "class Parser { def parse(text: String): String = tokenize(text) }\ndef tokenize(text: String): String = text\n",
    );
    assert_eq!(named(&extract, "Parser").kind, Kind::Struct);
    assert_eq!(named(&extract, "Parser::parse").kind, Kind::Method);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Parser::parse" && link.to == "tokenize")
    );
}

#[test]
fn zig_reads_functions_and_calls() {
    let extract = extract(
        "x.zig",
        "fn tokenize(text: []const u8) []const u8 { return text; }\nfn parse(text: []const u8) []const u8 { return tokenize(text); }\n",
    );
    assert_eq!(named(&extract, "tokenize").kind, Kind::Function);
    assert_eq!(named(&extract, "parse").kind, Kind::Function);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "parse" && link.to == "tokenize")
    );
}

#[test]
fn elixir_reads_modules_functions_and_calls() {
    let extract = extract(
        "x.ex",
        "defmodule Demo do\n  def tokenize(text), do: text\n  def parse(text), do: tokenize(text)\nend\n",
    );
    assert_eq!(named(&extract, "Demo").kind, Kind::Module);
    assert_eq!(named(&extract, "Demo::tokenize").kind, Kind::Function);
    assert_eq!(named(&extract, "Demo::parse").kind, Kind::Function);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Demo::parse" && link.to == "Demo::tokenize")
    );
}

#[test]
fn haskell_reads_functions_and_calls() {
    let extract = extract(
        "x.hs",
        "module Demo where\ntokenize :: String -> String\ntokenize text = text\nparse :: String -> String\nparse text = tokenize text\n",
    );
    assert_eq!(named(&extract, "tokenize").kind, Kind::Function);
    assert_eq!(named(&extract, "parse").kind, Kind::Function);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "parse" && link.to == "tokenize")
    );
}

#[test]
fn every_builtin_grammar_has_a_file_extension() {
    for language in etymon_semantic::tree::LANGUAGES {
        assert!(!language.extensions.is_empty(), "{}", language.name);
        let path = format!("x.{}", language.extensions[0]);
        assert_eq!(
            for_path(Path::new(&path)).expect("extractor").language(),
            language.name
        );
    }
}

#[test]
fn go_methods_are_qualified_by_their_receiver() {
    let extract = extract(
        "x.go",
        "package main\ntype Parser struct{}\nfunc (p *Parser) Parse(text string) string { return p.Tokenize(text) }\nfunc (p *Parser) Tokenize(text string) string { return text }\n",
    );
    assert_eq!(named(&extract, "Parser::Parse").kind, Kind::Method);
    assert_eq!(named(&extract, "Parser::Tokenize").kind, Kind::Method);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Parser::Parse" && link.to == "Parser::Tokenize")
    );
}

#[test]
fn dart_reads_classes_methods_and_calls() {
    let extract = extract(
        "x.dart",
        "class Parser { String parse(String text) => tokenize(text); }\nString tokenize(String text) => text;\n",
    );
    assert_eq!(named(&extract, "Parser").kind, Kind::Struct);
    assert_eq!(named(&extract, "Parser::parse").kind, Kind::Method);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Parser::parse" && link.to == "tokenize")
    );
}

#[test]
fn kotlin_reads_classes_methods_and_calls() {
    let extract = extract(
        "x.kt",
        "class Parser { fun parse(text: String): String = tokenize(text) }\nfun tokenize(text: String): String = text\n",
    );
    assert_eq!(named(&extract, "Parser").kind, Kind::Struct);
    assert_eq!(named(&extract, "Parser::parse").kind, Kind::Method);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Parser::parse" && link.to == "tokenize")
    );
}

#[test]
fn agda_reads_modules_data_records_and_functions() {
    let extract = extract(
        "x.agda",
        "module Demo where\n\ndata Nat : Set where\n  zero : Nat\n\nrecord Pair : Set where\n  field fst : Nat\n\ndouble : Nat -> Nat\ndouble n = n\n",
    );
    assert_eq!(named(&extract, "Demo").kind, Kind::Module);
    assert_eq!(named(&extract, "Nat").kind, Kind::Struct);
    assert_eq!(named(&extract, "Pair").kind, Kind::Struct);
    assert_eq!(named(&extract, "double").kind, Kind::Function);
}

#[test]
fn julia_reads_modules_structs_functions_and_calls() {
    let extract = extract(
        "x.jl",
        "module Demo\n\nstruct Parser end\n\nfunction tokenize(text)\n    text\nend\n\nfunction parse(text)\n    tokenize(text)\nend\n\nend\n",
    );
    assert_eq!(named(&extract, "Demo").kind, Kind::Module);
    assert_eq!(named(&extract, "Demo::Parser").kind, Kind::Struct);
    assert_eq!(named(&extract, "Demo::tokenize").kind, Kind::Function);
    assert_eq!(named(&extract, "Demo::parse").kind, Kind::Function);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Demo::parse" && link.to == "Demo::tokenize")
    );
}

#[test]
fn ocaml_reads_modules_types_and_functions() {
    let extract = extract(
        "x.ml",
        "let tokenize text = text\nlet parse text = tokenize text\n\nmodule Demo = struct\n  let inner = 1\nend\n\ntype parser = Parser\n",
    );
    assert_eq!(named(&extract, "tokenize").kind, Kind::Function);
    assert_eq!(named(&extract, "parse").kind, Kind::Function);
    assert_eq!(named(&extract, "Demo").kind, Kind::Module);
    assert_eq!(named(&extract, "Demo::inner").kind, Kind::Function);
    assert_eq!(named(&extract, "parser").kind, Kind::Type);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "parse" && link.to == "tokenize")
    );
}

#[test]
fn verilog_reads_modules_functions_and_classes() {
    let extract = extract(
        "x.sv",
        "module Adder(input a, input b, output sum);\n  assign sum = a + b;\nendmodule\n\nfunction automatic int add(input int a, input int b);\n  add = a + b;\nendfunction\n\nclass Parser;\nendclass\n",
    );
    assert_eq!(named(&extract, "Adder").kind, Kind::Module);
    assert_eq!(named(&extract, "add").kind, Kind::Function);
    assert_eq!(named(&extract, "Parser").kind, Kind::Struct);
}

#[test]
fn markup_and_data_grammars_are_parsed_without_symbols() {
    for (path, language, source) in [
        ("x.css", "css", "body { color: red; }\n"),
        ("x.html", "html", "<p>hello</p>\n"),
        ("x.json", "json", "{\"name\": \"etymon\"}\n"),
        ("x.jsdoc", "jsdoc", "/** @param {string} name */\n"),
        ("x.regex", "regex", "^[a-z]+$\n"),
        ("x.erb", "erb", "<%= name %>\n"),
    ] {
        let extractor = for_path(Path::new(path)).expect(path);
        assert_eq!(extractor.language(), language);
        let extract = extractor.extract(source.as_bytes()).expect(path);
        assert!(extract.symbols.is_empty(), "{path}");
    }
}

#[test]
fn imports_are_read_for_more_grammars() {
    let go = extract("x.go", "package main\n\nimport \"fmt\"\n");
    assert!(
        go.imports
            .iter()
            .any(|import| import.local == "fmt" && import.path == "fmt")
    );
    let haskell = extract("x.hs", "import qualified Data.Text as T\n");
    assert!(
        haskell
            .imports
            .iter()
            .any(|import| import.local == "T" && import.path == "Data::Text")
    );
    let swift = extract("x.swift", "import Foundation\n");
    assert!(
        swift
            .imports
            .iter()
            .any(|import| import.local == "Foundation")
    );
    let elixir = extract("x.ex", "alias Foo.Bar\n");
    assert!(
        elixir
            .imports
            .iter()
            .any(|import| import.local == "Bar" && import.path == "Foo::Bar")
    );
}

#[test]
fn python_qualified_calls_are_candidates_through_their_imports() {
    let extract = extract(
        "x.py",
        "import pkg.helpers as helpers\nfrom pkg.other import Class\n\n\ndef use():\n    helpers.fn(1)\n    Class.run(1)\n    obj.fn(1)\n",
    );
    assert!(
        extract
            .calls
            .iter()
            .any(|call| call.from == "use" && call.name == "helpers::fn")
    );
    assert!(
        extract
            .calls
            .iter()
            .any(|call| call.from == "use" && call.name == "Class::run")
    );
    assert!(
        !extract.calls.iter().any(|call| call.name == "obj::fn"),
        "a receiver whose type is not stated is not a candidate"
    );
}

#[test]
fn go_package_qualified_calls_are_candidates() {
    let extract = extract(
        "x.go",
        "package main\n\nimport \"example.com/pkg\"\n\nfunc use() {\n\tpkg.Fn()\n}\n",
    );
    assert!(
        extract
            .calls
            .iter()
            .any(|call| call.from == "use" && call.name == "pkg::Fn")
    );
}

#[test]
fn java_qualified_calls_resolve_through_the_import_and_this() {
    let extract = extract(
        "x.java",
        "import com.example.Helper;\n\nclass Parser {\n  void parse() { Helper.run(); this.tokenize(); }\n  void tokenize() {}\n}\n",
    );
    assert!(
        extract
            .calls
            .iter()
            .any(|call| call.from == "Parser::parse" && call.name == "Helper::run")
    );
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "Parser::parse" && link.to == "Parser::tokenize")
    );
}

#[test]
fn a_receiver_method_does_not_fall_back_to_a_top_level_function() {
    let extract = extract(
        "x.py",
        "def fn():\n    pass\n\nclass Parser:\n    def parse(self):\n        self.fn()\n",
    );
    assert!(
        !extract
            .links
            .iter()
            .any(|link| link.from == "Parser::parse" && link.to == "fn"),
        "self.fn() is not a call to a top-level fn"
    );
}

#[test]
fn a_go_call_resolves_through_the_receiver_variable_only() {
    let extract = extract(
        "x.go",
        "package p\n\ntype A struct{}\ntype B struct{}\n\nfunc (a *A) Run() {}\nfunc (b *B) Run() {}\nfunc (a *A) Do(b *B) { b.Run() }\nfunc (a *A) Self() { a.Run() }\n",
    );
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "A::Self" && link.to == "A::Run"),
        "a.Run() on the receiver must link"
    );
    assert!(
        !extract
            .links
            .iter()
            .any(|link| link.from == "A::Do" && link.to == "A::Run"),
        "b.Run() is a call on a *B, not on the *A receiver"
    );
}

#[test]
fn wgsl_reads_structs_functions_and_calls() {
    let extract = extract(
        "shader.wgsl",
        "\
struct VertexOutput {
    position: vec4<f32>,
};

fn shade(input: VertexOutput) -> vec4<f32> {
    return input.position * 2.0;
}

@fragment
fn fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    return shade(input);
}
",
    );

    assert_eq!(named(&extract, "VertexOutput").kind, Kind::Struct);
    assert_eq!(named(&extract, "shade").kind, Kind::Function);
    assert_eq!(named(&extract, "fragment").kind, Kind::Function);
    assert!(
        extract
            .links
            .iter()
            .any(|link| link.from == "fragment" && link.to == "shade"),
        "the call to shade should resolve inside the same file: {:?}",
        extract
            .links
            .iter()
            .map(|link| format!("{} -> {}", link.from, link.to))
            .collect::<Vec<_>>()
    );
}

#[test]
fn wgsl_is_claimed_by_its_extension_alone() {
    let extractor = for_path(Path::new("shader.wgsl")).expect("extractor");
    assert_eq!(extractor.language(), "wgsl");
    assert!(for_path(Path::new("shader.hlsl")).is_none());
}
