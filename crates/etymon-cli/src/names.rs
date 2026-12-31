//! The symbol names of a revision, one per line.
//!
//! This is the query a shell completion needs and the one a script wants when it
//! has to name a symbol: sorted, deduplicated, and filtered before it is printed.

use anyhow::Result;

use crate::semantic::{cache_for, resolve, symbols_at};

/// Prints the names of the symbols declared at a revision.
pub fn run(rev: &str, prefix: Option<&str>, path: Option<&str>) -> Result<()> {
    let repo = crate::discover()?;
    let cache = cache_for(&repo)?;
    let commit = resolve(&repo, rev)?;
    let symbols = symbols_at(&repo, &cache, commit)?;

    let mut names: Vec<&str> = Vec::new();
    for (file, list) in &symbols {
        if path.is_some_and(|wanted| !file.starts_with(wanted)) {
            continue;
        }
        for symbol in list {
            if prefix.is_some_and(|wanted| !symbol.name.starts_with(wanted)) {
                continue;
            }
            names.push(&symbol.name);
        }
    }
    names.sort_unstable();
    names.dedup();
    for name in names {
        println!("{name}");
    }
    Ok(())
}
