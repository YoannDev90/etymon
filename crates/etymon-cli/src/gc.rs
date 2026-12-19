//! Collecting unreachable objects.

use anyhow::{Context, Result, anyhow, bail};
use etymon_core::id::Id128;
use etymon_core::oid::Oid;
use etymon_log::{Entry, EntryId, Log, Operation};
use etymon_repo::Repo;
use serde_json::json;
use std::fs;

use crate::json;
use crate::remote;
use crate::{EpochAction, GcAction, actor, discover, now_seconds};

/// Collects objects no root reaches, or manages collection epochs.
struct GcReport {
    dry_run: bool,
    epochs: Vec<String>,
    checked: usize,
    reachable: usize,
    changed: Vec<Oid>,
    changed_total: usize,
    truncated: bool,
}

pub fn run(
    dry_run: bool,
    action: Option<GcAction>,
    limit: usize,
    recursive: bool,
    json_output: bool,
) -> Result<()> {
    if recursive && action.is_some() {
        bail!("--recursive cannot be used with gc epoch actions");
    }
    match action {
        Some(GcAction::Epoch { action }) => match action {
            EpochAction::Open => open_epoch(json_output),
            EpochAction::List => list_epochs(json_output),
            EpochAction::Close { id } => close_epoch(&id, json_output),
        },
        None => {
            let repo = discover()?;
            if recursive {
                let mut reports = Vec::new();
                collect_reports(&repo, ".", dry_run, limit, &mut reports)?;
                if json_output {
                    let mut checked = 0;
                    let mut reachable = 0;
                    let mut changed_total = 0;
                    let repositories: Vec<_> = reports
                        .iter()
                        .map(|(label, report)| {
                            checked += report.checked;
                            reachable += report.reachable;
                            changed_total += report.changed_total;
                            gc_entry(report, label)
                        })
                        .collect();
                    json::emit(&json::value(
                        "gc",
                        json!({
                            "dry_run": dry_run,
                            "checked": checked,
                            "reachable": reachable,
                            "changed_total": changed_total,
                            "repositories": repositories,
                        }),
                    ))?;
                } else {
                    for (label, report) in &reports {
                        emit(report, Some(label))?;
                    }
                }
                return Ok(());
            }
            let report = collect_in(&repo, dry_run, limit)?;
            if json_output {
                json::emit(&json::value("gc", report_value(&report)))?;
                Ok(())
            } else {
                emit(&report, None)
            }
        }
    }
}

fn report_value(report: &GcReport) -> serde_json::Value {
    let changed: Vec<String> = report.changed.iter().map(|oid| oid.to_hex()).collect();
    json!({
        "dry_run": report.dry_run,
        "epochs": report.epochs,
        "checked": report.checked,
        "reachable": report.reachable,
        "would_remove": if report.dry_run { Some(changed.clone()) } else { None },
        "would_remove_total": if report.dry_run { Some(report.changed_total) } else { None },
        "removed": if report.dry_run { None } else { Some(changed) },
        "removed_total": if report.dry_run { None } else { Some(report.changed_total) },
        "truncated": report.truncated,
    })
}

fn collect_reports(
    repo: &Repo,
    label: &str,
    dry_run: bool,
    limit: usize,
    reports: &mut Vec<(String, GcReport)>,
) -> Result<()> {
    reports.push((label.to_string(), collect_in(repo, dry_run, limit)?));
    let root = Repo::metadata_dir(repo.root()).join("submodules");
    if !root.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(&root).with_context(|| format!("read {}", root.display()))? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_dir() || !path.join(".etymon").join("repo").is_file() {
            continue;
        }
        let child = Repo::open(&path)?;
        let child_label = format!("{label}/submodules/{}", entry.file_name().to_string_lossy());
        collect_reports(&child, &child_label, dry_run, limit, reports)?;
    }
    Ok(())
}

fn collect_in(repo: &Repo, dry_run: bool, limit: usize) -> Result<GcReport> {
    let _gc = repo.lock_gc_exclusive()?;
    // The collection guard keeps writers from building objects; the log lock
    // keeps a daemon or another append from moving the roots under the sweep.
    // If the log is already held, refusing is the only safe answer.
    let log = Log::open_writer(repo.log_dir()).map_err(|error| match error {
        etymon_log::Error::Io(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
            anyhow!("another writer holds the log")
        }
        other => other.into(),
    })?;
    let epochs = etymon_gc::active_epochs(repo, &log)?;
    let roots = etymon_gc::roots(repo, &log).with_context(|| "collect the roots")?;
    let roots: Vec<_> = roots.into_iter().collect();

    let (changed, total, checked, reachable) = if dry_run {
        let plan = etymon_gc::plan(repo.objects(), &roots)?;
        let total = plan.unreachable.len();
        (
            plan.unreachable,
            total,
            plan.reachable + total,
            plan.reachable,
        )
    } else {
        let report = etymon_gc::collect(repo.objects(), &roots)?;
        let total = report.removed.len();
        (
            report.removed,
            total,
            report.reachable + total,
            report.reachable,
        )
    };
    let shown = if limit == 0 {
        changed.len()
    } else {
        changed.len().min(limit)
    };
    Ok(GcReport {
        dry_run,
        epochs: epochs.iter().map(|epoch| epoch.id.to_hex()).collect(),
        checked,
        reachable,
        changed: changed.into_iter().take(shown).collect(),
        changed_total: total,
        truncated: shown < total,
    })
}

fn gc_entry(report: &GcReport, label: &str) -> serde_json::Value {
    let changed: Vec<String> = report.changed.iter().map(|oid| oid.to_hex()).collect();
    json!({
        "repository": label,
        "dry_run": report.dry_run,
        "epochs": report.epochs,
        "checked": report.checked,
        "reachable": report.reachable,
        "would_remove": if report.dry_run { Some(changed.clone()) } else { None },
        "would_remove_total": if report.dry_run { Some(report.changed_total) } else { None },
        "removed": if report.dry_run { None } else { Some(changed) },
        "removed_total": if report.dry_run { None } else { Some(report.changed_total) },
        "truncated": report.truncated,
    })
}

fn emit(report: &GcReport, label: Option<&str>) -> Result<()> {
    if let Some(label) = label {
        println!("repository {label}");
    }
    if !report.epochs.is_empty() {
        println!("{} active GC epoch(s)", report.epochs.len());
    }
    if report.dry_run {
        for oid in &report.changed {
            println!("would remove {oid}");
        }
        if report.truncated {
            println!(
                "... {} more object(s)",
                report.changed_total - report.changed.len()
            );
        }
        println!(
            "checked {} object(s): {} reachable, {} unreachable (dry run)",
            report.checked, report.reachable, report.changed_total
        );
    } else {
        for oid in &report.changed {
            println!("removed {oid}");
        }
        if report.truncated {
            println!(
                "... {} more object(s)",
                report.changed_total - report.changed.len()
            );
        }
        println!(
            "checked {} object(s): {} reachable, {} removed",
            report.checked, report.reachable, report.changed_total
        );
    }
    Ok(())
}

fn open_epoch(json_output: bool) -> Result<()> {
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
    let mut log = Log::open(repo.log_dir())?;
    let roots = etymon_gc::base_roots(&repo, &log).with_context(|| "collect the roots")?;
    let id = Id128::now();
    let commit = etymon_gc::write_epoch(&repo, id, now_seconds(), &roots)?;
    let entry = entry(
        &log,
        vec![Operation::RefUpdated {
            name: etymon_gc::epoch_ref(id),
            old: Oid::ZERO,
            new: commit,
        }],
    );
    remote::append(&mut log, entry)?;
    if json_output {
        json::emit(&json::value(
            "gc",
            json!({
                "action": "epoch-open",
                "epoch": id.to_hex(),
                "commit": commit.to_hex(),
                "roots": roots.len(),
            }),
        ))?;
    } else {
        println!(
            "opened GC epoch {} at {} ({} roots)",
            id,
            commit,
            roots.len()
        );
    }
    Ok(())
}

fn list_epochs(json_output: bool) -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let epochs = etymon_gc::active_epochs(&repo, &log)?;
    if json_output {
        let epochs: Vec<_> = epochs
            .iter()
            .map(|epoch| {
                json!({
                    "epoch": epoch.id.to_hex(),
                    "commit": epoch.commit.to_hex(),
                    "roots": epoch.roots.len(),
                })
            })
            .collect();
        json::emit(&json::value(
            "gc",
            json!({"action": "epoch-list", "epochs": epochs}),
        ))?;
        return Ok(());
    }
    if epochs.is_empty() {
        println!("no active GC epochs");
        return Ok(());
    }
    for epoch in epochs {
        println!("{} {} {} roots", epoch.id, epoch.commit, epoch.roots.len());
    }
    Ok(())
}

fn close_epoch(raw: &str, json_output: bool) -> Result<()> {
    let id = Id128::from_hex(raw).with_context(|| format!("{raw} is not an epoch identifier"))?;
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
    let mut log = Log::open(repo.log_dir())?;
    let name = etymon_gc::epoch_ref(id);
    let old = log
        .state()
        .refs
        .get(&name)
        .copied()
        .ok_or_else(|| anyhow!("no active GC epoch {id}"))?;
    let entry = entry(
        &log,
        vec![Operation::RefUpdated {
            name,
            old,
            new: Oid::ZERO,
        }],
    );
    remote::append(&mut log, entry)?;
    if json_output {
        json::emit(&json::value(
            "gc",
            json!({"action": "epoch-close", "epoch": id.to_hex(), "changed": true}),
        ))?;
    } else {
        println!("closed GC epoch {id}");
    }
    Ok(())
}

fn entry(log: &Log, operations: Vec<Operation>) -> Entry {
    let state = log.state();
    Entry {
        previous: None,
        id: EntryId::now(),
        actor: actor(),
        epoch: state.epoch.max(1),
        sequence: state.sequence + 1,
        time: now_seconds(),
        operations,
    }
}
