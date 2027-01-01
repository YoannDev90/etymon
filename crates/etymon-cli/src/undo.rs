//! `etymon undo`: put the refs back, from the log.
//!
//! Every ref move is an entry, so undoing is a computation over entries that are
//! already there: the inverse of `ref.updated` is `ref.updated` with the oids
//! swapped, and the entry carries `op: undo` naming what it reverses. Nothing is
//! rewritten and nothing is deleted — a log that can forget is a log that cannot
//! be audited.
//!
//! Objects are not undone. They are content-addressed, and `gc` collects what
//! nothing reaches, so an undone entry's objects become unreachable on their own.

use anyhow::{Result, bail};
use etymon_core::oid::Oid;
use etymon_log::{Entry, EntryId, Log, Operation};
use etymon_refs::Head;
use etymon_repo::sync_tree;

use crate::semantic::tree_of;
use crate::switch::refuse_local_changes;
use crate::{actor, discover, json, now_seconds, remote};

/// What the caller asked to reverse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// The last entry that moved a ref.
    Last,
    /// Every entry after this sequence.
    To(u64),
    /// Every ref move this principal made.
    Actor(String),
}

/// One ref going back to where it was.
struct Move {
    name: String,
    from: Oid,
    to: Oid,
}

/// What an undo would do, or did.
struct Plan {
    sequences: Vec<u64>,
    skipped: Vec<u64>,
    moves: Vec<Move>,
    stale: Vec<(String, Oid)>,
}

/// Reverts ref moves the log recorded, as one new entry.
pub fn undo(selection: Selection, dry_run: bool, force: bool, json_output: bool) -> Result<()> {
    let repo = discover()?;
    let mut log = Log::open(repo.log_dir())?;
    let plan = plan(&log, &selection, force)?;

    if !plan.stale.is_empty() {
        let names: Vec<&str> = plan.stale.iter().map(|(name, _)| name.as_str()).collect();
        bail!(
            "{} moved since; undo would clobber it. Run the undo again with --force to leave {} alone",
            names.join(", "),
            if names.len() == 1 { "it" } else { "them" }
        );
    }

    if plan.moves.is_empty() {
        if json_output {
            json::emit(&json::value(
                "undo",
                serde_json::json!({
                    "dry_run": dry_run,
                    "reverted": plan.sequences,
                    "skipped": plan.skipped,
                    "moves": Vec::<serde_json::Value>::new(),
                }),
            ))?;
        } else {
            println!("nothing to undo: the refs are where the log says they are");
        }
        return Ok(());
    }

    if json_output {
        let moves: Vec<serde_json::Value> = plan
            .moves
            .iter()
            .map(|one| {
                serde_json::json!({
                    "name": one.name,
                    "from": one.from.to_hex(),
                    "to": one.to.to_hex(),
                })
            })
            .collect();
        json::emit(&json::value(
            "undo",
            serde_json::json!({
                "dry_run": dry_run,
                "reverted": plan.sequences,
                "skipped": plan.skipped,
                "moves": moves,
            }),
        ))?;
    } else {
        report(&plan, dry_run);
    }
    if dry_run {
        return Ok(());
    }

    let head = Head::read_or_default(&repo.head_path())?;
    let branch = match &head {
        Head::Symbolic(name) => plan.moves.iter().find(|one| one.name == *name),
        Head::Detached(_) => None,
    };
    let trees = match branch {
        Some(one) if one.to == Oid::ZERO => bail!(
            "undone, {} would not exist, and it is the branch this worktree has checked out; \
             switch to another branch first",
            one.name
        ),
        Some(one) => {
            refuse_local_changes(&repo, head.resolve(&log))?;
            Some((tree_of(&repo, one.from)?, tree_of(&repo, one.to)?))
        }
        None => None,
    };

    let epoch = log.state().epoch.max(1);
    let sequence = log.state().sequence + 1;
    let mut operations = vec![Operation::Undo {
        sequences: plan.sequences.clone(),
    }];
    for one in &plan.moves {
        operations.push(Operation::RefUpdated {
            name: one.name.clone(),
            old: one.from,
            new: one.to,
        });
    }
    let entry = Entry {
        previous: None,
        id: EntryId::now(),
        actor: actor(),
        epoch,
        sequence,
        time: now_seconds(),
        operations,
    };
    remote::append(&mut log, entry)?;

    if let Some((previous, tree)) = trees {
        sync_tree(tree, previous, repo.root(), repo.objects())?;
    }
    Ok(())
}

/// Reads the entries and works out where each ref goes.
fn plan(log: &Log, selection: &Selection, force: bool) -> Result<Plan> {
    let entries = log.entries();
    let (chosen, skipped) = select(&entries, selection)?;

    // A ref goes back to the `old` of the earliest chosen entry that moved it, and
    // stays put if the current value is not what the latest chosen entry left.
    let mut order: Vec<&str> = Vec::new();
    let mut first: Vec<(&str, Oid)> = Vec::new();
    let mut last: Vec<(&str, Oid)> = Vec::new();
    for entry in &chosen {
        for operation in &entry.operations {
            let Operation::RefUpdated { name, old, new } = operation else {
                continue;
            };
            if !order.contains(&name.as_str()) {
                order.push(name);
                first.push((name, *old));
            }
            match last.iter_mut().find(|(other, _)| *other == name.as_str()) {
                Some(pair) => pair.1 = *new,
                None => last.push((name, *new)),
            }
        }
    }

    let mut moves = Vec::new();
    let mut stale = Vec::new();
    for name in order {
        let to = first
            .iter()
            .find(|(other, _)| *other == name)
            .map(|(_, oid)| *oid)
            .expect("a ref with a target");
        let left = last
            .iter()
            .find(|(other, _)| *other == name)
            .map(|(_, oid)| *oid)
            .expect("a ref with a current value");
        let current = log.state().refs.get(name).copied().unwrap_or(Oid::ZERO);
        if current != left {
            if !force {
                stale.push((name.to_string(), current));
            }
            continue;
        }
        if current != to {
            moves.push(Move {
                name: name.to_string(),
                from: current,
                to,
            });
        }
    }

    Ok(Plan {
        sequences: chosen.iter().map(|entry| entry.sequence).collect(),
        skipped,
        moves,
        stale,
    })
}

/// Which entries to reverse, and which ones have no ref move to reverse.
fn select<'a>(entries: &'a [Entry], selection: &Selection) -> Result<(Vec<&'a Entry>, Vec<u64>)> {
    let moves_a_ref = |entry: &Entry| {
        entry
            .operations
            .iter()
            .any(|operation| matches!(operation, Operation::RefUpdated { .. }))
    };
    match selection {
        Selection::Last => {
            let Some(last) = entries.iter().rev().find(|entry| moves_a_ref(entry)) else {
                return Ok((Vec::new(), Vec::new()));
            };
            let skipped = entries
                .iter()
                .filter(|entry| entry.sequence > last.sequence)
                .map(|entry| entry.sequence)
                .collect();
            Ok((vec![last], skipped))
        }
        Selection::To(sequence) => {
            let chosen: Vec<&Entry> = entries
                .iter()
                .filter(|entry| entry.sequence > *sequence && moves_a_ref(entry))
                .collect();
            let skipped = entries
                .iter()
                .filter(|entry| entry.sequence > *sequence && !moves_a_ref(entry))
                .map(|entry| entry.sequence)
                .collect();
            if chosen.is_empty() {
                bail!("no entry after sequence {sequence} moves a ref");
            }
            Ok((chosen, skipped))
        }
        Selection::Actor(who) => {
            let chosen: Vec<&Entry> = entries
                .iter()
                .filter(|entry| entry.actor == *who && moves_a_ref(entry))
                .collect();
            if chosen.is_empty() {
                bail!("{who} moved no ref");
            }
            Ok((chosen, Vec::new()))
        }
    }
}

fn report(plan: &Plan, dry_run: bool) {
    let count = plan.sequences.len();
    println!(
        "{} {count} entry{}: {}",
        if dry_run {
            "undo would revert"
        } else {
            "undo reverted"
        },
        if count == 1 { "" } else { "s" },
        joined(&plan.sequences)
    );
    for one in &plan.moves {
        println!("  {}: {} -> {}", one.name, one.from, one.to);
    }
    if !plan.skipped.is_empty() {
        println!(
            "skipped {} entr{} with no ref move: {}",
            plan.skipped.len(),
            if plan.skipped.len() == 1 { "y" } else { "ies" },
            joined(&plan.skipped)
        );
    }
    if dry_run {
        println!("nothing written");
    }
}

fn joined(sequences: &[u64]) -> String {
    sequences
        .iter()
        .map(u64::to_string)
        .collect::<Vec<String>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::{Selection, plan, select};
    use etymon_core::oid::Oid;
    use etymon_log::{Entry, EntryId, Operation};

    fn entry(sequence: u64, actor: &str, operations: Vec<Operation>) -> Entry {
        Entry {
            previous: None,
            id: EntryId::now(),
            actor: actor.to_string(),
            epoch: 1,
            sequence,
            time: 0,
            operations,
        }
    }

    fn move_ref(name: &str) -> Operation {
        Operation::RefUpdated {
            name: name.to_string(),
            old: Oid::ZERO,
            new: Oid::ZERO,
        }
    }

    fn sequences(entries: &[&Entry]) -> Vec<u64> {
        entries.iter().map(|entry| entry.sequence).collect()
    }

    #[test]
    fn the_last_move_is_the_newest_one_and_later_entries_are_skipped() {
        let log = vec![
            entry(1, "uid:1", vec![move_ref("refs/heads/main")]),
            entry(
                2,
                "uid:1",
                vec![Operation::PolicySet {
                    key: "a".to_string(),
                    value: "b".to_string(),
                }],
            ),
            entry(3, "uid:1", vec![move_ref("refs/heads/main")]),
            entry(4, "uid:1", vec![move_ref("refs/heads/main")]),
        ];
        let (chosen, skipped) = select(&log, &Selection::Last).expect("select");
        assert_eq!(sequences(&chosen), vec![4]);
        assert!(skipped.is_empty());

        // An entry that moves no ref is not the last move, whatever came after it.
        let log = vec![log[0].clone(), log[1].clone()];
        let (chosen, skipped) = select(&log, &Selection::Last).expect("select");
        assert_eq!(sequences(&chosen), vec![1]);
        assert_eq!(skipped, vec![2]);
    }

    #[test]
    fn a_range_stops_at_the_sequence_and_reports_what_it_cannot_reverse() {
        let log = vec![
            entry(1, "uid:1", vec![move_ref("refs/heads/a")]),
            entry(2, "uid:1", vec![move_ref("refs/heads/b")]),
            entry(3, "uid:1", vec![move_ref("refs/heads/c")]),
        ];
        let (chosen, skipped) = select(&log, &Selection::To(1)).expect("select");
        assert_eq!(sequences(&chosen), vec![2, 3]);
        assert!(skipped.is_empty());

        let (chosen, _) = select(&log, &Selection::To(2)).expect("select");
        assert_eq!(sequences(&chosen), vec![3]);

        assert!(select(&log, &Selection::To(3)).is_err());
    }

    fn oid(n: u8) -> Oid {
        Oid::from_hex(&format!("{n:02x}").repeat(32)).expect("oid")
    }

    fn appended(log: &mut etymon_log::Log, actor: &str, old: Oid, new: Oid) {
        log.append_exclusive(entry(
            0,
            actor,
            vec![Operation::RefUpdated {
                name: "refs/heads/main".to_string(),
                old,
                new,
            }],
        ))
        .expect("append");
    }

    #[test]
    fn a_ref_that_moved_since_is_refused_or_left_alone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut log = etymon_log::Log::open(dir.path()).expect("log");
        appended(&mut log, "uid:1", Oid::ZERO, oid(1));
        appended(&mut log, "agent:x", oid(1), oid(2));
        appended(&mut log, "uid:1", oid(2), oid(3));

        // The agent's move is not the last one, so putting it back would clobber
        // what came after it.
        let refused = plan(&log, &Selection::Actor("agent:x".to_string()), false).expect("plan");
        assert!(refused.moves.is_empty());
        assert_eq!(refused.stale.len(), 1);
        assert_eq!(refused.stale[0].0, "refs/heads/main");

        // `--force` leaves that ref alone instead of refusing the whole undo.
        let forced = plan(&log, &Selection::Actor("agent:x".to_string()), true).expect("plan");
        assert!(forced.moves.is_empty());
        assert!(forced.stale.is_empty());
    }

    #[test]
    fn a_range_nets_to_where_the_ref_was_before_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut log = etymon_log::Log::open(dir.path()).expect("log");
        appended(&mut log, "uid:1", Oid::ZERO, oid(1));
        appended(&mut log, "uid:1", oid(1), oid(2));
        appended(&mut log, "uid:1", oid(2), oid(3));

        // Everything after the first entry, put back as a set: `main` returns to
        // what it was before the range, not to the middle of it.
        let whole = plan(&log, &Selection::To(1), false).expect("plan");
        assert_eq!(whole.sequences, vec![2, 3]);
        assert_eq!(whole.moves.len(), 1);
        assert_eq!(whole.moves[0].to, oid(1));

        // The newest move alone is the `Last` selection.
        let last = plan(&log, &Selection::Last, false).expect("plan");
        assert_eq!(last.sequences, vec![3]);
        assert_eq!(last.moves[0].to, oid(2));
    }

    #[test]
    fn a_principal_selects_only_its_own_moves() {
        let log = vec![
            entry(1, "uid:1", vec![move_ref("refs/heads/a")]),
            entry(2, "agent:7f3a", vec![move_ref("refs/heads/b")]),
            entry(3, "uid:1", vec![move_ref("refs/heads/c")]),
        ];
        let (chosen, _) =
            select(&log, &Selection::Actor("agent:7f3a".to_string())).expect("select");
        assert_eq!(sequences(&chosen), vec![2]);

        assert!(select(&log, &Selection::Actor("agent:nobody".to_string())).is_err());
    }
}
