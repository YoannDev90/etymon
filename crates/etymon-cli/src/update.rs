//! The self-update command.

use std::path::PathBuf;

use anyhow::Result;
use etymon_update::{Options, Outcome};
use serde_json::json;

use crate::json;

pub fn run(
    check: bool,
    version: Option<String>,
    directory: Option<PathBuf>,
    force: bool,
    quiet: bool,
    json_output: bool,
) -> Result<()> {
    let outcome = etymon_update::update(&Options {
        repository: etymon_update::REPOSITORY.to_string(),
        tag: version,
        directory,
        check,
        force,
    })?;

    if json_output {
        let fields = match &outcome {
            Outcome::UpToDate { current, latest } => json!({
                "current": current.to_string(),
                "latest": latest.to_string(),
                "updated": false,
                "available": false,
            }),
            Outcome::Available { current, latest } => json!({
                "current": current.to_string(),
                "latest": latest.to_string(),
                "updated": false,
                "available": true,
            }),
            Outcome::Updated {
                previous,
                current,
                directory,
            } => json!({
                "previous": previous.to_string(),
                "current": current.to_string(),
                "updated": true,
                "available": false,
                "directory": directory.display().to_string(),
            }),
        };
        json::emit(&json::value("update", fields))?;
        return Ok(());
    }

    if quiet {
        return Ok(());
    }
    match outcome {
        Outcome::UpToDate { current, latest } => {
            println!("etymon {current} is up to date (latest {latest})");
        }
        Outcome::Available { current, latest } => {
            println!("etymon {latest} is available (installed {current}); run `etymon update`");
        }
        Outcome::Updated {
            previous,
            current,
            directory,
        } => {
            if previous == current {
                println!("reinstalled etymon {current} in {}", directory.display());
            } else {
                println!(
                    "updated etymon {previous} -> {current} in {}",
                    directory.display()
                );
            }
        }
    }
    Ok(())
}
