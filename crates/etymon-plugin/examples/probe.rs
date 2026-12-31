//! Measures what one plugin call costs, so the claim in `docs/PLUGINS.md` can be
//! checked. Prints one line per number: the JSON baseline on the host, the same
//! answer through the guest, and the difference.

use std::path::PathBuf;
use std::time::Instant;

use etymon_plugin::{FileText, Host, Limits};

/// A guest that ignores the request and answers a fixed body of `answer` bytes.
fn guest(manifest: &str, answer: &str) -> String {
    let (mlen, alen) = (manifest.len(), answer.len());
    let manifest = manifest.replace('"', "\\\"");
    let answer = answer.replace('"', "\\\"");
    format!(
        r#"(module
  (memory (export "memory") 4)
  (global $next (mut i32) (i32.const 65536))
  (global $room (mut i32) (i32.const 196608))
  (data (i32.const 16) "{manifest}")
  (data (i32.const 32768) "{answer}")
  (func (export "etymon_alloc") (param $len i32) (result i32)
    (if (i32.lt_u (global.get $room) (local.get $len))
      (then (global.set $next (i32.const 65536)) (global.set $room (i32.const 196608))))
    (global.set $room (i32.sub (global.get $room) (local.get $len)))
    (global.set $next (i32.add (global.get $next) (local.get $len)))
    (i32.sub (global.get $next) (local.get $len)))
  (func (export "etymon_manifest") (result i64)
    (i64.or (i64.shl (i64.const 16) (i64.const 32)) (i64.const {mlen})))
  (func (export "etymon_run") (param i32 i32) (result i64)
    (i64.or (i64.shl (i64.const 32768) (i64.const 32)) (i64.const {alen}))))"#
    )
}

/// Microseconds, from the median of the samples.
fn median(mut samples: Vec<u128>) -> f64 {
    samples.sort_unstable();
    samples[samples.len() / 2] as f64 / 1000.0
}

fn main() {
    let rounds: usize = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(2000);

    let text = (0..100)
        .map(|line| format!("fn item_{line}() -> u32 {{ {line} }}\n"))
        .collect::<String>();
    let answer = r#"{"problems":[{"path":"src/module_0.rs","line":7,"severity":"warning","code":"probe","message":"measured"}]}"#;
    let source = guest(r#"{"abi":1,"name":"probe","kind":"check"}"#, answer);

    let started = Instant::now();
    let host = Host::new(Limits::default());
    let mut plugin = host
        .load_bytes("probe", source.as_bytes(), PathBuf::from("probe.wasm"))
        .expect("loads");
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;

    println!("guest bytes           {}", source.len());
    println!("answer bytes          {}", answer.len());
    println!("load and instantiate  {load_ms:.3} ms");
    println!();
    println!("files  request bytes  one call, median");

    for files in [0usize, 1, 20] {
        let paths = (0..files)
            .map(|index| format!("src/module_{index}.rs"))
            .collect::<Vec<_>>();
        let input: Vec<FileText> = paths
            .iter()
            .map(|path| FileText { path, text: &text })
            .collect();
        let request = serde_json::to_vec(&etymon_plugin::CheckRequest {
            abi: etymon_plugin::ABI,
            kind: etymon_plugin::KIND_CHECK,
            files: &input,
        })
        .expect("encodes");

        let mut calls = Vec::with_capacity(rounds);
        for _ in 0..rounds {
            let started = Instant::now();
            plugin.check(&input).expect("runs");
            calls.push(started.elapsed().as_nanos());
        }
        println!("{files:5}  {:13}  {:.1} us", request.len(), median(calls));
    }
}
