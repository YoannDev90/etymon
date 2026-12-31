//! Repository checkers written as WebAssembly modules.
//!
//! A plugin is local metadata: it lives in `.etymon/plugins/`, it is never cloned,
//! exported or backed up, and nothing is loaded from `PATH` or the network. The
//! host links nothing, so a checker is a pure function of the files it is given,
//! and its answer is a list of problems the report prints like a compiler's.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use etymon_plugin::{FileText, Host, Limits, Severity};
use serde_json::{Value, json};

use crate::json;

/// The directory a repository keeps its plugins in.
pub const PLUGINS: &str = ".etymon/plugins";

/// Where a repository's plugins live.
pub fn directory(root: &Path) -> PathBuf {
    root.join(PLUGINS)
}

/// The limits the environment asks for, or the defaults.
pub fn limits() -> Result<Limits> {
    let defaults = Limits::default();
    Ok(Limits {
        fuel: fuel()?.unwrap_or(defaults.fuel),
        memory: limit("ETYMON_PLUGIN_MEMORY")?.unwrap_or(defaults.memory),
        bytes: limit("ETYMON_PLUGIN_BYTES")?.unwrap_or(defaults.bytes),
    })
}

fn fuel() -> Result<Option<u64>> {
    let Some(value) = std::env::var("ETYMON_PLUGIN_FUEL")
        .ok()
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    let parsed: u64 = value
        .parse()
        .with_context(|| format!("ETYMON_PLUGIN_FUEL must be an instruction count, not {value}"))?;
    Ok((parsed > 0).then_some(parsed))
}

fn limit(name: &str) -> Result<Option<usize>> {
    let Some(value) = std::env::var(name).ok().filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let parsed: usize = value
        .parse()
        .with_context(|| format!("{name} must be a byte or instruction count, not {value}"))?;
    if parsed == 0 {
        return Ok(None);
    }
    Ok(Some(parsed))
}

/// Loads the plugins a repository opts into, plus the ones named on the command line.
pub fn load(root: &Path, extra: &[PathBuf]) -> Result<Vec<(PathBuf, etymon_plugin::Plugin)>> {
    let host = Host::new(limits()?);
    let mut paths = Vec::new();
    let directory = directory(root);
    if directory.is_dir() {
        for entry in
            std::fs::read_dir(&directory).with_context(|| format!("{}", directory.display()))?
        {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "wasm") {
                paths.push(path);
            }
        }
    }
    paths.extend(extra.iter().cloned());
    paths.sort();
    paths.dedup();

    let mut loaded = Vec::new();
    for path in paths {
        let plugin = host.load(&path)?;
        loaded.push((path, plugin));
    }
    Ok(loaded)
}

/// One file the checker is handed.
pub struct Source {
    /// The path inside the repository.
    pub path: String,
    /// The text, lossy-decoded.
    pub text: String,
}

/// Reads the working tree, under the given pathspecs.
///
/// Nothing is hashed or stored: a checker reads, so a check must not write to the
/// object store. A file larger than the request budget is skipped, and so is
/// anything that is not text.
pub fn sources(
    root: &Path,
    ignore: &etymon_repo::Ignore,
    wanted: &[String],
    cap: usize,
) -> Result<Vec<Source>> {
    let mut paths = Vec::new();
    walk(root, root, ignore, wanted, &mut paths)?;
    paths.sort();

    let mut sources = Vec::new();
    for path in paths {
        let full = root.join(&path);
        let metadata = std::fs::symlink_metadata(&full)?;
        if !metadata.is_file() {
            continue;
        }
        if metadata.len() as usize > cap {
            continue;
        }
        let bytes = std::fs::read(&full).with_context(|| format!("{}", full.display()))?;
        if bytes.contains(&0) {
            continue;
        }
        sources.push(Source {
            path,
            text: String::from_utf8_lossy(&bytes).into_owned(),
        });
    }
    Ok(sources)
}

fn walk(
    root: &Path,
    directory: &Path,
    ignore: &etymon_repo::Ignore,
    wanted: &[String],
    out: &mut Vec<String>,
) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(directory)
        .with_context(|| format!("{}", directory.display()))?
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        if name == ".etymon" || name == ".etymon-workspace" {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let metadata = std::fs::symlink_metadata(&path)?;
        let is_dir = metadata.is_dir();
        if ignore.matches(relative.as_bytes(), is_dir) {
            continue;
        }
        if is_dir {
            walk(root, &path, ignore, wanted, out)?;
        } else if metadata.is_file() && under(&relative, wanted) {
            out.push(relative);
        }
    }
    Ok(())
}

fn under(path: &str, wanted: &[String]) -> bool {
    wanted.is_empty()
        || wanted.iter().any(|prefix| {
            path == prefix.as_str()
                || path
                    .strip_prefix(prefix.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        })
}

/// A problem, with the plugin that reported it.
pub struct Found {
    /// The plugin's name.
    pub plugin: String,
    /// What it found.
    pub problem: etymon_plugin::Problem,
}

/// Runs every loaded checker over the sources, in batches that fit the byte limit.
pub fn run(
    plugins: &mut [(PathBuf, etymon_plugin::Plugin)],
    sources: &[Source],
    limit: usize,
) -> Result<Vec<Found>> {
    let mut found = Vec::new();
    for (_, plugin) in plugins.iter_mut() {
        let name = plugin.name().to_string();
        for batch in batches(sources, limit) {
            let files: Vec<FileText> = batch
                .iter()
                .map(|source| FileText {
                    path: &source.path,
                    text: &source.text,
                })
                .collect();
            for problem in plugin.check(&files)? {
                found.push(Found {
                    plugin: name.clone(),
                    problem,
                });
            }
        }
    }
    Ok(found)
}

/// Splits the sources so one request stays under the limit.
fn batches(sources: &[Source], limit: usize) -> Vec<&[Source]> {
    let budget = limit.saturating_sub(1024).max(1);
    let mut batches = Vec::new();
    let mut start = 0;
    let mut held = 0;
    for (index, source) in sources.iter().enumerate() {
        let size = source.text.len() + source.path.len() + 64;
        if index > start && held + size > budget {
            batches.push(&sources[start..index]);
            start = index;
            held = 0;
        }
        held += size;
    }
    if start < sources.len() {
        batches.push(&sources[start..]);
    }
    batches
}

/// Prints each plugin's name, kind, ABI and path.
pub fn list(root: &Path, extra: &[PathBuf], json_output: bool) -> Result<()> {
    let plugins = load(root, extra)?;
    if json_output {
        let entries: Vec<Value> = plugins
            .iter()
            .map(|(path, plugin)| {
                let manifest = plugin.manifest();
                json!({
                    "name": manifest.name,
                    "kind": manifest.kind,
                    "abi": manifest.abi,
                    "version": manifest.version,
                    "description": manifest.description,
                    "path": path.to_string_lossy(),
                })
            })
            .collect();
        return json::emit(&json::value("plugin list", json!({"plugins": entries})));
    }
    if plugins.is_empty() {
        println!("no plugins in {}", directory(root).display());
        return Ok(());
    }
    for (path, plugin) in &plugins {
        let manifest = plugin.manifest();
        let version = manifest.version.as_deref().unwrap_or("-");
        println!(
            "{}\t{}\tabi {}\t{}\t{}",
            manifest.name,
            manifest.kind,
            manifest.abi,
            version,
            path.display()
        );
        if let Some(description) = &manifest.description {
            println!("\t{description}");
        }
    }
    Ok(())
}

/// Runs every checker over the working tree and reports what they found.
pub fn check(root: &Path, extra: &[PathBuf], paths: &[String], json_output: bool) -> Result<()> {
    let ignore = etymon_repo::Ignore::load(root)?;
    let limits = limits()?;
    let mut plugins = load(root, extra)?;
    if plugins.is_empty() {
        if json_output {
            return json::emit(&json::value(
                "plugin check",
                json!({"plugins": [], "problems": []}),
            ));
        }
        println!("no plugins in {}", directory(root).display());
        return Ok(());
    }

    let sources = sources(root, &ignore, paths, limits.bytes)?;
    let found = run(&mut plugins, &sources, limits.bytes)?;

    let failed = found
        .iter()
        .any(|found| found.problem.severity == Severity::Error);
    if json_output {
        let problems: Vec<Value> = found
            .iter()
            .map(|found| {
                json!({
                    "plugin": found.plugin,
                    "path": found.problem.path,
                    "line": found.problem.line,
                    "severity": found.problem.severity.as_str(),
                    "code": found.problem.code,
                    "message": found.problem.message,
                })
            })
            .collect();
        let names: Vec<Value> = plugins
            .iter()
            .map(|(_, plugin)| json!(plugin.name()))
            .collect();
        let value = json::envelope(
            "plugin check",
            !failed,
            json!({"plugins": names, "problems": problems, "files": sources.len()}),
        );
        json::emit(&value)?;
        if failed {
            return Err(json::reported());
        }
        return Ok(());
    }

    for found in &found {
        let problem = &found.problem;
        let line = problem
            .line
            .map(|line| format!(":{line}"))
            .unwrap_or_default();
        println!(
            "{}{line}: {} {}: {} ({})",
            problem.path,
            problem.severity.as_str(),
            problem.code,
            problem.message,
            found.plugin
        );
    }
    if failed {
        bail!("{} problem(s) reported", found.len());
    }
    if found.is_empty() {
        println!(
            "{} file(s) checked by {} plugin(s): nothing to report",
            sources.len(),
            plugins.len()
        );
    }
    Ok(())
}
