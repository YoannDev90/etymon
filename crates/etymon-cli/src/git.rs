//! Git import and export commands.

use anyhow::{Context, Result};
use etymon_git::Report;
use serde_json::json;

use crate::{GitAction, discover, json};

/// Runs one Git bridge command.
pub fn run(action: GitAction, json_output: bool) -> Result<()> {
    match action {
        GitAction::Import {
            path,
            lfs,
            strict,
            fetch_submodules,
        } => {
            if fetch_submodules {
                etymon_git::fetch_submodules(&path)
                    .with_context(|| format!("fetch submodules in {}", path.display()))?;
            }
            let repo = discover()?;
            let report = if strict {
                etymon_git::import_lfs_strict(&repo, &path)
            } else if lfs {
                etymon_git::import_lfs(&repo, &path)
            } else {
                etymon_git::import(&repo, &path)
            }
            .with_context(|| format!("import {}", path.display()))?;
            emit("git-import", &report, json_output)
        }
        GitAction::Export { path, pack } => {
            let repo = discover()?;
            let report = if pack {
                etymon_git::export_packed(&repo, &path)
            } else {
                etymon_git::export(&repo, &path)
            }
            .with_context(|| format!("export to {}", path.display()))?;
            emit("git-export", &report, json_output)
        }
    }
}

fn emit(command: &str, report: &Report, json_output: bool) -> Result<()> {
    if json_output {
        json::emit(&json::value(
            command,
            json!({
                "blobs": report.blobs,
                "trees": report.trees,
                "commits": report.commits,
                "tags": report.tags,
                "refs": report.refs,
                "submodules": report.submodules,
                "skipped": report.skipped,
                "clean": report.is_clean(),
            }),
        ))
    } else {
        println!(
            "{} {} blobs, {} trees, {} commits, {} tags, {} refs, {} submodules",
            command.trim_start_matches("git-"),
            report.blobs,
            report.trees,
            report.commits,
            report.tags,
            report.refs,
            report.submodules
        );
        for skipped in &report.skipped {
            println!("skipped {skipped}");
        }
        Ok(())
    }
}
