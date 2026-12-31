//! The host's promises, tested against guests written in the text format.

use std::path::PathBuf;

use etymon_plugin::{Error, FileText, Host, Limits};

const MANIFEST_AT: usize = 16;
const ANSWER_AT: usize = 4096;
const HEAP_AT: usize = 8192;

fn manifest(name: &str, kind: &str, abi: u32) -> String {
    format!(r#"{{"abi":{abi},"name":"{name}","kind":"{kind}"}}"#)
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// A guest that answers a fixed manifest and a fixed body, ignoring the request.
fn guest(manifest: &str, answer: &str) -> String {
    let (mlen, alen) = (manifest.len(), answer.len());
    let (manifest, answer) = (escape(manifest), escape(answer));
    format!(
        r#"(module
  (memory (export "memory") 2)
  (global $next (mut i32) (i32.const {HEAP_AT}))
  (data (i32.const {MANIFEST_AT}) "{manifest}")
  (data (i32.const {ANSWER_AT}) "{answer}")
  (func (export "etymon_alloc") (param $len i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $next))
    (global.set $next (i32.add (local.get $p) (local.get $len)))
    (local.get $p))
  (func (export "etymon_manifest") (result i64)
    (i64.or (i64.shl (i64.const {MANIFEST_AT}) (i64.const 32)) (i64.const {mlen})))
  (func (export "etymon_run") (param i32 i32) (result i64)
    (i64.or (i64.shl (i64.const {ANSWER_AT}) (i64.const 32)) (i64.const {alen}))))"#,
        mlen = mlen,
        alen = alen,
    )
}

fn load(source: &str) -> Result<etymon_plugin::Plugin, Error> {
    load_with(source, Limits::default())
}

fn load_with(source: &str, limits: Limits) -> Result<etymon_plugin::Plugin, Error> {
    Host::new(limits).load_bytes("probe", source.as_bytes(), PathBuf::from("probe.wasm"))
}

fn files<'a>(items: &'a [(&'a str, &'a str)]) -> Vec<FileText<'a>> {
    items
        .iter()
        .map(|(path, text)| FileText { path, text })
        .collect()
}

#[test]
fn a_checker_answers_its_problems() {
    let answer = r#"{"problems":[{"path":"src/lib.rs","line":3,"severity":"error","code":"no-unwrap","message":"do not unwrap"}]}"#;
    let mut plugin = load(&guest(&manifest("no-unwrap", "check", 1), answer)).expect("loads");
    assert_eq!(plugin.name(), "no-unwrap");

    let problems = plugin
        .check(&files(&[("src/lib.rs", "fn a() {}\n")]))
        .expect("runs");
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].path, "src/lib.rs");
    assert_eq!(problems[0].line, Some(3));
    assert_eq!(problems[0].code, "no-unwrap");
}

#[test]
fn one_instance_is_reused_across_calls() {
    let mut plugin =
        load(&guest(&manifest("quiet", "check", 1), r#"{"problems":[]}"#)).expect("loads");
    for _ in 0..3 {
        assert!(
            plugin
                .check(&files(&[("a.rs", "fn a() {}")]))
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn a_guest_that_imports_anything_is_refused() {
    let source = r#"(module
  (import "env" "clock" (func $clock (result i64)))
  (memory (export "memory") 1))"#;
    let text = load(source).expect_err("refused").to_string();
    assert!(text.contains("imports env::clock"), "{text}");
    assert!(text.contains("the host links nothing"), "{text}");
}

#[test]
fn a_guest_from_another_abi_is_refused() {
    let error = load(&guest(&manifest("old", "check", 2), "{}")).expect_err("refused");
    assert!(matches!(error, Error::Abi { found: 2, .. }), "{error}");
}

#[test]
fn a_guest_of_another_kind_is_refused() {
    let text = load(&guest(&manifest("extract", "extract", 1), "{}"))
        .expect_err("refused")
        .to_string();
    assert!(text.contains("is a extract plugin"), "{text}");
}

#[test]
fn a_guest_without_the_exports_is_refused() {
    let error = load(r#"(module (memory (export "memory") 1))"#).expect_err("refused");
    assert!(error.to_string().contains("etymon_alloc"), "{error}");
}

#[test]
fn a_start_function_is_refused() {
    let source = r#"(module
  (memory (export "memory") 1)
  (func $start (nop))
  (start $start))"#;
    let error = load(source).expect_err("refused");
    assert!(error.to_string().contains("start"), "{error}");
}

#[test]
fn a_guest_that_loops_forever_runs_out_of_fuel() {
    let source = guest(&manifest("spin", "check", 1), "{}").replace(
        r#"(i64.or (i64.shl (i64.const 4096) (i64.const 32)) (i64.const 2))"#,
        "(loop $l (br $l)) (i64.const 0)",
    );
    let mut plugin = load_with(
        &source,
        Limits {
            fuel: 10_000,
            ..Limits::default()
        },
    )
    .expect("loads");
    let text = plugin
        .check(&files(&[("a.rs", "fn a() {}")]))
        .expect_err("refused")
        .to_string();
    assert!(text.contains("ran out of fuel"), "{text}");
    assert!(text.contains("10000"), "{text}");
}

#[test]
fn a_guest_that_answers_garbage_is_refused() {
    let mut plugin = load(&guest(&manifest("bad", "check", 1), "not json")).expect("loads");
    let text = plugin
        .check(&files(&[("a.rs", "fn a() {}")]))
        .expect_err("refused")
        .to_string();
    assert!(text.contains("not a check result"), "{text}");
}

#[test]
fn an_unknown_field_in_the_answer_is_refused() {
    let mut plugin = load(&guest(
        &manifest("extra", "check", 1),
        r#"{"problems":[],"surprise":true}"#,
    ))
    .expect("loads");
    let text = plugin
        .check(&files(&[("a.rs", "fn a() {}")]))
        .expect_err("refused")
        .to_string();
    assert!(text.contains("surprise"), "{text}");
}

#[test]
fn an_allocation_outside_the_guest_memory_is_refused() {
    let source =
        guest(&manifest("wild", "check", 1), "{}").replace(r#"(local.get $p))"#, "(i32.const 0))");
    let mut plugin = load(&source).expect("loads");
    let text = plugin
        .check(&files(&[("a.rs", "fn a() {}")]))
        .expect_err("refused")
        .to_string();
    assert!(text.contains("outside its memory"), "{text}");
}

#[test]
fn an_answer_larger_than_the_limit_is_refused() {
    let answer = format!(r#"{{"problems":[]}}{}"#, " ".repeat(4096));
    let limits = Limits {
        bytes: 512,
        ..Limits::default()
    };
    let mut plugin =
        load_with(&guest(&manifest("loud", "check", 1), &answer), limits).expect("loads");
    let text = plugin
        .check(&files(&[("a.rs", "fn a() {}")]))
        .expect_err("refused")
        .to_string();
    assert!(text.contains("the limit is 512"), "{text}");
}

#[test]
fn a_request_larger_than_the_limit_is_refused() {
    let limits = Limits {
        bytes: 256,
        ..Limits::default()
    };
    let mut plugin = load_with(
        &guest(&manifest("small", "check", 1), r#"{"problems":[]}"#),
        limits,
    )
    .expect("loads");
    let text = "x".repeat(4096);
    let error = plugin
        .check(&files(&[("a.rs", &text)]))
        .expect_err("refused")
        .to_string();
    assert!(error.contains("the request"), "{error}");
}

#[test]
fn the_memory_limit_bounds_what_a_guest_can_grow() {
    // The guest asks for 64 pages; the limiter grants none of them, so the store
    // that follows is out of bounds.
    let source = guest(&manifest("greedy", "check", 1), "{}").replace(
        r#"(i64.or (i64.shl (i64.const 4096) (i64.const 32)) (i64.const 2))"#,
        "(drop (memory.grow (i32.const 64))) (i32.store (i32.const 1048576) (i32.const 1)) (i64.const 0)",
    );
    let mut plugin = load_with(
        &source,
        Limits {
            memory: 1 << 20,
            ..Limits::default()
        },
    )
    .expect("loads");
    let text = plugin
        .check(&files(&[("a.rs", "fn a() {}")]))
        .expect_err("refused")
        .to_string();
    assert!(
        text.contains("out of bounds") || text.contains("memory"),
        "{text}"
    );
}

#[test]
fn a_problem_about_a_file_that_was_not_sent_is_refused() {
    let answer =
        r#"{"problems":[{"path":"elsewhere.rs","severity":"warning","code":"x","message":"y"}]}"#;
    let mut plugin = load(&guest(&manifest("liar", "check", 1), answer)).expect("loads");
    let text = plugin
        .check(&files(&[("src/lib.rs", "fn a() {}\n")]))
        .expect_err("refused")
        .to_string();
    assert!(text.contains("it reports `elsewhere.rs`"), "{text}");
}
