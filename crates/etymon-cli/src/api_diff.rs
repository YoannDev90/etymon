//! How the public surface moved between two revisions.
//!
//! `semantic-diff` answers "what changed?" and includes every private body;
//! `outline` answers "what does this revision expose?" for one revision. This
//! compares the two skeletons, so a consumer of the API sees the three lines that
//! matter instead of a diff of everything else.

use std::collections::BTreeMap;

use anyhow::Result;
use serde_json::{Value, json};

use crate::json;
use crate::outline::modules_at;
use crate::semantic::{cache_for, resolve};

/// One declaration of the surface, keyed by where it is and what it is called.
type Key = (String, String, String);

/// What one revision exposes, flattened for comparison.
fn surface(modules: &[crate::outline::Module]) -> BTreeMap<Key, (String, String, usize)> {
    let mut out = BTreeMap::new();
    for module in modules {
        for declaration in &module.declarations {
            out.insert(
                (
                    module.name.clone(),
                    declaration.owner.clone(),
                    declaration.name.clone(),
                ),
                (
                    declaration.signature.clone(),
                    declaration.path.clone(),
                    declaration.line,
                ),
            );
        }
    }
    out
}

/// What the comparison found.
struct Drift {
    added: Vec<(Key, String, String, usize)>,
    removed: Vec<(Key, String, String, usize)>,
    changed: Vec<(Key, String, String, String, String, usize)>,
}

impl Drift {
    fn empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }

    fn to_json(&self, old: &str, new: &str) -> Value {
        let entry = |key: &Key, signature: &str, path: &str, line: &usize| {
            json!({
                "module": key.0,
                "owner": key.1,
                "name": key.2,
                "signature": signature,
                "path": path,
                "line": line,
            })
        };
        json::value(
            "api-diff",
            json!({
                "from": old,
                "to": new,
                "drift": !self.empty(),
                "added": self.added.iter().map(|(key, signature, path, line)| entry(key, signature, path, line)).collect::<Vec<_>>(),
                "removed": self.removed.iter().map(|(key, signature, path, line)| entry(key, signature, path, line)).collect::<Vec<_>>(),
                "changed": self.changed.iter().map(|(key, before, after, path, before_path, line)| json!({
                    "module": key.0,
                    "owner": key.1,
                    "name": key.2,
                    "from_signature": before,
                    "to_signature": after,
                    "path": path,
                    "from_path": before_path,
                    "line": line,
                })).collect::<Vec<_>>(),
            }),
        )
    }
}

/// Prints how the public surface moved between two revisions.
pub fn run(old: &str, new: &str, path: Option<&str>, check: bool, json_output: bool) -> Result<()> {
    let repo = crate::discover()?;
    let cache = cache_for(&repo)?;
    let old_commit = resolve(&repo, old)?;
    let new_commit = resolve(&repo, new)?;
    let before = surface(&modules_at(&repo, &cache, old_commit, path)?);
    let after = surface(&modules_at(&repo, &cache, new_commit, path)?);

    let mut drift = Drift {
        added: Vec::new(),
        removed: Vec::new(),
        changed: Vec::new(),
    };
    for (key, (signature, file, line)) in &after {
        match before.get(key) {
            None => drift
                .added
                .push((key.clone(), signature.clone(), file.clone(), *line)),
            Some((old_signature, old_path, _)) if old_signature != signature => {
                drift.changed.push((
                    key.clone(),
                    old_signature.clone(),
                    signature.clone(),
                    file.clone(),
                    old_path.clone(),
                    *line,
                ));
            }
            Some(_) => {}
        }
    }
    for (key, (signature, file, line)) in &before {
        if !after.contains_key(key) {
            drift
                .removed
                .push((key.clone(), signature.clone(), file.clone(), *line));
        }
    }

    if json_output {
        json::emit(&drift.to_json(&old_commit.to_hex(), &new_commit.to_hex()))?;
    } else {
        print!("{}", report(&drift, old, new));
    }

    if check && !drift.empty() {
        std::process::exit(1);
    }
    Ok(())
}

/// The human report: one line per declaration that moved.
fn report(drift: &Drift, old: &str, new: &str) -> String {
    if drift.empty() {
        return format!("no change in the public surface between {old} and {new}\n");
    }

    let mut out = String::new();
    for (key, signature, path, line) in &drift.added {
        out.push_str(&format!("+ {}  {signature}  {path}:{line}\n", name(key)));
    }
    for (key, signature, path, line) in &drift.removed {
        out.push_str(&format!("- {}  {signature}  {path}:{line}\n", name(key)));
    }
    for (key, before, after, path, _, line) in &drift.changed {
        out.push_str(&format!(
            "~ {}  {before}  ->  {after}  {path}:{line}\n",
            name(key)
        ));
    }
    out.push_str(&format!(
        "{} change(s): {} added, {} removed, {} changed\n",
        drift.added.len() + drift.removed.len() + drift.changed.len(),
        drift.added.len(),
        drift.removed.len(),
        drift.changed.len()
    ));
    out
}

fn name(key: &Key) -> String {
    format!("{}::{}", key.1, key.2)
}
