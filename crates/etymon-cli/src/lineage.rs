//! Following a symbol through history.
//!
//! A snapshot diff says what two revisions look like. This module says how one
//! symbol got from the older one to the newer one: which commit renamed it, which
//! one moved it, and which one last touched it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use anyhow::{Result, bail};
use etymon_core::commit::{Commit, Identity};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_repo::Repo;
use etymon_semantic::{Cache, Change, Symbol, Symbols, compare};
use serde_json::{Value, json};

use crate::discover;
use crate::json;
use crate::semantic::{
    cache_for, changed_paths_between, extract_paths, resolve, symbols_at_tree, tree_of,
};

/// What one commit did to the symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepKind {
    Added,
    Modified,
    Renamed,
    Moved,
    /// The symbol is one part of a symbol that became several.
    Split,
    /// The symbol is what several parts became.
    Joined,
}

impl Step {
    /// Returns the commit this step happened in.
    pub(crate) fn commit(&self) -> Oid {
        self.commit
    }

    /// Returns the kind of change, as the command line names it.
    pub(crate) fn change(&self) -> &'static str {
        self.change.as_str()
    }

    /// Returns the path the symbol lives at after this step.
    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// Returns the symbol's name after this step.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
}

impl StepKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Modified => "modified",
            Self::Renamed => "renamed",
            Self::Moved => "moved",
            Self::Split => "split",
            Self::Joined => "joined",
        }
    }
}

/// One commit on the symbol's history.
#[derive(Clone, Debug)]
pub(crate) struct Step {
    commit: Oid,
    author: Identity,
    change: StepKind,
    signature: bool,
    path: String,
    name: String,
    label: String,
    from_name: Option<String>,
    from_path: Option<String>,
    similarity: Option<f32>,
}

/// Lists the commits that changed a symbol, newest first.
pub fn history(
    name: &str,
    rev: &str,
    path: Option<&str>,
    limit: usize,
    json_output: bool,
) -> Result<()> {
    let repo = discover()?;
    let (commit, path, steps) = collect_steps(&repo, name, rev, path, limit)?;

    if json_output {
        let entries: Vec<Value> = steps.iter().map(step_json).collect();
        json::emit(&json::value(
            "history",
            json!({
                "symbol": name,
                "revision": commit.to_hex(),
                "path": path,
                "steps": entries,
            }),
        ))?;
        return Ok(());
    }

    println!("symbol {name} at {} ({path})", short(commit));
    if steps.is_empty() {
        println!("  no change within {limit} commit(s)");
        return Ok(());
    }
    for step in &steps {
        println!(
            "commit {} {} <{}> {}",
            short(step.commit),
            step.author.name,
            step.author.email,
            format_time(step.author.time, &step.author.tz)
        );
        println!("    {}", detail(step));
    }
    Ok(())
}

/// Collects the commits that changed a symbol, newest first.
pub(crate) fn collect_steps(
    repo: &Repo,
    name: &str,
    rev: &str,
    path: Option<&str>,
    limit: usize,
) -> Result<(Oid, String, Vec<Step>)> {
    let cache = cache_for(repo)?;
    let commit = resolve(repo, rev)?;
    let tree = tree_of(repo, commit)?;
    let symbols = symbols_at_tree(repo, &cache, tree)?;
    let (path, symbol) = pick(&symbols, name, path, rev)?;
    let mut shared = WalkCache::new();
    let steps = walk(repo, &cache, commit, path, symbol, limit, &mut shared)?;
    Ok((commit, path.to_string(), steps))
}

/// Attributes every symbol of a file to the commit that last changed it.
pub fn blame(path: &str, rev: &str, limit: usize, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let cache = cache_for(&repo)?;
    let commit = resolve(&repo, rev)?;
    let tree = tree_of(&repo, commit)?;
    let paths: BTreeSet<Vec<u8>> = std::iter::once(path.as_bytes().to_vec()).collect();
    let symbols = extract_paths(&repo, &cache, tree, &paths)?;
    let file_symbols = symbols.get(path).cloned().unwrap_or_default();

    let mut entries = Vec::new();
    let mut shared = WalkCache::new();
    for symbol in &file_symbols {
        let steps = walk(&repo, &cache, commit, path, symbol, limit, &mut shared)?;
        entries.push((symbol.clone(), steps.first().cloned()));
    }

    if json_output {
        let symbols: Vec<Value> = entries
            .iter()
            .map(|(symbol, step)| {
                let mut value = json!({
                    "name": symbol.name,
                    "kind": symbol.kind.as_str(),
                    "start_line": symbol.start_line,
                    "end_line": symbol.end_line,
                });
                if let Some(step) = step {
                    let object = value.as_object_mut().expect("object");
                    object.insert("commit".to_string(), json!(step.commit.to_hex()));
                    object.insert(
                        "author".to_string(),
                        json!({
                            "name": step.author.name,
                            "email": step.author.email,
                            "time": step.author.time,
                            "tz": step.author.tz,
                        }),
                    );
                    object.insert("change".to_string(), json!(step.change.as_str()));
                    object.insert("signature".to_string(), json!(step.signature));
                }
                value
            })
            .collect();
        json::emit(&json::value(
            "blame",
            json!({
                "path": path,
                "revision": commit.to_hex(),
                "symbols": symbols,
            }),
        ))?;
        return Ok(());
    }

    if entries.is_empty() {
        println!("no symbols in {path}");
        return Ok(());
    }
    for (symbol, step) in &entries {
        match step {
            Some(step) => println!(
                "{:<24} {}-{}  {}  {} <{}>  {}  {}",
                symbol.name,
                symbol.start_line,
                symbol.end_line,
                short(step.commit),
                step.author.name,
                step.author.email,
                format_time(step.author.time, &step.author.tz),
                detail(step),
            ),
            None => println!(
                "{:<24} {}-{}  ?  (not found within {limit} commits)",
                symbol.name, symbol.start_line, symbol.end_line
            ),
        }
    }
    Ok(())
}

/// Picks the one symbol a name names, or explains why it cannot.
fn pick<'a>(
    symbols: &'a Symbols,
    name: &str,
    path: Option<&str>,
    rev: &str,
) -> Result<(&'a str, &'a Symbol)> {
    let mut found: Vec<(&str, &Symbol)> = symbols
        .iter()
        .flat_map(|(path, list)| list.iter().map(move |symbol| (path.as_str(), symbol)))
        .filter(|(_, symbol)| is_named(symbol, name))
        .collect();
    if let Some(path) = path {
        found.retain(|(candidate, _)| *candidate == path);
    }
    match found.as_slice() {
        [] => bail!("no symbol {name} in {rev}"),
        [(path, symbol)] => Ok((path, symbol)),
        many => {
            let places: Vec<String> = many
                .iter()
                .map(|(path, symbol)| format!("{path} ({})", symbol.name))
                .collect();
            bail!(
                "{name} is declared more than once ({}); pass a qualified name or --path",
                places.join(", ")
            )
        }
    }
}

fn is_named(symbol: &Symbol, name: &str) -> bool {
    symbol.name == name || symbol.name.rsplit("::").next() == Some(name)
}

/// The semantic diff between one parent tree and one child tree, shared by every
/// symbol a blame walks.
struct Comparison {
    changed: Vec<Vec<u8>>,
    before: Symbols,
    changes: Vec<Change>,
}

/// The per-run caches: the flattened trees and the diff of each edge.
struct WalkCache {
    paths: HashMap<Oid, BTreeMap<Vec<u8>, Oid>>,
    commits: HashMap<Oid, Rc<Commit>>,
    comparisons: HashMap<(Oid, Oid), Comparison>,
}

impl WalkCache {
    fn new() -> Self {
        Self {
            paths: HashMap::new(),
            commits: HashMap::new(),
            comparisons: HashMap::new(),
        }
    }

    fn commit(&mut self, repo: &Repo, oid: Oid) -> Result<Rc<Commit>> {
        if let Some(commit) = self.commits.get(&oid) {
            return Ok(Rc::clone(commit));
        }
        let Object::Commit(commit) = repo.read_object(oid)? else {
            bail!("{oid} is not a commit");
        };
        let commit = Rc::new(commit);
        self.commits.insert(oid, Rc::clone(&commit));
        Ok(commit)
    }

    fn comparison(
        &mut self,
        repo: &Repo,
        cache: &Cache,
        parent: Oid,
        child: Oid,
    ) -> Result<&Comparison> {
        let key = (parent, child);
        if !self.comparisons.contains_key(&key) {
            let changed = changed_paths_between(repo, parent, child, &mut self.paths)?;
            let paths: BTreeSet<Vec<u8>> = changed.iter().cloned().collect();
            let before = extract_paths(repo, cache, parent, &paths)?;
            let after = extract_paths(repo, cache, child, &paths)?;
            let changes = compare(&before, &after);
            self.comparisons.insert(
                key,
                Comparison {
                    changed,
                    before,
                    changes,
                },
            );
        }
        Ok(self.comparisons.get(&key).expect("inserted"))
    }
}

/// Walks from `start` back to the commit that introduced the symbol.
///
/// At a merge it follows the first parent that still has the symbol. When neither
/// parent does, the merge introduced it, which is the honest answer for a symbol
/// brought in from a side branch.
fn walk(
    repo: &Repo,
    cache: &Cache,
    start: Oid,
    path: &str,
    symbol: &Symbol,
    limit: usize,
    shared: &mut WalkCache,
) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    let mut commit_oid = start;
    let mut current_path = path.to_string();
    let mut current = symbol.clone();
    let mut walked = 0;

    loop {
        if limit > 0 && walked >= limit {
            break;
        }
        let commit = shared.commit(repo, commit_oid)?;
        if commit.parents.is_empty() {
            steps.push(added(commit_oid, &commit.author, &current_path, &current));
            break;
        }

        let mut advanced = false;
        for parent in &commit.parents {
            let parent_commit = shared.commit(repo, *parent)?;
            let comparison = shared.comparison(repo, cache, parent_commit.tree, commit.tree)?;
            if !comparison
                .changed
                .iter()
                .any(|candidate| candidate.as_slice() == current_path.as_bytes())
            {
                // The file is byte-identical, so the symbol is unchanged.
                commit_oid = *parent;
                walked += 1;
                advanced = true;
                break;
            }

            if let Some(change) = find_change(&comparison.changes, &current_path, &current) {
                // Added relative to this parent: another parent may still hold it,
                // which is how a symbol introduced on a side branch is followed.
                if !matches!(change, Change::Added { .. }) {
                    steps.push(step_for(
                        commit_oid,
                        &commit.author,
                        &current_path,
                        &current,
                        change,
                    ));
                    let Some((old_path, old_name)) = counterpart(change) else {
                        return Ok(steps);
                    };
                    let Some(old_symbol) = find_symbol(&comparison.before, old_path, old_name)
                    else {
                        return Ok(steps);
                    };
                    current_path = old_path.to_string();
                    current = old_symbol.clone();
                    commit_oid = *parent;
                    walked += 1;
                    advanced = true;
                    break;
                }
            }

            if find_symbol(&comparison.before, &current_path, &current.name).is_some() {
                commit_oid = *parent;
                walked += 1;
                advanced = true;
                break;
            }
        }

        if !advanced {
            steps.push(added(commit_oid, &commit.author, &current_path, &current));
            break;
        }
    }
    Ok(steps)
}

fn find_change<'a>(changes: &'a [Change], path: &str, symbol: &Symbol) -> Option<&'a Change> {
    changes.iter().find(|change| match change {
        Change::Moved {
            symbol: new, to, ..
        } => to == path && new.name == symbol.name,
        Change::Renamed {
            symbol: new,
            path: p,
            ..
        } => p == path && new.name == symbol.name,
        Change::Shifted {
            symbol: new,
            to_path,
            ..
        } => to_path == path && new.name == symbol.name,
        Change::Modified {
            symbol: new,
            path: p,
            ..
        } => p == path && new.name == symbol.name,
        Change::Added {
            symbol: new,
            path: p,
        } => p == path && new.name == symbol.name,
        Change::Split { into, .. } => into
            .iter()
            .any(|part| part.path == path && part.symbol.name == symbol.name),
        Change::Joined {
            into, into_path, ..
        } => into_path == path && into.name == symbol.name,
        Change::Removed { .. } => false,
    })
}

/// The path and name the symbol had before the change.
fn counterpart(change: &Change) -> Option<(&str, &str)> {
    match change {
        Change::Moved { symbol, from, .. } => Some((from.as_str(), symbol.name.as_str())),
        Change::Renamed { path, from, .. } => Some((path.as_str(), from.as_str())),
        Change::Shifted {
            from_path,
            from_name,
            ..
        } => Some((from_path.as_str(), from_name.as_str())),
        Change::Modified { path, symbol, .. } => Some((path.as_str(), symbol.name.as_str())),
        // A part of a split leads back to the symbol it came from, which is what
        // makes the history reach past the split at all.
        Change::Split {
            from, from_path, ..
        } => Some((from_path.as_str(), from.name.as_str())),
        // A join leads back to one of its parts: the walk can only follow one line,
        // and the first part is the one the joined body starts with.
        Change::Joined { from, .. } => from
            .first()
            .map(|part| (part.path.as_str(), part.symbol.name.as_str())),
        Change::Added { .. } | Change::Removed { .. } => None,
    }
}

fn find_symbol<'a>(symbols: &'a Symbols, path: &str, name: &str) -> Option<&'a Symbol> {
    symbols.get(path)?.iter().find(|symbol| symbol.name == name)
}

fn step_for(commit: Oid, author: &Identity, path: &str, symbol: &Symbol, change: &Change) -> Step {
    let (change_kind, signature, from_name, from_path, similarity) = match change {
        Change::Moved { from, .. } => (StepKind::Moved, false, None, Some(from.clone()), None),
        Change::Renamed { from, .. } => (StepKind::Renamed, false, Some(from.clone()), None, None),
        Change::Shifted {
            from_path,
            from_name,
            to_path,
            similarity,
            signature_changed,
            ..
        } => {
            let kind = if from_path == to_path {
                StepKind::Renamed
            } else {
                StepKind::Moved
            };
            (
                kind,
                *signature_changed,
                Some(from_name.clone()),
                Some(from_path.clone()),
                Some(*similarity),
            )
        }
        Change::Modified {
            signature_changed, ..
        } => (StepKind::Modified, *signature_changed, None, None, None),
        Change::Added { .. } => (StepKind::Added, false, None, None, None),
        Change::Removed { .. } => (StepKind::Modified, false, None, None, None),
        Change::Split {
            from,
            from_path,
            coverage,
            ..
        } => (
            StepKind::Split,
            false,
            Some(from.name.clone()),
            Some(from_path.clone()),
            Some(*coverage),
        ),
        Change::Joined {
            into,
            into_path,
            coverage,
            ..
        } => (
            StepKind::Joined,
            false,
            Some(into.name.clone()),
            Some(into_path.clone()),
            Some(*coverage),
        ),
    };
    Step {
        commit,
        author: author.clone(),
        change: change_kind,
        signature,
        path: path.to_string(),
        name: symbol.name.clone(),
        label: label(symbol),
        from_name,
        from_path,
        similarity,
    }
}

fn added(commit: Oid, author: &Identity, path: &str, symbol: &Symbol) -> Step {
    Step {
        commit,
        author: author.clone(),
        change: StepKind::Added,
        signature: false,
        path: path.to_string(),
        name: symbol.name.clone(),
        label: label(symbol),
        from_name: None,
        from_path: None,
        similarity: None,
    }
}

fn label(symbol: &Symbol) -> String {
    format!("{} {}", symbol.kind.as_str(), symbol.name)
}

pub(crate) fn detail(step: &Step) -> String {
    let mut text = match step.change {
        StepKind::Added => format!("added {} in {}", step.label, step.path),
        StepKind::Modified => format!("modified {} in {}", step.label, step.path),
        StepKind::Renamed => format!(
            "renamed {} → {} in {}",
            step.from_name.as_deref().unwrap_or("?"),
            step.name,
            step.path
        ),
        StepKind::Moved => format!(
            "moved {} → {}",
            step.from_path.as_deref().unwrap_or("?"),
            step.path
        ),
        StepKind::Split => format!(
            "split from {} {} in {}",
            step.from_name.as_deref().unwrap_or("?"),
            step.label,
            step.from_path.as_deref().unwrap_or("?")
        ),
        StepKind::Joined => format!(
            "joined {} into {} in {}",
            step.from_name.as_deref().unwrap_or("?"),
            step.label,
            step.path
        ),
    };
    if let Some(similarity) = step.similarity {
        text.push_str(&format!(
            " ({}% similar)",
            (similarity * 100.0).round() as u32
        ));
    }
    if step.signature {
        text.push_str(" (signature)");
    }
    text
}

fn step_json(step: &Step) -> Value {
    json!({
        "commit": step.commit.to_hex(),
        "author": {
            "name": step.author.name,
            "email": step.author.email,
            "time": step.author.time,
            "tz": step.author.tz,
        },
        "kind": step.change.as_str(),
        "signature": step.signature,
        "path": step.path,
        "symbol": step.label,
        "name": step.name,
        "from_name": step.from_name,
        "from_path": step.from_path,
        "similarity": step.similarity,
    })
}

fn short(oid: Oid) -> String {
    oid.to_hex()[..12].to_string()
}

/// `YYYY-MM-DD HH:MM:SS ±HHMM`, from the seconds and the recorded offset.
fn format_time(seconds: i64, tz: &str) -> String {
    let local = seconds + tz_offset(tz);
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = secs / 3_600;
    let minute = (secs % 3_600) / 60;
    let second = secs % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} {tz}")
}

fn tz_offset(tz: &str) -> i64 {
    let sign = if tz.starts_with('-') { -1 } else { 1 };
    let digits: String = tz.chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 4 {
        return 0;
    }
    let hours: i64 = digits[..2].parse().unwrap_or(0);
    let minutes: i64 = digits[2..].parse().unwrap_or(0);
    sign * (hours * 3_600 + minutes * 60)
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::{civil_from_days, format_time};

    #[test]
    fn a_known_date_is_formatted() {
        assert_eq!(format_time(0, "+0000"), "1970-01-01 00:00:00 +0000");
        assert_eq!(
            format_time(1_700_000_000, "+0100"),
            "2023-11-14 23:13:20 +0100"
        );
    }

    #[test]
    fn a_leap_day_survives() {
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }
}
