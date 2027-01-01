//! Epoch-based reachability and reclamation.
//!
//! A collector takes the roots that every active epoch can still see, marks what
//! they reach through commits, trees and tags, and removes the rest. It never
//! guesses: a missing root or a missing child is an error, not an object to drop.

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::path::PathBuf;

use etymon_client::Outbox;
use etymon_core::commit::Identity;
use etymon_core::header::HeaderBlock;
use etymon_core::id::Id128;
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_core::tree::{EntryMode, Tree, TreeEntry};
use etymon_log::{Entry, Log, Operation};
use etymon_odb::{Error as OdbError, ObjectDb};
use etymon_refs::{Head, reflog};
use etymon_repo::tree_builder::Change;
use etymon_repo::{Repo, create_commit};
use etymon_workspace::Overlay;

/// Prefix of the refs that name active collection epochs.
pub const EPOCH_REF_PREFIX: &str = "refs/etymon/gc/";

/// A collection epoch: a durable snapshot of the roots it protects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Epoch {
    /// Identifier of the epoch.
    pub id: Id128,
    /// Commit whose tree carries the root set.
    pub commit: Oid,
    /// Creation time, in seconds since the Unix epoch.
    pub created: i64,
    /// Roots this epoch keeps alive.
    pub roots: BTreeSet<Oid>,
}

/// Returns the ref that names an epoch.
#[must_use]
pub fn epoch_ref(id: Id128) -> String {
    format!("{EPOCH_REF_PREFIX}{}", id.to_hex())
}

/// Writes the root set of an epoch and returns the commit that carries it.
///
/// The root set is a blob, named by a file in a commit, so it is itself an
/// ordinary object graph. The epoch becomes active when the caller appends the
/// ref update that points at this commit.
pub fn write_epoch(
    repo: &Repo,
    id: Id128,
    created: i64,
    roots: &BTreeSet<Oid>,
) -> Result<Oid, Error> {
    let mut block = HeaderBlock::new();
    block.push("roots", "1")?;
    block.push("epoch", id.to_hex())?;
    block.push("created", created.to_string())?;
    let mut bytes = block.encode();
    bytes.push(b'\n');
    for oid in roots {
        bytes.extend_from_slice(oid.to_hex().as_bytes());
        bytes.push(b'\n');
    }

    let blob = repo.write_object(&Object::Blob(bytes))?;
    let tree = Tree::new(vec![TreeEntry::new(EntryMode::File, b"roots", blob)?])?;
    let tree = repo.write_object(&Object::Tree(tree))?;
    let identity = Identity::new("etymon-gc", "etymon-gc@localhost", created, "+0000")?;
    let message = format!("gc epoch {}\n", id.to_hex());
    Ok(create_commit(
        repo,
        tree,
        &[],
        &identity,
        &identity,
        message.as_bytes(),
        Vec::new(),
    )?)
}

/// Reads the root set carried by an epoch commit.
pub fn read_epoch(repo: &Repo, commit: Oid) -> Result<Epoch, Error> {
    let Object::Commit(commit_object) = repo.read_object(commit)? else {
        return Err(Error::NotAnEpoch(commit));
    };
    let Object::Tree(tree) = repo.read_object(commit_object.tree)? else {
        return Err(Error::NotAnEpoch(commit));
    };
    let Some(entry) = tree.entries().iter().find(|entry| entry.name == b"roots") else {
        return Err(Error::MalformedEpoch(format!("{commit} has no roots file")));
    };
    if entry.mode != EntryMode::File {
        return Err(Error::MalformedEpoch(format!(
            "{commit} has a roots file with mode {:?}",
            entry.mode
        )));
    }
    let Object::Blob(bytes) = repo.read_object(entry.oid)? else {
        return Err(Error::MalformedEpoch(format!(
            "{commit} has a roots file that is not a blob"
        )));
    };
    let (block, body) = HeaderBlock::parse(&bytes)?;
    if block.get("roots") != Some("1") {
        return Err(Error::MalformedEpoch(format!(
            "{commit} has an unsupported roots version"
        )));
    }
    let id = Id128::from_hex(
        block
            .get("epoch")
            .ok_or_else(|| Error::MalformedEpoch(format!("{commit} has no epoch")))?,
    )?;
    let created = block
        .get("created")
        .ok_or_else(|| Error::MalformedEpoch(format!("{commit} has no created time")))?
        .parse::<i64>()
        .map_err(|_| Error::MalformedEpoch(format!("{commit} has an invalid created time")))?;

    let mut roots = BTreeSet::new();
    for line in body.split(|&byte| byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let text = std::str::from_utf8(line)
            .map_err(|_| Error::MalformedEpoch(format!("{commit} has a non-UTF-8 root")))?;
        let oid = Oid::from_hex(text)?;
        if oid == Oid::ZERO || !roots.insert(oid) {
            return Err(Error::MalformedEpoch(format!(
                "{commit} has a zero or duplicate root"
            )));
        }
    }

    Ok(Epoch {
        id,
        commit,
        created,
        roots,
    })
}

/// Lists the active epochs, sorted by identifier.
pub fn active_epochs(repo: &Repo, log: &Log) -> Result<Vec<Epoch>, Error> {
    let mut epochs = Vec::new();
    for (name, commit) in &log.state().refs {
        let Some(suffix) = name.strip_prefix(EPOCH_REF_PREFIX) else {
            continue;
        };
        let id = Id128::from_hex(suffix)?;
        let epoch = read_epoch(repo, *commit)?;
        if epoch.id != id {
            return Err(Error::MalformedEpoch(format!(
                "ref {name} names epoch {}, not {id}",
                epoch.id
            )));
        }
        epochs.push(epoch);
    }
    epochs.sort_by_key(|epoch| epoch.id);
    Ok(epochs)
}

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
    /// A commit that is not a collection epoch.
    #[error("object {0} is not a GC epoch")]
    NotAnEpoch(Oid),
    /// An epoch root set is malformed.
    #[error("malformed GC epoch: {0}")]
    MalformedEpoch(String),
    /// A core encoding error.
    #[error(transparent)]
    Core(#[from] etymon_core::Error),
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
            Object::Blob(_) => {
                queue.extend(db.chunk_oids(oid)?);
            }
            Object::Tree(tree) => {
                queue.extend(
                    tree.entries()
                        .iter()
                        .filter(|entry| entry.mode != EntryMode::Gitlink)
                        .map(|entry| entry.oid),
                );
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

/// Collects every root the repository itself needs, without epoch roots.
///
/// This is what an epoch snapshots. Epochs are kept apart so that closing an
/// old epoch can release a root the repository no longer names, even while a
/// newer epoch is active.
pub fn base_roots(repo: &Repo, log: &Log) -> Result<BTreeSet<Oid>, Error> {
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

/// Collects every root the repository still needs, including active epochs.
pub fn roots(repo: &Repo, log: &Log) -> Result<BTreeSet<Oid>, Error> {
    let mut roots = base_roots(repo, log)?;
    for epoch in active_epochs(repo, log)? {
        insert(&mut roots, epoch.commit);
        roots.extend(epoch.roots);
    }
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
            Operation::PolicySet { .. } => {}
            Operation::Undo { .. } => {}
            Operation::AuditCheckpoint { .. } => {}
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

    use std::collections::BTreeSet;

    use etymon_client::Outbox;
    use etymon_core::commit::Identity;
    use etymon_core::id::Id128;
    use etymon_core::object::Object;
    use etymon_core::oid::Oid;
    use etymon_core::tree::{EntryMode, Tree, TreeEntry};
    use etymon_log::{ChangeId, Entry, EntryId, Log, Operation};
    use etymon_odb::ObjectDb;
    use etymon_refs::Head;
    use etymon_repo::{Ready, Repo, create_commit};
    use etymon_workspace::Workspace;

    use super::{
        active_epochs, base_roots, collect, epoch_ref, plan, read_epoch, roots, write_epoch,
    };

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
            previous: None,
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
            approver: None,
        }])
        .expect("ready");
        let offline_change = ChangeId::now();
        Outbox::open(repo.outbox_dir())
            .expect("outbox")
            .push(&Entry {
                previous: None,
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
    fn an_active_epoch_keeps_its_roots_until_it_is_closed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = Repo::init(dir.path()).expect("init");
        let orphan = repo
            .write_object(&Object::Blob(b"epoch-only root".to_vec()))
            .expect("orphan");
        let id = Id128::now();
        let mut epoch_roots = BTreeSet::new();
        epoch_roots.insert(orphan);
        let commit = write_epoch(&repo, id, 1, &epoch_roots).expect("write epoch");
        let epoch = read_epoch(&repo, commit).expect("read epoch");
        assert_eq!(epoch.id, id);
        assert_eq!(epoch.roots, epoch_roots);

        let mut log = Log::open(repo.log_dir()).expect("log");
        append(
            &mut log,
            vec![Operation::RefUpdated {
                name: epoch_ref(id),
                old: Oid::ZERO,
                new: commit,
            }],
        );
        assert_eq!(active_epochs(&repo, &log).expect("active"), vec![epoch]);

        // A newer epoch snapshots the repository roots, not the old epoch's
        // extra roots. Closing the old one must then release the orphan.
        let newer = Id128::now();
        let newer_roots = base_roots(&repo, &log).expect("base roots");
        let newer_commit = write_epoch(&repo, newer, 2, &newer_roots).expect("write newer");
        append(
            &mut log,
            vec![Operation::RefUpdated {
                name: epoch_ref(newer),
                old: Oid::ZERO,
                new: newer_commit,
            }],
        );

        let current = roots(&repo, &log).expect("roots");
        assert!(current.contains(&orphan), "the active epoch lost its root");
        let planned =
            plan(repo.objects(), &current.iter().copied().collect::<Vec<_>>()).expect("plan");
        assert!(!planned.unreachable.contains(&orphan));

        append(
            &mut log,
            vec![Operation::RefUpdated {
                name: epoch_ref(id),
                old: commit,
                new: Oid::ZERO,
            }],
        );
        let active = active_epochs(&repo, &log).expect("active");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, newer);
        let current = roots(&repo, &log).expect("roots");
        assert!(
            !current.contains(&orphan),
            "a closed epoch still pins its root"
        );
        let planned =
            plan(repo.objects(), &current.iter().copied().collect::<Vec<_>>()).expect("plan");
        assert!(planned.unreachable.contains(&orphan));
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

    #[test]
    fn a_chunked_blob_keeps_its_chunks_alive() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = ObjectDb::open(dir.path());
        let payload: Vec<u8> = (0..(4 << 20)).map(|index| (index % 251) as u8).collect();
        let blob = db
            .write_object(&Object::Blob(payload.clone()))
            .expect("write chunked");
        let chunks = db.chunk_oids(blob).expect("chunks");
        assert!(!chunks.is_empty());
        let tree = Tree::new(vec![
            TreeEntry::new(EntryMode::File, b"big", blob).expect("entry"),
        ])
        .expect("tree");
        let root = db.write_object(&Object::Tree(tree)).expect("write tree");

        let report = collect(&db, &[root]).expect("collect");
        assert!(db.contains(blob));
        for chunk in &chunks {
            assert!(db.contains(*chunk), "chunk {chunk} was collected");
        }
        assert_eq!(report.removed.len(), 0);
        assert_eq!(
            db.read(blob)
                .expect("read")
                .encode_payload()
                .expect("payload"),
            payload
        );
    }

    #[test]
    fn an_unreachable_chunked_blob_and_its_chunks_are_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = ObjectDb::open(dir.path());
        let payload: Vec<u8> = (0..(4 << 20)).map(|index| (index % 251) as u8).collect();
        let orphan = db.write_object(&Object::Blob(payload)).expect("write");
        let chunks = db.chunk_oids(orphan).expect("chunks");
        assert!(!chunks.is_empty());
        let root = db
            .write_object(&Object::Tree(Tree::new(Vec::new()).expect("tree")))
            .expect("root");

        let report = collect(&db, &[root]).expect("collect");
        assert!(report.removed.contains(&orphan));
        assert!(!db.contains(orphan));
        for chunk in chunks {
            assert!(!db.contains(chunk));
        }
    }
}
