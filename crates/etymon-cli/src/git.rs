//! Git import and export commands.

use std::path::Path;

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
            let options = etymon_git::Options {
                lfs: lfs || strict,
                strict_lfs: strict,
            };
            // The daemon holds the log writer for its lifetime, so an import that
            // took it itself would be refused whenever anything had committed.
            let mut append = |repo: &etymon_repo::Repo, entry: etymon_log::Entry| {
                crate::remote::append_to(repo, entry)
                    .map_err(|error| etymon_git::Error::Refused(error.to_string()))
            };
            let report = etymon_git::import_through(&repo, &path, options, &mut append)
                .with_context(|| format!("import {}", path.display()))?;
            crate::colocated::align_head(&repo, &path)?;
            emit("git-import", &report, json_output)
        }
        GitAction::Mirror { branch } => crate::colocated::mirror(Path::new("."), branch.as_deref()),
        GitAction::Sync => crate::colocated::sync(Path::new(".")),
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
