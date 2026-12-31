//! Where a symbol's body came from.
//!
//! Every symbol carries a bottom-k sketch of its token hashes, which is what lets
//! a rename be recognised as a rename. Exposed directly it answers the question a
//! line-based diff cannot: is this code a copy of code that already exists, and
//! where is the other copy?

use anyhow::{Result, bail};
use etymon_semantic::{Symbol, similarity};
use serde_json::{Value, json};

use crate::json;
use crate::semantic::{cache_for, is_named, resolve, symbols_at};

/// One symbol that resembles the target.
struct Match {
    name: String,
    kind: &'static str,
    path: String,
    line: usize,
    similarity: f32,
}

/// Reports the symbols whose bodies resemble the one named.
pub fn run(name: &str, rev: &str, threshold: f32, limit: usize, json_output: bool) -> Result<()> {
    let repo = crate::discover()?;
    let cache = cache_for(&repo)?;
    let commit = resolve(&repo, rev)?;
    let symbols = symbols_at(&repo, &cache, commit)?;

    let candidates: Vec<(&str, &Symbol)> = symbols
        .iter()
        .flat_map(|(path, list)| list.iter().map(move |symbol| (path.as_str(), symbol)))
        .filter(|(_, symbol)| is_named(&symbol.name, name))
        .collect();
    let (target_path, target) = match candidates.as_slice() {
        [] => bail!("no symbol {name} in {rev}"),
        [(path, symbol)] => (*path, (*symbol).clone()),
        many => {
            let places: Vec<String> = many
                .iter()
                .map(|(path, symbol)| format!("{path} ({})", symbol.name))
                .collect();
            bail!(
                "{name} is declared more than once ({}); pass a qualified name",
                places.join(", ")
            )
        }
    };

    let mut matches: Vec<Match> = Vec::new();
    for (path, list) in &symbols {
        for symbol in list {
            if path == target_path
                && symbol.name == target.name
                && symbol.start_line == target.start_line
            {
                continue;
            }
            let score = similarity::jaccard(&target.sketch, &symbol.sketch);
            if score < threshold {
                continue;
            }
            matches.push(Match {
                name: symbol.name.clone(),
                kind: symbol.kind.as_str(),
                path: path.clone(),
                line: symbol.start_line,
                similarity: score,
            });
        }
    }
    matches.sort_by(|left, right| {
        right
            .similarity
            .total_cmp(&left.similarity)
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.line.cmp(&right.line))
    });
    matches.truncate(limit);

    if json_output {
        json::emit(&report_json(
            name,
            target_path,
            commit.to_hex().as_str(),
            threshold,
            &matches,
        ))?;
        return Ok(());
    }

    println!(
        "symbol {name} at {} ({target_path})",
        &commit.to_hex()[..12]
    );
    if matches.is_empty() {
        println!("  no symbol above {threshold:.2}");
        return Ok(());
    }
    for found in &matches {
        println!(
            "  {:.2}  {:<28} {:<9} {}:{}",
            found.similarity, found.name, found.kind, found.path, found.line
        );
    }
    Ok(())
}

/// Rounds a score to three decimals, so the JSON carries `0.6` and not `0.60000002`.
fn round3(value: f32) -> f64 {
    (f64::from(value) * 1000.0).round() / 1000.0
}

fn report_json(name: &str, path: &str, revision: &str, threshold: f32, matches: &[Match]) -> Value {
    json::value(
        "origin",
        json!({
            "symbol": name,
            "path": path,
            "revision": revision,
            "threshold": round3(threshold),
            "matches": matches.iter().map(|found| json!({
                "name": found.name,
                "kind": found.kind,
                "path": found.path,
                "line": found.line,
                "similarity": round3(found.similarity),
            })).collect::<Vec<_>>(),
        }),
    )
}
