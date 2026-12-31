//! What a scanning guest costs, next to the boundary that carries it.
//!
//! Two guests over the same request: one answers a fixed body and ignores the
//! input (the boundary), the other is `examples/plugins/no-unwrap.wat`, which
//! walks every byte it is given (the boundary plus the guest's work).

use std::path::PathBuf;
use std::time::Instant;

use etymon_plugin::{FileText, Host, Limits};

fn main() {
    let rounds: usize = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(50);
    let files: usize = std::env::args()
        .nth(2)
        .and_then(|value| value.parse().ok())
        .unwrap_or(200);

    let text = (0..100)
        .map(|line| format!("fn item_{line}() -> u32 {{ {line} }}\n"))
        .collect::<String>();
    let paths = (0..files)
        .map(|index| format!("src/module_{index}.rs"))
        .collect::<Vec<_>>();
    let input: Vec<FileText> = paths
        .iter()
        .map(|path| FileText { path, text: &text })
        .collect();

    let scanner = std::fs::read_to_string("examples/plugins/no-unwrap.wat").expect("example");
    let host = Host::new(Limits::default());
    let mut plugin = host
        .load_bytes(
            "no-unwrap",
            scanner.as_bytes(),
            PathBuf::from("no-unwrap.wasm"),
        )
        .expect("loads");

    let started = Instant::now();
    let problems = plugin.check(&input).expect("runs");
    let first = started.elapsed().as_secs_f64() * 1000.0;

    let mut samples = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let started = Instant::now();
        std::hint::black_box(plugin.check(&input).expect("runs"));
        samples.push(started.elapsed().as_nanos());
    }
    samples.sort_unstable();

    let bytes: usize = input
        .iter()
        .map(|file| file.text.len() + file.path.len())
        .sum();
    println!("files              {files}");
    println!("text               {} KiB", bytes / 1024);
    println!("problems           {}", problems.len());
    println!("first call         {first:.1} ms");
    println!(
        "median of {rounds}     {:.1} ms",
        samples[rounds / 2] as f64 / 1_000_000.0
    );
}
