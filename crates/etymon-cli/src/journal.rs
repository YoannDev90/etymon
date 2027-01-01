//! Who touched what, and when: the attribution journal.
//!
//! The log records the principal that appended each entry, and the history walk
//! records the commits that changed a symbol. Joining the two answers the audit
//! question — "who moved this symbol, with which identity, at which sequence" —
//! as one JSON object per line, so it streams and `jq` reads it without parsing
//! the whole file.

use std::collections::BTreeMap;

use anyhow::Result;
use etymon_core::oid::Oid;
use etymon_log::{Log, Operation};
use serde_json::json;

use crate::discover;
use crate::lineage;

/// The log entry that introduced a commit, by the commit it moved the ref to.
struct Attribution {
    sequence: u64,
    time: i64,
    actor: String,
}

/// Writes the journal as JSONL.
pub fn run(symbol: Option<&str>, actor: Option<&str>, rev: &str, limit: usize) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let mut moved: BTreeMap<Oid, Attribution> = BTreeMap::new();
    for entry in log.entries() {
        for operation in &entry.operations {
            if let Operation::RefUpdated { new, .. } = operation {
                moved.entry(*new).or_insert_with(|| Attribution {
                    sequence: entry.sequence,
                    time: entry.time,
                    actor: entry.actor.clone(),
                });
            }
        }
    }

    let Some(symbol) = symbol else {
        return entries(&log, actor);
    };

    let (_commit, _path, steps) = lineage::collect_steps(&repo, symbol, rev, None, limit)?;
    for step in &steps {
        let Some(attribution) = moved.get(&step.commit()) else {
            continue;
        };
        if !kept(actor, &attribution.actor) {
            continue;
        }
        println!(
            "{}",
            json!({
                "kind": "symbol.changed",
                "sequence": attribution.sequence,
                "time": attribution.time,
                "actor": attribution.actor,
                "commit": step.commit().to_hex(),
                "change": step.change(),
                "symbol": symbol,
                "path": step.path(),
                "name": step.name(),
            })
        );
    }
    Ok(())
}

/// Writes one line per log entry, or one per operation when an entry has several.
fn entries(log: &Log, actor: Option<&str>) -> Result<()> {
    for entry in log.entries() {
        if !kept(actor, &entry.actor) {
            continue;
        }
        for operation in &entry.operations {
            println!(
                "{}",
                json!({
                    "kind": "entry",
                    "sequence": entry.sequence,
                    "time": entry.time,
                    "actor": entry.actor,
                    "operation": operation_name(operation),
                    "detail": detail(operation),
                })
            );
        }
    }
    Ok(())
}

fn kept(actor: Option<&str>, candidate: &str) -> bool {
    actor.is_none_or(|wanted| wanted == candidate)
}

/// The name the log writes for an operation.
fn operation_name(operation: &Operation) -> &'static str {
    match operation {
        Operation::ChangeCreated { .. } => "change.created",
        Operation::ChangeSealed { .. } => "change.sealed",
        Operation::RefUpdated { .. } => "ref.updated",
        Operation::PolicySet { .. } => "policy.set",
        Operation::Undo { .. } => "undo",
        Operation::AuditCheckpoint { .. } => "audit.checkpoint",
    }
}

/// The values of an operation, without the oids that identify an entry.
fn detail(operation: &Operation) -> serde_json::Value {
    match operation {
        Operation::ChangeCreated { change, base } => json!({
            "change": change.to_string(),
            "base": base.to_hex(),
        }),
        Operation::ChangeSealed { change, commit } => json!({
            "change": change.to_string(),
            "commit": commit.to_hex(),
        }),
        Operation::RefUpdated { name, old, new } => json!({
            "name": name,
            "old": old.to_hex(),
            "new": new.to_hex(),
        }),
        Operation::PolicySet { key, value } => json!({ "key": key, "value": value }),
        Operation::Undo { sequences } => json!({ "sequences": sequences }),
        Operation::AuditCheckpoint {
            sequence, state, ..
        } => json!({
            "attested_sequence": sequence,
            "state": state.to_hex(),
        }),
    }
}
