//! Epoch-based reachability and reclamation.
//!
//! A collector takes the roots that every active epoch can still see, marks what
//! they reach through commits, trees and tags, and removes the rest. It never
//! guesses: a missing root or a missing child is an error, not an object to drop.

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::path::PathBuf;

use etymon_client::Outbox;
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_log::{Entry, Log, Operation};
use etymon_odb::{Error as OdbError, ObjectDb};
use etymon_refs::{Head, reflog};
use etymon_repo::Repo;
use etymon_repo::tree_builder::Change;
use etymon_workspace::Overlay;

/// Errors from marking or sweeping the object graph.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The object database refused a read, a write or a removal.
    #[error(transparent)]
    Odb(#[from] OdbError),
    /// A root or a referenced object is missing.
    #[error("object {0} is missing")]
    Missing(Oid),
    /// `HEAD` names a ref that is not in the log.
    #[error("HEAD points at missing ref {0}")]
    MissingHeadRef(String),
    /// A workspace directory exists without the state that names its roots.
    #[error("workspace state is missing: {}", .0.display())]
    MissingWorkspaceState(PathBuf),
    /// A ref or `HEAD` error.
    #[error(transparent)]
    Refs(#[from] etymon_refs::Error),
    /// A repository error.
    #[error(transparent)]
    Repo(#[from] etymon_repo::Error),
    /// An offline outbox error.
    #[error(transparent)]
    Client(#[from] etymon_client::Error),
    /// A workspace overlay error.
    #[error(transparent)]
    Workspace(#[from] etymon_workspace::Error),
    /// A filesystem error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// What one collection pass did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Objects reachable from the roots, including the roots themselves.
    pub reachable: usize,
    /// Objects removed because no root reached them.
    pub removed: Vec<Oid>,
}

/// What a collection would do, without changing the database.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Objects reachable from the roots, including the roots themselves.
    pub reachable: usize,
    /// Objects no root reaches, in identifier order.
    pub unreachable: Vec<Oid>,
}

/// Marks every object reachable from `roots`.
///
/// The roots must cover every active epoch. A commit reaches its tree and parents,
/// a tree reaches its entries, and a tag reaches its target.
pub fn reachable(db: &ObjectDb, roots: &[Oid]) -> Result<BTreeSet<Oid>, Error> {
    let mut seen = BTreeSet::new();
    let mut queue: VecDeque<Oid> = roots.iter().copied().collect();

    while let Some(oid) = queue.pop_front() {
        if !seen.insert(oid) {
            continue;
        }
        let object = db.read(oid).map_err(|error| match error {
            OdbError::NotFound(_) => Error::Missing(oid),
            other => Error::Odb(other),
        })?;
        match object {
            Object::Blob(_) => {}
            Object::Tree(tree) => {
                queue.extend(tree.entries().iter().map(|entry| entry.oid));
            }
            Object::Commit(commit) => {
                queue.push_back(commit.tree);
                queue.extend(commit.parents);
            }
            Object::Tag(tag) => queue.push_back(tag.object),
        }
    }

    Ok(seen)
}

/// Marks every object reachable from the roots and lists what would be removed.
///
/// This is the shared half of [`collect`]: a dry run and a real collection see
/// exactly the same roots and the same reachable set.
pub fn plan(db: &ObjectDb, roots: &[Oid]) -> Result<Plan, Error> {
    let reachable = reachable(db, roots)?;
    let unreachable = db
        .oids()?
        .into_iter()
        .filter(|oid| !reachable.contains(oid))
        .collect();
    Ok(Plan {
        reachable: reachable.len(),
        unreachable,
    })
}

/// Marks from `roots`, then removes every object they do not reach.
pub fn collect(db: &ObjectDb, roots: &[Oid]) -> Result<Report, Error> {
    let plan = plan(db, roots)?;
    let mut removed = Vec::new();
    for oid in &plan.unreachable {
        if db.remove(*oid)? {
            removed.push(*oid);
        }
    }
    Ok(Report {
        reachable: plan.reachable,
        removed,
    })
}

/// Collects every root the repository still needs.
///
/// The roots are the current refs and `HEAD`, every old value in the reflog,
/// branches marked ready, change bases and sealed commits, each workspace's
/// base commit and overlay blobs, and entries still queued in the offline
/// outbox. A root that cannot be read is an error: a collection that guessed
/// would delete something a writer still needs.
pub fn roots(repo: &Repo, log: &Log) -> Result<BTreeSet<Oid>, Error> {
    let mut roots = BTreeSet::new();

    for oid in log.state().refs.values() {
        insert(&mut roots, *oid);
    }

    match Head::read_or_default(&repo.head_path())? {
        Head::Symbolic(name) => match log.state().refs.get(&name) {
            Some(oid) => insert(&mut roots, *oid),
            // An unborn branch is not a missing object: there is simply nothing
            // to keep yet. Any other missing ref is a broken root.
            None if name == etymon_refs::MAIN => {}
            None => return Err(Error::MissingHeadRef(name)),
        },
        Head::Detached(oid) => {
            if oid == Oid::ZERO {
                return Err(Error::Missing(oid));
            }
            roots.insert(oid);
        }
    }

    for entry in reflog(log, None) {
        insert(&mut roots, entry.old);
        insert(&mut roots, entry.new);
    }

    for ready in repo.read_ready_strict()? {
        if ready.commit == Oid::ZERO {
            return Err(Error::Missing(ready.commit));
        }
        insert(&mut roots, ready.commit);
        // A branch that moved after approval is no longer approved, but its
        // current tip is still a branch a reviewer marked ready. Keep it too.
        let name = if ready.branch.starts_with("refs/") {
            ready.branch.clone()
        } else {
            format!("refs/heads/{}", ready.branch)
        };
        if let Some(oid) = log.state().refs.get(&name) {
            insert(&mut roots, *oid);
        }
    }

    for state in log.state().changes.values() {
        insert(&mut roots, state.base);
        if let Some(commit) = state.sealed {
            if commit == Oid::ZERO {
                return Err(Error::Missing(commit));
            }
            roots.insert(commit);
        }
    }

    roots.extend(workspace_roots(repo)?);
    roots.extend(outbox_roots(repo)?);
    Ok(roots)
}

fn outbox_roots(repo: &Repo) -> Result<BTreeSet<Oid>, Error> {
    let mut roots = BTreeSet::new();
    let directory = repo.outbox_dir();
    if !directory.exists() {
        return Ok(roots);
    }
    for entry in Outbox::open(directory)?.entries()? {
        insert_entry_roots(&mut roots, &entry);
    }
    Ok(roots)
}

fn insert_entry_roots(roots: &mut BTreeSet<Oid>, entry: &Entry) {
    for operation in &entry.operations {
        match operation {
            Operation::ChangeCreated { base, .. } => insert(roots, *base),
            Operation::ChangeSealed { commit, .. } => insert(roots, *commit),
            Operation::RefUpdated { old, new, .. } => {
                insert(roots, *old);
                insert(roots, *new);
            }
        }
    }
}

fn insert(roots: &mut BTreeSet<Oid>, oid: Oid) {
    if oid != Oid::ZERO {
        roots.insert(oid);
    }
}

fn workspace_roots(repo: &Repo) -> Result<BTreeSet<Oid>, Error> {
    let mut roots = BTreeSet::new();
    let directory = repo.workspaces_dir();
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(roots),
        Err(error) => return Err(Error::Io(error)),
    };

    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let state = entry.path().join("state");
        let bytes = match fs::read(&state) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::MissingWorkspaceState(state));
            }
            Err(error) => return Err(Error::Io(error)),
        };
        let overlay = Overlay::decode(&bytes)?;
        insert(&mut roots, overlay.base);
        for change in overlay.entries().values() {
            if let Change::Put { oid, .. } = change {
                if *oid == Oid::ZERO {
                    return Err(Error::Missing(*oid));
                }
                roots.insert(*oid);
            }
        }
    }

    Ok(roots)
}

#[cfg(test)]
mod tests {
    use etymon_core::object::Object;
    use etymon_core::oid::Oid;
    use etymon_core::tree::{EntryMode, Tree, TreeEntry};
    use etymon_odb::ObjectDb;

    use super::{Error, collect, reachable};

    #[test]
    fn a_tree_keeps_what_it_names_and_drops_the_rest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = ObjectDb::open(dir.path());
        let kept = db
            .write_object(&Object::Blob(b"kept".to_vec()))
            .expect("write");
        let dropped = db
            .write_object(&Object::Blob(b"dropped".to_vec()))
            .expect("write");
        let tree = Tree::new(vec![
            TreeEntry::new(EntryMode::File, b"kept", kept).expect("entry"),
        ])
        .expect("tree");
        let root = db.write_object(&Object::Tree(tree)).expect("write");

        let report = collect(&db, &[root]).expect("collect");
        assert_eq!(report.reachable, 2);
        assert_eq!(report.removed, vec![dropped]);
        assert!(db.contains(root));
        assert!(db.contains(kept));
        assert!(!db.contains(dropped));
    }

    #[test]
    fn a_missing_root_is_an_error_not_a_sweep() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = ObjectDb::open(dir.path());
        let orphan = db
            .write_object(&Object::Blob(b"orphan".to_vec()))
            .expect("write");

        assert!(matches!(collect(&db, &[Oid::ZERO]), Err(Error::Missing(_))));
        assert!(db.contains(orphan));
    }

    #[test]
    fn reachability_follows_commits_trees_and_tags() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = ObjectDb::open(dir.path());
        let blob = db
            .write_object(&Object::Blob(b"content".to_vec()))
            .expect("write");
        let tree = Tree::new(vec![
            TreeEntry::new(EntryMode::File, b"file", blob).expect("entry"),
        ])
        .expect("tree");
        let tree = db.write_object(&Object::Tree(tree)).expect("write");
        let commit = etymon_core::commit::Commit {
            tree,
            parents: Vec::new(),
            author: etymon_core::commit::Identity::new("alice", "alice@example.com", 1, "+0000")
                .expect("identity"),
            committer: etymon_core::commit::Identity::new("alice", "alice@example.com", 1, "+0000")
                .expect("identity"),
            extra: Vec::new(),
            message: b"one".to_vec(),
        };
        let commit = db
            .write_object(&Object::Commit(commit))
            .expect("write commit");
        let tag = etymon_core::tag::Tag {
            object: commit,
            target_type: etymon_core::object::ObjectType::Commit,
            name: "v1".to_string(),
            tagger: None,
            extra: Vec::new(),
            message: b"release".to_vec(),
        };
        let tag = db.write_object(&Object::Tag(tag)).expect("write tag");

        let seen = reachable(&db, &[tag]).expect("mark");
        assert!(seen.contains(&tag));
        assert!(seen.contains(&commit));
        assert!(seen.contains(&tree));
        assert!(seen.contains(&blob));
        assert_eq!(seen.len(), 4);
    }
}

#[cfg(test)]
mod roots_tests {
    use std::fs;

    use etymon_client::Outbox;
    use etymon_core::commit::Identity;
    use etymon_core::object::Object;
    use etymon_core::oid::Oid;
    use etymon_core::tree::Tree;
    use etymon_log::{ChangeId, Entry, EntryId, Log, Operation};
    use etymon_refs::Head;
    use etymon_repo::{Ready, Repo, create_commit};
    use etymon_workspace::Workspace;

    use super::{collect, plan, roots};

    fn identity() -> Identity {
        Identity::new("tester", "tester@example.com", 1, "+0000").expect("identity")
    }

    fn commit(repo: &Repo, parent: Option<Oid>, message: &str) -> Oid {
        let tree = repo
            .write_object(&Object::Tree(Tree::new(Vec::new()).expect("tree")))
            .expect("write tree");
        let parents: Vec<Oid> = parent.into_iter().collect();
        create_commit(
            repo,
            tree,
            &parents,
            &identity(),
            &identity(),
            message.as_bytes(),
            Vec::new(),
        )
        .expect("commit")
    }

    fn append(log: &mut Log, operations: Vec<Operation>) {
        let sequence = log.state().sequence + 1;
        let epoch = log.state().epoch.max(1);
        log.append(Entry {
            id: EntryId::now(),
            actor: "tester".to_string(),
            epoch,
            sequence,
            time: 1,
            operations,
        })
        .expect("append");
    }

    #[test]
    fn every_root_kind_survives_collection() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = Repo::init(dir.path()).expect("init");
        let first = commit(&repo, None, "first");
        let reflog_only = commit(&repo, Some(first), "reflog only");
        let ready = commit(&repo, Some(first), "ready");
        let sealed = commit(&repo, Some(first), "sealed");
        let offline = commit(&repo, Some(first), "offline");
        let change_base = commit(&repo, Some(first), "change base");
        let workspace_base = commit(&repo, Some(first), "workspace base");
        let detached = commit(&repo, Some(first), "detached");
        let orphan = repo
            .write_object(&Object::Blob(b"orphan".to_vec()))
            .expect("orphan");

        let mut log = Log::open(repo.log_dir()).expect("log");
        append(
            &mut log,
            vec![Operation::RefUpdated {
                name: "refs/heads/main".to_string(),
                old: Oid::ZERO,
                new: first,
            }],
        );
        append(
            &mut log,
            vec![Operation::RefUpdated {
                name: "refs/heads/main".to_string(),
                old: first,
                new: reflog_only,
            }],
        );
        append(
            &mut log,
            vec![Operation::RefUpdated {
                name: "refs/heads/main".to_string(),
                old: reflog_only,
                new: first,
            }],
        );
        let change = ChangeId::now();
        append(
            &mut log,
            vec![
                Operation::ChangeCreated {
                    change,
                    base: change_base,
                },
                Operation::ChangeSealed {
                    change,
                    commit: sealed,
                },
            ],
        );
        Head::Detached(detached)
            .write(&repo.head_path())
            .expect("detached HEAD");
        repo.write_ready(&[Ready {
            commit: ready,
            branch: "refs/heads/topic".to_string(),
            blocked: false,
        }])
        .expect("ready");
        let offline_change = ChangeId::now();
        Outbox::open(repo.outbox_dir())
            .expect("outbox")
            .push(&Entry {
                id: EntryId::now(),
                actor: "tester".to_string(),
                epoch: 1,
                sequence: 1,
                time: 1,
                operations: vec![
                    Operation::ChangeCreated {
                        change: offline_change,
                        base: first,
                    },
                    Operation::ChangeSealed {
                        change: offline_change,
                        commit: offline,
                    },
                    Operation::RefUpdated {
                        name: "refs/heads/offline".to_string(),
                        old: Oid::ZERO,
                        new: offline,
                    },
                ],
            })
            .expect("queue");

        let work = dir.path().join("work");
        let mut workspace =
            Workspace::create(&repo, &work, workspace_base, "refs/heads/main").expect("workspace");
        fs::write(work.join("draft.txt"), b"unsealed workspace blob\n").expect("write");
        workspace.record().expect("record");
        let workspace_blob = workspace
            .changes()
            .values()
            .find_map(|change| match change {
                etymon_repo::tree_builder::Change::Put { oid, .. } => Some(*oid),
                etymon_repo::tree_builder::Change::Delete => None,
            })
            .expect("workspace blob");

        let roots = roots(&repo, &log).expect("roots");
        for oid in [
            first,
            reflog_only,
            ready,
            sealed,
            offline,
            change_base,
            workspace_base,
            detached,
            workspace_blob,
        ] {
            assert!(roots.contains(&oid), "root {oid} is missing");
        }
        assert!(!roots.contains(&orphan));

        let plan = plan(repo.objects(), &roots.iter().copied().collect::<Vec<_>>()).expect("plan");
        assert_eq!(plan.unreachable, vec![orphan]);

        let report =
            collect(repo.objects(), &roots.iter().copied().collect::<Vec<_>>()).expect("collect");
        assert_eq!(report.removed, vec![orphan]);
        assert!(!repo.objects().contains(orphan));
        for oid in [
            first,
            reflog_only,
            ready,
            sealed,
            offline,
            change_base,
            workspace_base,
            detached,
            workspace_blob,
        ] {
            assert!(repo.objects().contains(oid), "root {oid} was removed");
        }
    }

    #[test]
    fn a_missing_root_stops_the_plan_before_anything_is_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = Repo::init(dir.path()).expect("init");
        let orphan = repo
            .write_object(&Object::Blob(b"orphan".to_vec()))
            .expect("orphan");

        assert!(plan(repo.objects(), &[Oid::ZERO]).is_err());
        assert!(collect(repo.objects(), &[Oid::ZERO]).is_err());
        assert!(repo.objects().contains(orphan));
    }
}
