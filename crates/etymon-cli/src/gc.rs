//! Collecting unreachable objects.

use anyhow::{Context, Result, anyhow};
use etymon_log::Log;

use crate::discover;

/// Collects objects no root reaches, or reports what would be collected.
pub fn run(dry_run: bool) -> Result<()> {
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
