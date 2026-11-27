//! Collecting unreachable objects.

use anyhow::{Context, Result, anyhow};
use etymon_core::id::Id128;
use etymon_core::oid::Oid;
use etymon_log::{Entry, EntryId, Log, Operation};

use crate::remote;
use crate::{EpochAction, GcAction, actor, discover, now_seconds};

/// Collects objects no root reaches, or manages collection epochs.
pub fn run(dry_run: bool, action: Option<GcAction>) -> Result<()> {
    match action {
        Some(GcAction::Epoch { action }) => match action {
            EpochAction::Open => open_epoch(),
            EpochAction::List => list_epochs(),
            EpochAction::Close { id } => close_epoch(&id),
        },
        None => collect(dry_run),
    }
}

fn collect(dry_run: bool) -> Result<()> {
    let repo = discover()?;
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
    let epochs = etymon_gc::active_epochs(&repo, &log)?;
    if !epochs.is_empty() {
        println!("{} active GC epoch(s)", epochs.len());
    }
    let roots = etymon_gc::roots(&repo, &log).with_context(|| "collect the roots")?;
    let roots: Vec<_> = roots.into_iter().collect();

    if dry_run {
        let plan = etymon_gc::plan(repo.objects(), &roots)?;
        for oid in &plan.unreachable {
            println!("would remove {oid}");
        }
        println!(
            "checked {} object(s): {} reachable, {} unreachable (dry run)",
            plan.reachable + plan.unreachable.len(),
            plan.reachable,
            plan.unreachable.len()
        );
        return Ok(());
    }

    let report = etymon_gc::collect(repo.objects(), &roots)?;
    for oid in &report.removed {
        println!("removed {oid}");
    }
    println!(
        "checked {} object(s): {} reachable, {} removed",
        report.reachable + report.removed.len(),
        report.reachable,
        report.removed.len()
    );
    Ok(())
}

fn open_epoch() -> Result<()> {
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
    println!(
        "opened GC epoch {} at {} ({} roots)",
        id,
        commit,
        roots.len()
    );
    Ok(())
}

fn list_epochs() -> Result<()> {
    let repo = discover()?;
    let log = Log::open(repo.log_dir())?;
    let epochs = etymon_gc::active_epochs(&repo, &log)?;
    if epochs.is_empty() {
        println!("no active GC epochs");
        return Ok(());
    }
    for epoch in epochs {
        println!("{} {} {} roots", epoch.id, epoch.commit, epoch.roots.len());
    }
    Ok(())
}

fn close_epoch(raw: &str) -> Result<()> {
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
    println!("closed GC epoch {id}");
    Ok(())
}

fn entry(log: &Log, operations: Vec<Operation>) -> Entry {
    let state = log.state();
    Entry {
        id: EntryId::now(),
        actor: actor(),
        epoch: state.epoch.max(1),
        sequence: state.sequence + 1,
        time: now_seconds(),
        operations,
    }
}
